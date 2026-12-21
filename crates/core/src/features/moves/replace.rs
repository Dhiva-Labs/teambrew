//! "Replace with a backup or a new workspace…" (plan, 2.6 and D1), and
//! "Open a backup or exported workspace" on first launch (9.1): this
//! computer's own workspace is swapped for a backup, an exported file or a
//! new empty workspace while the app runs. The current file is first kept
//! as a backup archive (no confirmation needed when it is locked or empty);
//! a newer Teambrew's file, which opens in recovery, is confirmed too and
//! kept as a pre-restore snapshot.
//! A file written by "Move to a server" opens only after the fork warning,
//! and is unlocked as a separate copy.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::bundle::{self, BUNDLE_PREFIX};
use crate::api::{App, Mode, Recovery};
use crate::clock;
use crate::db::{self, migrate};
use crate::error::{Error, Result};
use crate::ops::{self, backup, restore, upgrade};
use crate::service::{Actor, Service, Via, query};

pub const REPLACED_PREFIX: &str = "crewline-replaced-";

/// Pre-restore snapshots kept, as many as a restore keeps (ops::restore).
const KEEP_RESTORE_SNAPSHOTS: usize = 3;

/// A file picked to replace the workspace, checked and waiting for "Open".
#[derive(Clone, Debug)]
pub struct Picked {
    pub token: String,
    pub path: PathBuf,
    /// An uploaded copy, removed once it is used or dropped.
    pub uploaded: bool,
    pub moved_to: Option<String>,
    pub moved: bool,
}

/// What the page shows about a picked file before it is opened.
#[derive(Debug, Serialize)]
pub struct PickedInfo {
    pub token: String,
    pub file_name: String,
    pub workspace_name: Option<String>,
    pub written_at: Option<String>,
    pub schema: i64,
    pub events: i64,
    /// Written by "Move to a server": opening it makes a separate copy.
    pub moved: bool,
    pub moved_to: Option<String>,
    pub fork_warning: Option<String>,
}

/// A backup, bundle or replaced workspace in the data folder.
#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    /// backup | move | replaced
    pub kind: &'static str,
    pub taken_at: String,
    pub bytes: u64,
}

fn folder_for(name: &str) -> &'static str {
    if name.starts_with(BUNDLE_PREFIX) { "exports" } else { "backups" }
}

/// The archives this computer keeps, newest first.
pub fn list(dir: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    for sub in ["backups", "exports"] {
        let Ok(rd) = fs::read_dir(dir.join(sub)) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(stem) = name.strip_suffix(".tar") else { continue };
            let (kind, stamp) = if let Some(s) = ops::backup::after_backup_prefix(stem) {
                ("backup", s)
            } else if let Some(s) = stem.strip_prefix(BUNDLE_PREFIX) {
                ("move", s)
            } else if let Some(s) = stem.strip_prefix(REPLACED_PREFIX) {
                ("replaced", s)
            } else {
                continue;
            };
            if folder_for(&name) != sub {
                continue;
            }
            let bytes = e.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(Entry { taken_at: ops::stamp_to_iso(stamp), name, kind, bytes });
        }
    }
    out.sort_by(|a, b| b.taken_at.cmp(&a.taken_at));
    out
}

/// A name from [`list`], resolved inside the data folder. Anything else
/// (slashes, dots, other prefixes) is refused.
pub fn archive_path(dir: &Path, name: &str) -> Result<PathBuf> {
    let ok = name.ends_with(".tar")
        && [BUNDLE_PREFIX, ops::backup::BACKUP_PREFIX, ops::backup::OLD_BACKUP_PREFIX, REPLACED_PREFIX]
            .iter()
            .any(|p| name.starts_with(p))
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && !name.contains("..");
    if !ok {
        return Err(Error::NotFound("backup"));
    }
    let p = dir.join(folder_for(name)).join(name);
    if !p.is_file() {
        return Err(Error::NotFound("backup"));
    }
    Ok(p)
}

pub fn uploads_dir(dir: &Path) -> PathBuf {
    dir.join(".uploads")
}

