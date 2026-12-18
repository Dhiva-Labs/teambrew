//! `crewline restore` on a team server (plan, 9.6, D17 and D19): every file
//! is hostile, the current file is kept as a snapshot, the secrets file
//! comes back with the archive, and the epoch rises above the backup's, the
//! replaced database's, a restore still waiting for the next start, and
//! `--epoch-above`. Sessions are kept unless `--sign-out-everyone`; the
//! admin page warns either way.

use std::io::Read;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;

use super::open::{PENDING_FILE, PendingRestore};
use super::store::{self, Epoch};
use crate::clock;
use crate::db;
use crate::error::{Error, Result};
use crate::ops::restore::{self, Prepared, Source};
use crate::ops::{DataLock, backup, db_path};

fn mode_of_db(path: &Path) -> Option<String> {
    let c = db::connect_untrusted(path).ok()?;
    c.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0)).optional().ok().flatten()
}

fn manifest_mode(archive: &Path) -> Option<String> {
    let mut tar = tar::Archive::new(std::fs::File::open(archive).ok()?);
    for e in tar.entries().ok()? {
        let mut e = e.ok()?;
        if e.path().ok()?.to_string_lossy() == backup::MANIFEST {
            let mut s = String::new();
            e.by_ref().take(1 << 20).read_to_string(&mut s).ok()?;
            let m: backup::Manifest = serde_json::from_str(&s).ok()?;
            return m.file.mode;
        }
    }
    None
}

/// Is this a server restore? The data folder holds a server file, or the
/// file to restore is one.
pub fn is_server(dir: &Path, file: Option<&Path>) -> bool {
    if mode_of_db(&db_path(dir)).as_deref() == Some("server") {
        return true;
    }
    match file {
        Some(f) => {
            let mut head = [0u8; 16];
            let is_sqlite =
                std::fs::File::open(f).and_then(|mut h| h.read(&mut head)).is_ok() && &head[..15] == b"SQLite format 3";
            let mode = if is_sqlite { mode_of_db(f) } else { manifest_mode(f) };
            mode.as_deref() == Some("server")
        }
        None => false,
    }
}

fn epoch_counter(path: &Path) -> Option<i64> {
    let c = db::connect_untrusted(path).ok()?;
    c.query_row("SELECT epoch_counter FROM instance LIMIT 1", [], |r| r.get(0)).ok()
}

/// The new epoch (D17): one more than the highest of the backup's counter,
/// the replaced database's and `above`, with a new random part.
pub fn next_epoch(backup: i64, current: Option<i64>, above: Option<i64>) -> Epoch {
    let floor = backup.max(current.unwrap_or(0)).max(above.unwrap_or(0));
    Epoch { counter: floor + 1, nonce: store::new_nonce() }
}

/// The secrets file inside a backup archive, if it has one.
fn archived_secrets(file: &Path) -> Result<Option<Vec<u8>>> {
    let Ok(f) = std::fs::File::open(file) else { return Ok(None) };
    let mut tar = tar::Archive::new(f);
    let Ok(entries) = tar.entries() else { return Ok(None) };
    for e in entries {
        let Ok(mut e) = e else { return Ok(None) };
        if e.path().map(|p| p.to_string_lossy() == backup::ARCHIVE_SECRETS).unwrap_or(false) {
            let mut v = Vec::new();
            e.by_ref().take(1 << 20).read_to_end(&mut v)?;
            serde_json::from_slice::<super::secrets::Secrets>(&v)
                .map_err(|e| Error::Refused(format!("the archive's secrets file is not readable: {e}")))?;
            return Ok(Some(v));
        }
    }
    Ok(None)
}

pub struct Planned {
    pub prepared: Prepared,
    pub epoch: Epoch,
    pub backup_epoch: i64,
    pub current_epoch: Option<i64>,
    secrets: Option<Vec<u8>>,
}

impl Planned {
    pub fn summary(&self) -> String {
        let mut s = self.prepared.summary();
        s.push_str(&format!(
            "\nThe epoch goes up to {} (the backup's was {}, this server's {}).",
            self.epoch.counter,
            self.backup_epoch,
            self.current_epoch.map(|c| c.to_string()).unwrap_or_else(|| "none".into())
        ));
        s.push_str(if self.secrets.is_some() {
            "\nThe archive's secrets file (two-factor key, SMTP password) replaces this server's; the old one is kept."
        } else {
            "\nThe archive has no secrets file: two-factor codes and the SMTP password from it will not work."
        });
        s
    }

