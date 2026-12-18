//! The working copy (docs/dev/SYNC.md, 12.4):
//! `replicas/<instance_id>.working.db`, made from the confirmed copy with
//! SQLite's backup API only while commands are pending offline. Local
//! commands run on it through the same service layer as the authority's,
//! and their events stay pending.
//!
//! The write order: the outbox row commits first (FULL), then the working
//! copy. The two files are never committed together, because a transaction
//! across attached files is not atomic in WAL mode; after a crash between
//! the two, [`Working::recover`] rebuilds the working copy from the
//! confirmed copy plus the outbox.
//!
//! Its `Service` is private to this module: nothing else writes it.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;

use super::Paths;
use super::fault;
use super::outbox::{NewRow, Outbox, Row};
use crate::db::Store;
use crate::error::{Error, Result};
use crate::features::sync_s2::authority::push::moves_since;
use crate::features::sync_s2::hooks::{DeviceIdentity, Hooks};
use crate::features::sync_s2::protocol::{Command, Preview};
use crate::features::sync_s2::service::catalogue;
use crate::service::{Actor, Service, SyncMeta, Via};

/// Commands whose push set the device estimates and the authority checks
/// (12.1's `preview_hash` column).
pub fn wants_preview_hash(cmd: &str) -> bool {
    matches!(cmd, "move_task" | "move_tasks" | "shift_project" | "add_dependency" | "update_dependency")
}

/// What a local command did on the working copy.
#[derive(Clone, Debug)]
pub struct LocalRun {
    pub local_seq: i64,
    pub device_seq: i64,
    pub command: Command,
    /// The push set it made here, labelled "estimate" in the UI.
    pub preview: Option<Preview>,
}

/// What a local command runs with.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    pub outbox: &'a Outbox,
    pub hooks: &'a Hooks,
    pub device: &'a DeviceIdentity,
}