/// Checks a picked file and remembers it for [`replace`]. Only one file is
/// picked at a time; an earlier upload is removed.
pub fn pick(app: &App, path: PathBuf, uploaded: bool, file_name: String) -> Result<PickedInfo> {
    let checked = bundle::check_file(&app.dir, &path, false);
    let checked = match checked {
        Ok(c) => c,
        Err(e) => {
            if uploaded {
                let _ = fs::remove_file(&path);
            }
            return Err(e);
        }
    };
    checked.discard();
    let moved = checked.lock.as_ref().is_some_and(|l| l.reason == super::LOCK_MOVED);
    let moved_to = checked.lock.as_ref().and_then(|l| l.moved_to.clone());
    let token = clock::new_id();
    let picked = Picked { token: token.clone(), path, uploaded, moved_to: moved_to.clone(), moved };
    {
        let mut list = app.slices.moves.picked.lock().unwrap_or_else(|e| e.into_inner());
        for old in list.drain(..) {
            if old.uploaded {
                let _ = fs::remove_file(&old.path);
            }
        }
        list.push(picked);
    }
    let to = super::moved_to_name(moved_to.as_deref());
    Ok(PickedInfo {
        token,
        file_name,
        workspace_name: checked.workspace_name,
        written_at: checked.written_at,
        schema: checked.info.schema,
        events: checked.info.events,
        moved,
        fork_warning: moved.then(|| {
            format!(
                "This workspace was moved to {to}. Opening it here makes a separate copy. Its changes never reach {to}."
            )
        }),
        moved_to,
    })
}

#[derive(Debug, Deserialize)]
pub struct ReplaceInput {
    /// A picked file's token; absent for a new, empty workspace.
    #[serde(default)]
    pub token: Option<String>,
    /// "The current workspace becomes a backup archive": needed unless the
    /// current file is locked or has no workspace yet.
    #[serde(default)]
    pub confirm: bool,
    /// The fork warning was read: needed to open a moved file.
    #[serde(default)]
    pub fork: bool,
}

#[derive(Debug, Serialize)]
pub struct ReplaceReport {
    /// Where the replaced workspace was kept, if there was one: a backup
    /// archive in backups/, or for a newer Teambrew's file its snapshot in
    /// snapshots/.
    pub kept_as: Option<String>,
    pub opened: &'static str,
    pub unlocked_as_fork: bool,
}

fn placeholder() -> Mode {
    Mode::Recovery(Recovery {
        reason: "replacing",
        file_schema: 0,
        program_schema: migrate::LATEST,
        offers: Vec::new(),
    })
}

