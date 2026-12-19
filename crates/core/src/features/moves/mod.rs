//! The moves slice: where a workspace lives (just this computer, or a team
//! server), "Move to a server" with its export bundle and the lock it leaves
//! behind, `crewline import` into a fresh server, replacing this computer's
//! workspace with a backup or a new one, and the list of joined teams the
//! desktop's "Join a team" windows open (plan, 2.1, 2.3, 2.4, 2.6, 9.1).
//! Paths under /api/moves/.... Owned by the moves slice alone
//! (docs/dev/SLICES.md).

pub mod address;
pub mod bundle;
pub mod replace;
mod routes;
pub mod service;
pub mod teams;

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::Method;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::api::App;
use crate::error::{Error, Result};
use crate::ops::DataLock;
use crate::service::{Actor, SERVER_ADMIN, Via};

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    routes::routes()
}

/// Paths this slice serves on the desktop listener without the launch secret.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never logged).
pub const NOT_CONTENT: &[&str] = &[];

/// This slice's state on `App` (`app.slices.moves`), made with Default.
#[derive(Default)]
pub struct State {
    /// Files picked for "Replace with a backup…", by token, until they are
    /// opened or dropped.
    pub picked: Mutex<Vec<replace::Picked>>,
    /// Held while the open workspace is being swapped, so two swaps never run at once.
    pub swapping: tokio::sync::Mutex<()>,
}

// ---------------------------------------------------------------------------
// The lock

/// Why a file stopped taking edits.
pub const LOCK_MOVED: &str = "moved";
pub const LOCK_SUPERSEDED: &str = "superseded";
pub const LOCK_MADE_LOCAL: &str = "made_local";

/// The lock on this workspace file, when it has one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lock {
    pub reason: String,
    /// The server's address, when it was given at export.
    pub moved_to: Option<String>,
    pub locked_at: Option<String>,
}

/// Reads the lock. A file without the lock columns (before schema 5) has none.
pub fn lock_state(c: &Connection) -> Result<Option<Lock>> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = c
        .query_row("SELECT lock, moved_to, locked_at FROM instance ORDER BY id LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    Ok(row.and_then(|(reason, moved_to, locked_at)| reason.map(|reason| Lock { reason, moved_to, locked_at })))
}

/// Where the workspace went, for messages: its address, or "your team server".
pub fn moved_to_name(moved_to: Option<&str>) -> String {
    moved_to.map(address::display_host).unwrap_or_else(|| "your team server".to_string())
}

/// The refusal every write gets while the file is locked. MCP gets the
/// plan's wording (2.4, step 7); everyone else is told it is read-only here.
pub fn moved_message(moved_to: Option<&str>, for_claude: bool) -> String {
    let to = moved_to.map(str::to_string).unwrap_or_else(|| "your team server".to_string());
    if for_claude {
        format!("This workspace moved to {to}: reconnect Claude there")
    } else {
        format!("This workspace moved to {to}. It is read-only on this computer.")
    }
}

/// The guard on the one write path: `W::event` calls this before every
/// event. While the file is locked, every write is refused except the
/// lock's own `instance` events (locking, unlocking).
pub fn check_write(tx: &rusqlite::Transaction<'_>, via: Via, entity_type: &str) -> Result<()> {
    if entity_type == "instance" {
        return Ok(());
    }
    match lock_state(tx)? {
        Some(lock) if lock.reason == LOCK_SUPERSEDED => Err(Error::Refused(
            "This computer's copy of the workspace was replaced by a restore on another computer. It is read-only here."
                .into(),
        )),
        Some(lock) if lock.reason == LOCK_MADE_LOCAL => Err(Error::Refused(
            "This hosted copy was made local only. It is read-only here.".into(),
        )),
        Some(lock) => Err(Error::Refused(moved_message(lock.moved_to.as_deref(), via == Via::Mcp))),
        None => Ok(()),
    }
}

