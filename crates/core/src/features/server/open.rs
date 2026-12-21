//! Opening a server-mode workspace (plan, section 4's table and 9.5): only
//! `mode = server` with `hosted_by = service`, migrated with a snapshot
//! first, checked at every start, and committed with `synchronous = FULL`.

use std::path::Path;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::store;
use crate::clock;
use crate::db::{self, Store, migrate};
use crate::error::{Error, Result};
use crate::ops::{DataLock, db_path, upgrade};

/// Opens (creating if needed) the server workspace under `lock`.
pub fn open_server(lock: &DataLock) -> Result<Store> {
    let dir = lock.dir();
    let path = db_path(dir);
    let mut conn = db::connect(&path)?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    crate::config::tighten_file(&path)?;
    // The mode first, before any snapshot or migration: a desktop file is
    // refused untouched (plan, D7).
    if migrate::user_version(&conn)? >= 1 {
        let mode: Option<String> =
            conn.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0)).optional().unwrap_or(None);
        if let Some(m) = mode.filter(|m| m != "server") {
            return Err(refuse_mode(dir, &m));
        }
    }
    match migrate::plan(&conn)? {
        migrate::Plan::Newer { file, .. } => {
            return Err(Error::Refused(format!(
                "{} Restore a backup with `teambrew restore`, or run the newer Teambrew.",
                migrate::newer(file)
            )));
        }
        migrate::Plan::Empty => migrate::apply(&mut conn, migrate::LATEST)?,
        migrate::Plan::Upgrade { from, to } => {
            upgrade::snapshot_before_upgrade(dir, &conn, from, to)?;
            migrate::apply(&mut conn, to)?;
            eprintln!("teambrew: upgraded the workspace from schema {from} to {to}; snapshot kept in snapshots/");
        }
        migrate::Plan::UpToDate => {}
    }
    let has: Option<String> = conn.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0)).optional()?;
    match has.as_deref() {
        None => {
            conn.execute(
                "INSERT INTO instance (id, mode, instance_id, created_at, created_by_version, hosted_by, epoch_counter, epoch_nonce)
                 VALUES (1, 'server', ?1, ?2, ?3, 'service', 1, ?4)",
                rusqlite::params![clock::new_id(), clock::now(), upgrade::VERSION, store::new_nonce()],
            )?;
        }
        Some("server") => {}
        Some(other) => return Err(refuse_mode(dir, other)),
    }
    upgrade::check_open_file(&conn, "server")?;
    let hosted: Option<String> = conn.query_row("SELECT hosted_by FROM instance LIMIT 1", [], |r| r.get(0))?;
    match hosted.as_deref() {
        None => {
            conn.execute("UPDATE instance SET hosted_by = 'service'", [])?;
        }
        Some("service") => {}
        Some(other) => {
            return Err(Error::Refused(format!(
                "This server file is hosted by {other}; `teambrew serve` opens only standalone server files."
            )));
        }
    }
    // A file from before epochs gets its first one.
    conn.execute(
        "UPDATE instance SET epoch_counter = max(epoch_counter, 1), epoch_nonce = coalesce(epoch_nonce, ?1)",
        [store::new_nonce()],
    )?;
    apply_pending_epoch(dir, &conn)?;
    drop(conn);
    let store = Store::open(&path)?;
    store.set_synchronous_full()?;
    super::service::fix_leads_at_open(&store)?;
    Ok(store)
}

fn refuse_mode(dir: &Path, mode: &str) -> Error {
    Error::Refused(format!(
        "{} holds a {mode} workspace. A team server opens only server files: start it with an empty \
         data folder, and bring a desktop workspace in through setup's import.",
        dir.display()
    ))
}

/// What `teambrew restore` leaves for the next start, applied after any
/// migration so a restored file from before schema 4 gets its epoch too.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingRestore {
    pub epoch: store::Epoch,
    pub backup_time: String,
    pub restored_at: String,
    pub sign_out_everyone: bool,
    #[serde(default)]
    pub events_lost: Option<i64>,
    /// `teambrew restore --revoke-tokens`: every API token and calendar
    /// link ends at the next start.
    #[serde(default)]
    pub revoke_tokens: bool,
}

pub const PENDING_FILE: &str = "restore-pending.json";

/// Sets the restored epoch and the admin page's warning. Signing everyone
/// out is logged, so it runs as a command once the service is up
/// ([`super::service::finish_restore`]); the file stays until then.
fn apply_pending_epoch(dir: &Path, conn: &rusqlite::Connection) -> Result<()> {
    let p = dir.join(PENDING_FILE);
    let Ok(bytes) = std::fs::read(&p) else { return Ok(()) };
    let pending: PendingRestore =
        serde_json::from_slice(&bytes).map_err(|e| Error::Refused(format!("{} is not readable: {e}", p.display())))?;
    let cur = store::epoch(conn)?;
    // Never lower: a second start after a crash applies the same values.
    if pending.epoch.counter >= cur.counter {
        conn.execute(
            "UPDATE instance SET epoch_counter = ?1, epoch_nonce = ?2",
            rusqlite::params![pending.epoch.counter, pending.epoch.nonce],
        )?;
    }
    store::set_setting(
        conn,
        "restore_notice",
        &serde_json::json!({
            "restored_at": pending.restored_at,
            "backup_time": pending.backup_time,
            "epoch": pending.epoch,
            "events_lost": pending.events_lost,
        }),
    )?;
    Ok(())
}

pub fn take_pending(dir: &Path) -> Option<PendingRestore> {
    let p = dir.join(PENDING_FILE);
    let pending = serde_json::from_slice(&std::fs::read(&p).ok()?).ok();
    let _ = std::fs::remove_file(&p);
    pending
}