pub struct Working {
    paths: Paths,
    svc: Mutex<Option<Arc<Service>>>,
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    for ext in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{ext}", to.display()));
    }
    let src = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    src.busy_timeout(Duration::from_secs(15))?;
    let mut dst = Connection::open(to)?;
    {
        let b = Backup::new(&src, &mut dst)?;
        loop {
            match b.step(-1)? {
                StepResult::Done => break,
                StepResult::More => {}
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
    Ok(())
}

/// The working copy's own row: kind and how far the outbox was applied.
fn meta(c: &Connection) -> Result<(String, i64)> {
    Ok(c.query_row("SELECT kind, coalesce(applied_local_seq, 0) FROM replica_meta WHERE id = 1", [], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?)
}

fn actor(device: &DeviceIdentity) -> Actor {
    Actor { user_id: Some(device.user_id.clone()), via: Via::App, agent: None }
}

fn meta_for(row_op: &str, device: &DeviceIdentity, client_at: Option<String>) -> SyncMeta {
    SyncMeta { client_op_id: Some(row_op.to_string()), origin_device_id: Some(device.device_id.clone()), client_at }
}

impl Working {
    pub fn new(paths: Paths) -> Working {
        Working { paths, svc: Mutex::new(None) }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Arc<Service>>> {
        self.svc.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Is there a working copy, open or on disk?
    pub fn exists(&self) -> bool {
        self.lock().is_some() || self.paths.working().exists()
    }

    /// Runs `f` on a read connection of the working copy, if there is one.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<Option<T>> {
        let svc = self.lock().clone();
        match svc {
            Some(s) => Ok(Some(s.store().read(f)?)),
            None => Ok(None),
        }
    }

    /// Opens the working copy, building it if needed (12.4 `ensure`).
    pub(super) fn ensure(&self, outbox: &Outbox, hooks: &Hooks, device: &DeviceIdentity) -> Result<Arc<Service>> {
        let mut guard = self.lock();
        if let Some(s) = guard.as_ref() {
            return Ok(s.clone());
        }
        let svc = match self.open_if_current(outbox)? {
            Some(s) => s,
            None => self.build(outbox, hooks, device)?,
        };
        *guard = Some(svc.clone());
        Ok(svc)
    }

    /// The file on disk, if it is a working copy that has applied every
    /// outbox row.
    fn open_if_current(&self, outbox: &Outbox) -> Result<Option<Arc<Service>>> {
        let path = self.paths.working();
        if !path.exists() {
            return Ok(None);
        }
        let want = outbox.max_local_seq()?.unwrap_or(0);
        let ok = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()
            .and_then(|c| meta(&c).ok())
            .is_some_and(|(kind, applied)| kind == "working" && applied == want);
        if !ok {
            return Ok(None);
        }
        Ok(Some(Arc::new(Service::new_working(Arc::new(Store::open(&path)?)))))
    }

    /// A fresh backup of the confirmed copy, with every outbox command
    /// replayed in local_seq order, then swapped into place (12.4).
    fn build(&self, outbox: &Outbox, hooks: &Hooks, device: &DeviceIdentity) -> Result<Arc<Service>> {
        let confirmed = self.paths.replica();
        if !confirmed.exists() {
            return Err(Error::Refused("There is no offline copy of this team yet".into()));
        }
        let building = self.paths.working_building();
        copy_file(&confirmed, &building)?;
        {
            let c = Connection::open(&building)?;
            c.execute("UPDATE replica_meta SET kind = 'working', applied_local_seq = 0 WHERE id = 1", [])?;
        }
        let store = Arc::new(Store::open(&building)?);
        let svc = Service::new_working(store.clone());
        for row in outbox.rows()? {
            let err = replay(&svc, hooks, device, &row).err();
            outbox.set_local_error(row.local_seq, err.as_ref().map(|e| e.to_string()).as_deref())?;
            if err.is_some() {
                store.write(|tx| {
                    tx.execute("UPDATE replica_meta SET applied_local_seq = ?1 WHERE id = 1", [row.local_seq])?;
                    Ok(())
                })?;
            }
        }
        store.checkpoint_truncate()?;
        drop(svc);
        drop(store);
        let target = self.paths.working();
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", target.display()));
            let _ = std::fs::remove_file(format!("{}{ext}", building.display()));
        }
        std::fs::rename(&building, &target)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Arc::new(Service::new_working(Arc::new(Store::open(&target)?))))
    }

    /// At start, after a working-copy error, and after a pull that changed
    /// anything while commands are pending (12.4 `recover`).
    pub(super) fn recover(&self, outbox: &Outbox, hooks: &Hooks, device: &DeviceIdentity, changed: bool) -> Result<()> {
        if outbox.is_empty()? {
            return self.discard();
        }
        if changed {
            return self.rebuild(outbox, hooks, device);
        }
        let mut guard = self.lock();
        if let Some(s) = guard.as_ref() {
            let want = outbox.max_local_seq()?.unwrap_or(0);
            let (kind, applied) = s.store().read(meta)?;
            if kind == "working" && applied == want {
                return Ok(());
            }
        }
        *guard = None;
        drop(guard);
        self.ensure(outbox, hooks, device).map(|_| ())
    }

    pub(super) fn rebuild(&self, outbox: &Outbox, hooks: &Hooks, device: &DeviceIdentity) -> Result<()> {
        let mut guard = self.lock();
        *guard = None;
        let svc = self.build(outbox, hooks, device)?;
        *guard = Some(svc);
        Ok(())
    }

    /// Rows are leaving the outbox without applying (held, rejected, given
    /// up), so the working copy shows changes that will not happen. Marked
    /// on its file before the outbox records it, so the next read, recover
    /// or start rebuilds it, even after a crash in between.
    pub(super) fn mark_stale(&self) -> Result<()> {
        const SQL: &str = "UPDATE replica_meta SET applied_local_seq = -1 WHERE id = 1";
        let mut guard = self.lock();
        if let Some(s) = guard.take() {
            return s.store().write(|tx| {
                tx.execute(SQL, [])?;
                Ok(())
            });
        }
        let path = self.paths.working();
        if path.exists() {
            let c = Connection::open(&path)?;
            c.busy_timeout(Duration::from_secs(15))?;
            c.execute(SQL, [])?;
        }
        Ok(())
    }

    /// Back to the confirmed copy: the outbox has nothing pending (12.4).
    pub(super) fn discard(&self) -> Result<()> {
        let mut guard = self.lock();
        *guard = None;
        for p in [self.paths.working(), self.paths.working_building()] {
            for ext in ["", "-wal", "-shm"] {
                let f = format!("{}{ext}", p.display());
                if Path::new(&f).exists() {
                    std::fs::remove_file(&f)?;
                }
            }
        }
        Ok(())
    }

    /// 12.4 `run_local`: the command runs on the working copy; the outbox row
    /// commits first, then the working copy, with applied_local_seq. If the
    /// command fails, nothing is queued and the error goes back to the form:
    /// a failure after the outbox row committed takes the row back.
    pub(super) fn run_local(
        &self,
        env: &Env<'_>,
        confirmed: &Connection,
        client_op_id: &str,
        mut cmd: Command,
        keep_base: bool,
    ) -> Result<LocalRun> {
        let Env { outbox, hooks, device } = *env;
        let svc = self.ensure(outbox, hooks, device)?;
        let meta = meta_for(client_op_id, device, cmd.client_at.clone());
        let mut queued: Option<(i64, i64)> = None;
        let ran = svc.sync_command(&actor(device), &meta, |w| {
            if !keep_base {
                cmd.base = super::commands::base_for(w.tx, hooks.schedule.as_ref(), &cmd)?;
            }
            cmd.seen_row_seq = super::commands::seen_row_seq(confirmed, &cmd.base)?;
            let from = w.events.len();
            catalogue::run(w, hooks, &cmd.cmd, &cmd.args)?;
            let moves = moves_since(w, from)?;
            let preview = if wants_preview_hash(&cmd.cmd) || !moves.is_empty() {
                let p = Preview::of(moves);
                cmd.preview_hash = Some(p.preview_hash.clone());
                cmd.preview_count = Some(p.count);
                Some(p)
            } else {
                None
            };
            let summary = super::commands::summary(w.tx, &cmd);
            let (local_seq, device_seq) = outbox.enqueue(&NewRow {
                client_op_id,
                command: &cmd,
                batch_ref: client_op_id,
                summary: &summary,
                state: "queued",
            })?;
            queued = Some((local_seq, device_seq));
            fault::hit("after_outbox_commit");
            w.tx.execute("UPDATE replica_meta SET applied_local_seq = ?1 WHERE id = 1", [local_seq])?;
            Ok(LocalRun { local_seq, device_seq, command: cmd.clone(), preview })
        });
        let e = match ran {
            Ok(out) => {
                fault::hit("after_working_commit");
                return Ok(out);
            }
            Err(e) => e,
        };
        let Some((local_seq, device_seq)) = queued else { return Err(e) };
        // The working copy rolled back after the outbox row committed (a
        // full disk, an I/O error). The cached copy is opened again on its
        // next use, and rebuilt if it no longer matches the outbox.
        *self.lock() = None;
        if outbox.withdraw(client_op_id).is_ok() {
            return Err(e);
        }
        // The row can't be taken back either: the command is queued, and
        // the working copy is rebuilt with it.
        Ok(LocalRun { local_seq, device_seq, command: cmd, preview: None })
    }
}

/// Replays one outbox row on a working copy: the run and applied_local_seq
/// only (12.4, rebuild step 2).
fn replay(svc: &Service, hooks: &Hooks, device: &DeviceIdentity, row: &Row) -> Result<()> {
    let meta = meta_for(&row.client_op_id, device, row.command.client_at.clone());
    svc.sync_command(&actor(device), &meta, |w| {
        catalogue::run(w, hooks, &row.command.cmd, &row.command.args)?;
        w.tx.execute("UPDATE replica_meta SET applied_local_seq = ?1 WHERE id = 1", [row.local_seq])?;
        Ok(())
    })
}

/// The entities of pending events (`GET /api/sync/view/pending`, 12.5).
pub fn pending_entities(c: &Connection) -> Result<Vec<String>> {
    let has: Option<i64> = c
        .query_row("SELECT 1 FROM pragma_table_info('activity_event') WHERE name = 'pending'", [], |r| r.get(0))
        .optional()?;
    if has.is_none() {
        return Ok(Vec::new());
    }
    let mut stmt =
        c.prepare("SELECT DISTINCT entity_type || ':' || entity_id FROM activity_event WHERE pending = 1 ORDER BY 1")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The pending events of one local command, oldest first, for undo.
pub fn pending_events(c: &Connection, client_op_id: &str) -> Result<Vec<(String, String, String, Value)>> {
    let mut stmt = c.prepare(
        "SELECT entity_type, entity_id, action, changes FROM activity_event
         WHERE pending = 1 AND client_op_id = ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map([client_op_id], |r| {
        let ch: String = r.get(3)?;
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, serde_json::from_str(&ch).unwrap_or(Value::Null)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
