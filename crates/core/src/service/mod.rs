//! The one write path (plan, section 5). Every change to the workspace goes
//! through [`Service::command`], which writes the change and its activity
//! events in the same transaction, and answers a retried request from its
//! op receipt instead of applying it twice.

pub mod fields;
pub mod label;
pub mod project;
pub mod query;
pub mod setup;
pub mod sortkey;
pub mod task;

use std::sync::Arc;

use rusqlite::{OptionalExtension, Transaction};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock;
use crate::db::Store;
use crate::error::{Error, Result};

/// How a change came in. Checked in code; the log has no CHECK on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Web,
    App,
    Api,
    Mcp,
    Cli,
    System,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Via::Web => "web",
            Via::App => "app",
            Via::Api => "api",
            Via::Mcp => "mcp",
            Via::Cli => "cli",
            Via::System => "system",
        }
    }
}

/// Who is making a change. `user_id` is None for the system; admin commands
/// use [`SERVER_ADMIN`].
#[derive(Clone, Debug)]
pub struct Actor {
    pub user_id: Option<String>,
    pub via: Via,
    /// The token's name when the change came from an AI (M3).
    pub agent: Option<String>,
}

pub const SERVER_ADMIN: &str = "server-admin";

/// Every entity type an event may name. Credential and access events use
/// only the second group, and are never mixed into task or user updates.
pub const ENTITY_TYPES: &[&str] = &[
    "workspace",
    "user",
    "project",
    "task",
    "label",
    "membership",
    "dependency",
    "comment",
    "baseline",
    "holiday",
    "credential",
    "session",
    "api_token",
    "invite",
    "reset_link",
    "feed_token",
    "device",
    "two_factor",
    "user_access",
    "google_link",
    // Where the workspace lives: its lock after a move, and an import's
    // summary (moves slice). Not content: never synced, never reverted.
    "instance",
];
pub const ACTIONS: &[&str] = &[
    "created",
    "updated",
    "moved",
    "left_project",
    "assigned",
    "commented",
    "deleted",
    "restored",
    "reverted",
    "imported",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub field: String,
    pub old: Value,
    pub new: Value,
}

/// The state of one command while its transaction is open.
pub struct W<'a> {
    pub tx: &'a Transaction<'a>,
    /// The authority's commit time for every event of this command.
    pub at: String,
    pub batch_id: String,
    pub actor_id: Option<String>,
    via: Via,
    agent: Option<String>,
    client_op_id: Option<String>,
    pub workspace_id: String,
    /// The seq of each event written so far.
    pub events: Vec<i64>,
}

impl W<'_> {
    /// Appends one event to the log.
    pub fn event(
        &mut self,
        entity_type: &str,
        entity_id: &str,
        project_id: Option<&str>,
        action: &str,
        changes: &[Change],
    ) -> Result<i64> {
        assert!(ENTITY_TYPES.contains(&entity_type), "unknown entity type {entity_type}");
        assert!(ACTIONS.contains(&action), "unknown action {action}");
        // A workspace that moved to a server takes no more writes here.
        crate::features::moves::check_write(self.tx, self.via, entity_type)?;
        if matches!(entity_type, "task" | "user")
            && action == "updated"
            && let Some(c) = changes.iter().find(|c| fields::ACCESS_FIELDS.contains(&c.field.as_str()))
        {
            panic!("{entity_type} updated events never carry the access field {}", c.field);
        }
        if matches!(entity_type, "project" | "task" | "label" | "membership" | "dependency" | "comment" | "baseline")
            && project_id.is_none()
        {
            panic!("{entity_type} events always carry project_id");
        }
        self.tx.execute(
            "INSERT INTO activity_event
               (id, workspace_id, project_id, at, actor_id, via, agent, entity_type, entity_id, action, changes, batch_id, client_op_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            rusqlite::params![
                clock::new_id(),
                self.workspace_id,
                project_id,
                self.at,
                self.actor_id,
                self.via.as_str(),
                self.agent,
                entity_type,
                entity_id,
                action,
                serde_json::to_string(changes)?,
                self.batch_id,
                self.client_op_id,
            ],
        )?;
        let seq = self.tx.last_insert_rowid();
        self.events.push(seq);
        Ok(seq)
    }
}

/// What a command returns besides its value: the events it wrote.
pub struct Outcome<T> {
    pub value: T,
    pub events: Vec<i64>,
    /// True when the answer came from an op receipt and nothing was applied.
    pub replayed: bool,
}

pub struct Service {
    store: Arc<Store>,
}

impl Service {
    pub fn new(store: Arc<Store>) -> Service {
        Service { store }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn store_arc(&self) -> Arc<Store> {
        self.store.clone()
    }

    /// Runs one command in one write transaction.
    pub fn command<T, F>(&self, actor: &Actor, client_op_id: Option<&str>, f: F) -> Result<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce(&mut W<'_>) -> Result<T>,
    {
        Ok(self.command_outcome(actor, client_op_id, f)?.value)
    }

    pub fn command_outcome<T, F>(&self, actor: &Actor, client_op_id: Option<&str>, f: F) -> Result<Outcome<T>>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce(&mut W<'_>) -> Result<T>,
    {
        if let Some(op) = client_op_id
            && (op.is_empty()
                || op.len() > 80
                || !op.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        {
            return Err(Error::Invalid("client_op_id must be 1 to 80 letters, digits, - or _".into()));
        }
        self.store.write(|tx| {
            if let Some(op) = client_op_id {
                let found: Option<(Option<String>, String)> = tx
                    .query_row(
                        "SELECT actor_id, response FROM op_receipt WHERE client_op_id = ?1",
                        [op],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((who, response)) = found {
                    if who != actor.user_id {
                        return Err(Error::Conflict("that client_op_id was used by someone else".into()));
                    }
                    return Ok(Outcome { value: serde_json::from_str(&response)?, events: Vec::new(), replayed: true });
                }
            }
            let workspace_id: Option<String> =
                tx.query_row("SELECT id FROM workspace LIMIT 1", [], |r| r.get(0)).optional()?;
            let mut w = W {
                tx,
                at: clock::now(),
                batch_id: clock::new_id(),
                actor_id: actor.user_id.clone(),
                via: actor.via,
                agent: actor.agent.clone(),
                client_op_id: client_op_id.map(str::to_string),
                workspace_id: workspace_id.unwrap_or_default(),
                events: Vec::new(),
            };
            let value = f(&mut w)?;
            if let Some(op) = client_op_id {
                tx.execute(
                    "INSERT INTO op_receipt (client_op_id, actor_id, batch_id, created_at, response) VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![op, actor.user_id, w.batch_id, w.at, serde_json::to_string(&value)?],
                )?;
            }
            Ok(Outcome { value, events: w.events, replayed: false })
        })
    }

    /// Drops op receipts older than 30 days (plan, section 4).
    pub fn prune_receipts(&self) -> Result<usize> {
        let cutoff =
            (chrono::Utc::now() - chrono::Duration::days(30)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.store.write(|tx| Ok(tx.execute("DELETE FROM op_receipt WHERE created_at < ?1", [cutoff])?))
    }
}

pub(crate) fn require_workspace(w: &W<'_>) -> Result<()> {
    if w.workspace_id.is_empty() {
        return Err(Error::Refused("set up the workspace first".into()));
    }
    Ok(())
}
