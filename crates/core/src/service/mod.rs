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
pub mod workspace;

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
    // Google Drive (calendar slice): a person's Drive folders and switches,
    // the workspace's backups to Drive, and the files saved there.
    "google_drive",
    "drive_file",
    // Team roles (team slice): "Ask the lead" requests and a lead's nudges.
    // Not content: never synced, exported or reverted.
    "access_request",
    "follow_up",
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

/// Which file a `Service` writes: the workspace's own (an authority or a
/// desktop) or an offline copy's working copy (S2; docs/dev/SYNC.md, 12.4).
/// In a working copy, `task::create` gives a negative placeholder number
/// instead of a key (12.8), and every event lands as pending.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CopyMode {
    #[default]
    Off,
    Working,
}

/// What a command from an offline copy carries besides its effect (S2;
/// docs/dev/SYNC.md, 12.6): its client_op_id, the device it came from, and
/// when it was made there. The last two are written on every event.
#[derive(Clone, Debug, Default)]
pub struct SyncMeta {
    pub client_op_id: Option<String>,
    pub origin_device_id: Option<String>,
    pub client_at: Option<String>,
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
    /// S2: the device a pushed command came from, and when it was made
    /// there. Written on every event; None for everything else.
    pub origin_device_id: Option<String>,
    pub client_at: Option<String>,
    /// S2: Working when this command runs on an offline copy's working copy.
    pub copy: CopyMode,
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
               (id, workspace_id, project_id, at, actor_id, via, agent, entity_type, entity_id, action, changes, batch_id, client_op_id,
                origin_device_id, client_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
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
                self.origin_device_id,
                self.client_at,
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
    copy: CopyMode,
}

impl Service {
    pub fn new(store: Arc<Store>) -> Service {
        Service { store, copy: CopyMode::Off }
    }

    /// A service on an offline copy's working copy (S2; docs/dev/SYNC.md,
    /// 12.4). Only `features::sync_s2::client::working` makes one.
    pub fn new_working(store: Arc<Store>) -> Service {
        Service { store, copy: CopyMode::Working }
    }

    pub fn copy_mode(&self) -> CopyMode {
        self.copy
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
        run_command(&self.store, self.copy, actor, client_op_id, f)
    }

    /// Drops op receipts older than 30 days (plan, section 4). Receipts of
    /// an offline copy's client (S2) live as long as their device, and are
    /// deleted only when it is revoked (docs/dev/SYNC.md, 12.6).
    pub fn prune_receipts(&self) -> Result<usize> {
        let cutoff =
            (chrono::Utc::now() - chrono::Duration::days(30)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.store
            .write(|tx| Ok(tx.execute("DELETE FROM op_receipt WHERE created_at < ?1 AND client_id IS NULL", [cutoff])?))
    }

    /// Runs one command from an offline copy (S2; docs/dev/SYNC.md, 12.6)
    /// in one write transaction. Unlike [`Service::command_outcome`] it
    /// looks up and writes no op receipt itself: the sync slice's push does
    /// both inside `f`, so the effect, its receipt and the client's
    /// last_device_seq commit together. Every event carries the client_op_id,
    /// origin_device_id and client_at of `meta`.
    pub fn sync_command<T, F>(&self, actor: &Actor, meta: &SyncMeta, f: F) -> Result<T>
    where
        F: FnOnce(&mut W<'_>) -> Result<T>,
    {
        self.store.write(|tx| {
            let workspace_id: Option<String> =
                tx.query_row("SELECT id FROM workspace LIMIT 1", [], |r| r.get(0)).optional()?;
            let mut w = W {
                tx,
                at: clock::now(),
                batch_id: clock::new_id(),
                actor_id: actor.user_id.clone(),
                via: actor.via,
                agent: actor.agent.clone(),
                client_op_id: meta.client_op_id.clone(),
                workspace_id: workspace_id.unwrap_or_default(),
                events: Vec::new(),
                origin_device_id: meta.origin_device_id.clone(),
                client_at: meta.client_at.clone(),
                copy: self.copy,
            };
            f(&mut w)
        })
    }
}

pub(crate) fn require_workspace(w: &W<'_>) -> Result<()> {
    if w.workspace_id.is_empty() {
        return Err(Error::Refused("set up the workspace first".into()));
    }
    Ok(())
}

/// One command in one write transaction on `store` (what
/// [`Service::command_outcome`] runs).
fn run_command<T, F>(
    store: &Store,
    copy: CopyMode,
    actor: &Actor,
    client_op_id: Option<&str>,
    f: F,
) -> Result<Outcome<T>>
where
    T: Serialize + DeserializeOwned,
    F: FnOnce(&mut W<'_>) -> Result<T>,
{
    store.write(|tx| {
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
            origin_device_id: None,
            client_at: None,
            copy,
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

/// A system command on a store no `Service` holds yet: the data changes a
/// schema step leaves to the program, run as the workspace is opened.
pub fn system_command<T, F>(store: &Store, f: F) -> Result<T>
where
    T: Serialize + DeserializeOwned,
    F: FnOnce(&mut W<'_>) -> Result<T>,
{
    let actor = Actor { user_id: None, via: Via::System, agent: None };
    Ok(run_command(store, CopyMode::Off, &actor, None, f)?.value)
}