/// The "Kept on" line: this computer, shared from this computer, or where
/// the workspace moved. A server-mode file says "This server": the server
/// slice puts its public address there (its guard rewrites `kept_on` in
/// /api/state), and the page falls back to its own address.
pub fn kept_on(c: &Connection) -> Result<String> {
    let row: Option<(String, Option<String>, Option<String>)> = c
        .query_row("SELECT mode, hosted_by, sharing FROM instance ORDER BY id LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let (mode, hosted_by, sharing) = match row {
        Some((m, h, s)) => (Some(m), h, s),
        None => (None, None, None),
    };
    Ok(match lock_state(c)? {
        Some(l) if l.reason == LOCK_MOVED => moved_to_name(l.moved_to.as_deref()),
        Some(l) if l.reason == LOCK_SUPERSEDED => "Replaced by a restore".to_string(),
        _ if hosted_by.as_deref() == Some("desktop_app") => match sharing.as_deref() {
            Some("paused") => "Shared from this computer (paused)".to_string(),
            Some("on") => "Shared from this computer".to_string(),
            _ => "This computer".to_string(),
        },
        _ if mode.as_deref() == Some("server") => "This server".to_string(),
        _ => "This computer".to_string(),
    })
}

// ---------------------------------------------------------------------------
// Import (contract, docs/dev/SLICES.md)

/// What an import brought in.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ImportReport {
    pub people: usize,
    pub projects: usize,
    pub tasks: usize,
    pub events: usize,
    /// The workspace's name, and the desktop owner's row, which becomes the
    /// server's owner once they set an email and password (plan, 9.3).
    pub workspace_name: String,
    pub owner_id: Option<String>,
    pub owner_name: Option<String>,
    /// People without sign-in, who become pending invites (server slice).
    pub people_without_sign_in: Vec<String>,
    /// The batch every imported event carries as import_batch_id.
    pub import_batch_id: String,
    /// The desktop file's instance id. The server keeps its own.
    pub source_instance_id: Option<String>,
    /// The file was written by "Move to a server", so the desktop copy is
    /// locked. A backup or a bare database leaves the desktop editable.
    #[serde(default)]
    pub source_moved: bool,
}

/// Imports a desktop workspace (an export bundle, a backup archive or a
/// closed desktop database file) into the empty workspace in the locked data
/// folder (contract, docs/dev/SLICES.md). The team server's setup Step 1
/// calls this. The file is treated as hostile and checked in full before the
/// target is touched; the target is made a fresh server-mode file if there
/// is none (and removed again if the import then fails), and refused once it
/// holds a workspace.
pub fn import_desktop(lock: &DataLock, bundle: &Path) -> crate::Result<ImportReport> {
    import_desktop_as(lock, bundle, &Actor { user_id: None, via: Via::System, agent: None })
}

/// The same import, logged as `actor` (the CLI uses the server admin).
pub fn import_desktop_as(lock: &DataLock, bundle: &Path, actor: &Actor) -> crate::Result<ImportReport> {
    let checked = bundle::check_import_file(lock.dir(), bundle)?;
    let target = crate::ops::db_path(lock.dir());
    let existed = target.exists();
    let result = (|| {
        service::import::check_source(&crate::db::connect_untrusted(&checked.db)?)?;
        let store = bundle::open_server_target(lock)?;
        let svc = crate::service::Service::new(Arc::new(store));
        service::import::import(&svc, actor, &checked)
    })();
    checked.discard();
    if result.is_err() && !existed {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", target.display()));
        }
    }
    result
}

/// The actor `crewline import` runs as (plan, section 5: admin commands are
/// logged with via = cli and the actor "server admin").
pub fn cli_actor() -> Actor {
    Actor { user_id: Some(SERVER_ADMIN.to_string()), via: Via::Cli, agent: None }
}

/// `crewline import` while the server holds the data folder: the file is
/// checked and staged as `<data>/import-staged.tar`, for the running server
/// to import with [`take_staged_import`] (plan, 9.3: "The command checks and
/// stages the file; the running server migrates it").
pub fn stage_import(dir: &Path, bundle: &Path) -> crate::Result<std::path::PathBuf> {
    bundle::stage(dir, bundle)
}

/// Imports a staged file, if there is one, and removes it. The server
/// slice calls this while it is in setup mode (hook for the merge).
pub fn take_staged_import(lock: &DataLock) -> crate::Result<Option<ImportReport>> {
    let staged = bundle::staged_path(lock.dir());
    if !staged.exists() {
        return Ok(None);
    }
    let r = import_desktop_as(lock, &staged, &cli_actor());
    let _ = std::fs::remove_file(&staged);
    r.map(Some)
}