/// Swaps this computer's workspace. Only on the desktop.
pub async fn replace(app: &Arc<App>, input: ReplaceInput) -> Result<ReplaceReport> {
    let _swap = app.slices.moves.swapping.lock().await;
    let picked = match &input.token {
        Some(t) => Some(
            app.slices
                .moves
                .picked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|p| &p.token == t)
                .cloned()
                .ok_or_else(|| Error::Refused("Pick the file again: that choice has expired.".into()))?,
        ),
        None => None,
    };
    let svc = app.service();
    let (has_workspace, locked) = match &svc {
        Some(s) => {
            let s = s.clone();
            run(move || s.store().read(|c| Ok((query::workspace(c)?.is_some(), super::lock_state(c)?.is_some()))))
                .await?
        }
        None => (false, false),
    };
    // In recovery the file is one this build cannot read (a newer
    // Teambrew's), but it still holds a workspace: it is confirmed and kept
    // like any other, as a snapshot, since a backup archive needs a file
    // this build can read.
    let unreadable = svc.is_none() && ops::db_path(&app.dir).exists();
    if has_workspace && !locked && !input.confirm {
        return Err(Error::Refused(
            "Confirm first: the workspace on this computer becomes a backup archive, then the new one opens.".into(),
        ));
    }
    if unreadable && !input.confirm {
        return Err(Error::Refused(
            "Confirm first: the workspace file on this computer, from a newer Teambrew, is kept as a snapshot, \
             then the new one opens."
                .into(),
        ));
    }
    if picked.as_ref().is_some_and(|p| p.moved) && !input.fork {
        return Err(Error::Refused(
            "This file was moved to a server. Confirm that opening it here makes a separate copy.".into(),
        ));
    }

    // Take the open workspace out of service, and wait for requests that
    // still hold it, so the backup below sees every write this app made and
    // no connection is open during the swap.
    let old = std::mem::replace(&mut *app.mode.write().unwrap_or_else(|e| e.into_inner()), placeholder());
    drop(svc);
    if let Mode::Normal(s) = &old {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Arc::strong_count(s) > 1 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    // Keep the current workspace as a backup archive first, from the
    // quiet file. If that fails, nothing has changed: serve it again.
    let dir = app.dir.clone();
    let kept_as = if has_workspace {
        let d = dir.clone();
        let r = run(move || {
            let name = format!("{REPLACED_PREFIX}{}.tar", clock::stamp());
            backup::backup(&d, Some(&d.join("backups").join(&name)))?;
            Ok(name)
        })
        .await;
        match r {
            Ok(name) => Some(name),
            Err(e) => {
                *app.mode.write().unwrap_or_else(|e| e.into_inner()) = old;
                return Err(e);
            }
        }
    } else {
        None
    };
    drop(old);

    let app2 = app.clone();
    let source = picked.as_ref().map(|p| p.path.clone());
    let swapped = run(move || {
        let lock = &app2.lock;
        // Either way the file that goes is kept as a pre-restore snapshot first.
        let snapshot = match source {
            Some(path) => {
                let prepared = restore::prepare(lock.dir(), restore::Source::File(path))?;
                restore::commit(lock, prepared)?.previous_kept_as
            }
            None => remove_workspace_file(lock.dir())?,
        };
        Ok((upgrade::open_desktop(lock)?, snapshot))
    })
    .await;
    if let Some(p) = &picked {
        app.slices.moves.picked.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.token != p.token);
        if p.uploaded {
            let _ = fs::remove_file(&p.path);
        }
    }
    let (opened, snapshot) = match swapped {
        Ok(o) => o,
        Err(e) => {
            // Put the file that is there back in service.
            let app3 = app.clone();
            match run(move || upgrade::open_desktop(&app3.lock)).await {
                Ok(upgrade::Opened::Ready { store, .. }) => {
                    *app.mode.write().unwrap_or_else(|e| e.into_inner()) =
                        Mode::Normal(Arc::new(Service::new(Arc::new(store))));
                }
                Ok(upgrade::Opened::Newer { file, program, offers }) => {
                    *app.mode.write().unwrap_or_else(|e| e.into_inner()) = Mode::Recovery(Recovery {
                        reason: "newer_schema",
                        file_schema: file,
                        program_schema: program,
                        offers,
                    });
                }
                Err(_) => {}
            }
            return Err(e);
        }
    };
    let store = match opened {
        upgrade::Opened::Ready { store, .. } => store,
        upgrade::Opened::Newer { file, program, offers } => {
            *app.mode.write().unwrap_or_else(|e| e.into_inner()) =
                Mode::Recovery(Recovery { reason: "newer_schema", file_schema: file, program_schema: program, offers });
            return Err(Error::Refused("That file is from a newer Teambrew.".into()));
        }
    };
    let svc = Arc::new(Service::new(Arc::new(store)));
    let mut unlocked_as_fork = false;
    if picked.as_ref().is_some_and(|p| p.moved) {
        let s = svc.clone();
        let unlocked = run(move || {
            let owner = s.store().read(query::owner)?;
            let actor = Actor { user_id: owner.map(|o| o.id), via: Via::App, agent: None };
            s.command(&actor, None, super::service::unlock)
        })
        .await;
        if let Err(e) = unlocked {
            // The file is in place, still locked: serve it, so "Unlock and
            // keep editing here" can be tried again.
            *app.mode.write().unwrap_or_else(|e| e.into_inner()) = Mode::Normal(svc);
            return Err(e);
        }
        unlocked_as_fork = true;
    }
    *app.mode.write().unwrap_or_else(|e| e.into_inner()) = Mode::Normal(svc);
    // A file kept only as a snapshot (one this build cannot read) is named
    // by the snapshot.
    let kept_as = kept_as.or_else(|| {
        unreadable.then_some(snapshot).flatten().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
    });
    Ok(ReplaceReport { kept_as, opened: if picked.is_some() { "file" } else { "new" }, unlocked_as_fork })
}

/// Removes the workspace file and its -wal and -shm, after a checkpoint,
/// keeping it first as a pre-restore snapshot, as a restore does. The
/// caller holds the lock. The snapshot is what keeps a file this build
/// cannot read (a newer Teambrew's, in recovery): if it cannot be written,
/// nothing is removed. Returns the snapshot.
fn remove_workspace_file(dir: &Path) -> Result<Option<PathBuf>> {
    let path = ops::db_path(dir);
    if !path.exists() {
        return Ok(None);
    }
    let conn = db::connect(&path)?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    let snapdir = dir.join("snapshots");
    fs::create_dir_all(&snapdir)?;
    let snapshot = snapdir.join(format!("pre-restore-{}.db", clock::stamp()));
    ops::vacuum_into(&conn, &snapshot)?;
    drop(conn);
    ops::prune(&snapdir, "pre-restore-", KEEP_RESTORE_SNAPSHOTS)?;
    for suffix in ["-wal", "-shm"] {
        let p = dir.join(format!("{}{suffix}", db::DB_FILE));
        if p.exists() {
            fs::remove_file(p)?;
        }
    }
    fs::remove_file(&path)?;
    Ok(Some(snapshot))
}

async fn run<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| Error::Refused(format!("worker failed: {e}")))?
}
