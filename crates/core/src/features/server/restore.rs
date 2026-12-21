//! `teambrew restore` on a team server (plan, 9.6, D17 and D19): every file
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
    lan_files: Vec<(String, Vec<u8>)>,
    sealed: bool,
}

impl Planned {
    pub fn summary(&self) -> String {
        let mut s = self.prepared.summary();
        if self.sealed {
            s.push_str("\nThis is a sealed host archive (\"Move this team to a server\"): accounts, passwords, and tokens come along.");
        }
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
        if !self.lan_files.is_empty() {
            s.push_str("\nThe archive's team CA and instance key are restored too, so teammates' pins hold.");
        }
        s
    }

    pub fn discard(self) {
        self.prepared.discard();
    }
}

/// Reads known LAN key files (`lan/ca.key.pem`, `lan/ca.cert.pem`,
/// `lan/instance.key.pem`, `lan/tls.json`) from a sealed or host archive.
fn archived_lan_files(file: &Path) -> Vec<(String, Vec<u8>)> {
    let Ok(f) = std::fs::File::open(file) else { return vec![] };
    let mut tar = tar::Archive::new(f);
    let Ok(entries) = tar.entries() else { return vec![] };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let mut e = e;
        if let Ok(p) = e.path() {
            let name = p.to_string_lossy().to_string();
            if backup::ARCHIVE_LAN_FILES.contains(&name.as_str()) {
                let mut v = Vec::new();
                if e.by_ref().take(1 << 20).read_to_end(&mut v).is_ok() {
                    out.push((name, v));
                }
            }
        }
    }
    out
}

fn is_sealed_db(path: &Path) -> bool {
    let Ok(c) = db::connect_untrusted(path) else { return false };
    c.query_row("SELECT sealed_at IS NOT NULL FROM instance LIMIT 1", [], |r| r.get::<_, bool>(0)).unwrap_or(false)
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
    let secrets = match &archive {
        Some(a) => archived_secrets(a)?,
        None => None,
    };
    let lan_files = match &archive {
        Some(a) => archived_lan_files(a),
        None => vec![],
    };
    let sealed = is_sealed_db(prepared.candidate());
    Ok(Planned {
        epoch: next_epoch(backup_epoch, current_epoch, epoch_above),
        prepared,
        backup_epoch,
        current_epoch,
        secrets,
        lan_files,
        sealed,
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
/// ends at the next start too (`teambrew restore --revoke-tokens`, D19).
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
    // Preserve an `init --lan` box's own address settings when restoring a
    // sealed host archive onto it (plan, 9.6: "The box keeps its own IP as
    // its public address").
    let target_lan_box: Option<(Option<serde_json::Value>, Option<serde_json::Value>, Option<i64>)> =
        if planned.sealed && db_path(dir).exists() {
            db::connect_untrusted(&db_path(dir)).ok().and_then(|c| {
                if !crate::features::lan::host::is_lan_box(&c) {
                    return None;
                }
                let pub_url = store::setting(&c, "public_url").ok().flatten();
                let ip = store::setting(&c, "lan_box_ip").ok().flatten();
                let port: Option<i64> =
                    c.query_row("SELECT lan_port FROM instance LIMIT 1", [], |r| r.get(0)).ok().flatten();
                Some((pub_url, ip, port))
            })
        } else {
            None
        };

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
    if !planned.lan_files.is_empty() {
        let ldir = dir.join("lan");
        std::fs::create_dir_all(&ldir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&ldir, std::fs::Permissions::from_mode(0o700));
        }
        for (rel, bytes) in &planned.lan_files {
            if let Some(fname) = rel.strip_prefix("lan/") {
                let dest = ldir.join(fname);
                let tmp = dest.with_extension("restoring");
                std::fs::write(&tmp, bytes)?;
                crate::config::tighten_file(&tmp)?;
                std::fs::rename(&tmp, &dest)?;
            }
        }
    }
    // Restoring a sealed host archive onto a standalone server or LAN box:
    // clear the seal and lock, switch hosted_by -> 'service', and drop any
    // desktop-app Google client (plan, 9.6).
    if planned.sealed {
        let c = db::connect(&db_path(dir))?;
        c.execute(
            "UPDATE instance SET hosted_by = 'service', lock = NULL, moved_to = NULL, locked_at = NULL,
                                 sealed_at = NULL, sealed_seq = NULL, sharing = 'off', sharing_paused_by = NULL
             WHERE id = 1",
            [],
        )?;
        let _ = c.execute("DELETE FROM google_client WHERE kind = 'desktop'", []);
        if let Some((pub_url, ip, port)) = target_lan_box {
            let _ = store::set_setting(&c, crate::features::lan::host::SETTING_LAN_BOX, &serde_json::json!(true));
            if let Some(u) = pub_url {
                let _ = store::set_setting(&c, "public_url", &u);
            }
            if let Some(ip_val) = ip {
                let _ = store::set_setting(&c, "lan_box_ip", &ip_val);
            }
            if let Some(p) = port {
                let _ = c.execute("UPDATE instance SET lan_port = ?1 WHERE id = 1", [p]);
            }
        }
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