    pub fn discard(self) {
        self.prepared.discard();
    }
}

/// The epoch a restore not yet started will set: after one restore, the
/// data folder's file is the backup, with the backup's old counter, and the
/// higher epoch waits in [`PENDING_FILE`] until the next start.
fn pending_counter(dir: &Path) -> Result<Option<i64>> {
    let p = dir.join(PENDING_FILE);
    let Ok(bytes) = std::fs::read(&p) else { return Ok(None) };
    let pending: PendingRestore = serde_json::from_slice(&bytes).map_err(|e| {
        Error::Refused(format!("{} is not readable ({e}); start the server once, or remove it.", p.display()))
    })?;
    Ok(Some(pending.epoch.counter))
}

pub fn plan(dir: &Path, source: Source, epoch_above: Option<i64>) -> Result<Planned> {
    let archive = match &source {
        Source::File(p) => Some(p.clone()),
        Source::PreUpgrade => None,
    };
    let pending = pending_counter(dir)?;
    let prepared = restore::prepare_mode(dir, source, "server")?;
    let backup_epoch = epoch_counter(prepared.candidate()).unwrap_or(0);
    let on_disk = if db_path(dir).exists() { epoch_counter(&db_path(dir)) } else { None };
    // What this server serves, or will at its next start.
    let current_epoch = on_disk.max(pending);
    let secrets = match archive {
        Some(a) => archived_secrets(&a)?,
        None => None,
    };
    Ok(Planned {
        epoch: next_epoch(backup_epoch, current_epoch, epoch_above),
        prepared,
        backup_epoch,
        current_epoch,
        secrets,
    })
}

pub struct Report {
    pub restored_from: PathBuf,
    pub previous_kept_as: Option<PathBuf>,
    pub epoch: Epoch,
}

/// Swaps the file in, leaving the epoch and the warning for the server's
/// next start (after any migration).
pub fn commit(lock: &DataLock, planned: Planned, sign_out_everyone: bool) -> Result<Report> {
    commit_with(lock, planned, sign_out_everyone, false)
}

/// [`commit`], and with `revoke_tokens` every API token and calendar link
/// ends at the next start too (`crewline restore --revoke-tokens`, D19).
pub fn commit_with(lock: &DataLock, planned: Planned, sign_out_everyone: bool, revoke_tokens: bool) -> Result<Report> {
    let dir = lock.dir();
    let pending = PendingRestore {
        epoch: planned.epoch.clone(),
        backup_time: planned.prepared.taken_at.clone(),
        restored_at: clock::now(),
        sign_out_everyone,
        events_lost: planned.prepared.events_lost,
        revoke_tokens,
    };
    let pfile = dir.join(PENDING_FILE);
    // An earlier restore still waiting for the next start: put it back if
    // this one fails, so its epoch is not lost.
    let earlier = std::fs::read(&pfile).ok();
    std::fs::write(&pfile, serde_json::to_vec_pretty(&pending)?)?;
    crate::config::tighten_file(&pfile)?;
    let r = match restore::commit(lock, planned.prepared) {
        Ok(r) => r,
        Err(e) => {
            let _ = match earlier {
                Some(bytes) => std::fs::write(&pfile, bytes),
                None => std::fs::remove_file(&pfile),
            };
            return Err(e);
        }
    };
    if let Some(bytes) = planned.secrets {
        let cur = super::secrets::path(dir);
        if cur.exists() {
            let keep = dir.join(format!("secrets.json.pre-restore-{}", clock::stamp()));
            std::fs::rename(&cur, &keep)?;
        }
        let tmp = dir.join("secrets.json.restoring");
        std::fs::write(&tmp, &bytes)?;
        crate::config::tighten_file(&tmp)?;
        std::fs::rename(&tmp, &cur)?;
    }
    Ok(Report { restored_from: r.restored_from, previous_kept_as: r.previous_kept_as, epoch: planned.epoch })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_epoch_rises_above_every_floor() {
        assert_eq!(super::next_epoch(3, Some(5), None).counter, 6);
        assert_eq!(super::next_epoch(7, Some(5), None).counter, 8);
        assert_eq!(super::next_epoch(3, None, Some(40)).counter, 41);
        let a = super::next_epoch(1, None, None);
        let b = super::next_epoch(1, None, None);
        assert_eq!(a.counter, b.counter);
        assert_ne!(a.nonce, b.nonce);
    }
}
