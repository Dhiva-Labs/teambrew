//! `teambrew backup`: one archive with a consistent, checked database copy
//! and a manifest (plan, 9.6). A desktop workspace kept on this computer has
//! no config or secrets file yet; those join the archive when they exist.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{FileInfo, db_path, file_info, vacuum_into};
use crate::clock;
use crate::db;
use crate::error::{Error, Result};

pub const KEEP_BACKUPS: usize = 14;
pub const MANIFEST: &str = "manifest.json";
pub const ARCHIVE_DB: &str = "crewline.db";

/// The start of a backup archive's name.
pub const BACKUP_PREFIX: &str = "teambrew-backup-";
/// The start of the name of a backup written before the rename to Teambrew
/// (0.3.0-pre.2). Those are still listed, restored and pruned.
pub const OLD_BACKUP_PREFIX: &str = "crewline-backup-";

/// What follows either backup prefix: the time stamp and the extension.
pub fn after_backup_prefix(name: &str) -> Option<&str> {
    name.strip_prefix(BACKUP_PREFIX).or_else(|| name.strip_prefix(OLD_BACKUP_PREFIX))
}
/// A team server's secrets file (plan, 9.6): it joins the archive when the
/// data folder has one.
pub const ARCHIVE_SECRETS: &str = "secrets.json";
/// An off-machine desktop host backup's encrypted secrets bundle (plan, 9.6).
pub const ARCHIVE_SECRETS_ENC: &str = "secrets.enc";
/// Known LAN TLS and identity files inside a host or sealed backup archive.
pub const ARCHIVE_LAN_FILES: &[&str] = &["lan/ca.key.pem", "lan/ca.cert.pem", "lan/instance.key.pem", "lan/tls.json"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub created_at: String,
    pub crewline_version: String,
    pub file: FileInfo,
}

#[derive(Debug, Serialize)]
pub struct BackupReport {
    pub path: PathBuf,
    pub manifest: Manifest,
    pub bytes: u64,
}

/// Writes a backup archive to `out`, or to `backups/` (keeping the last 14).
pub fn backup(dir: &Path, out: Option<&Path>) -> Result<BackupReport> {
    let src = db_path(dir);
    if !src.exists() {
        return Err(Error::NotFound("workspace file"));
    }
    let conn = db::connect(&src)?;
    let info = file_info(&conn)?;
    if info.schema > db::migrate::LATEST {
        return Err(db::migrate::newer(info.schema));
    }
    let stamp = clock::stamp();
    let folder = match out {
        Some(p) => p.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")),
        None => dir.join("backups"),
    };
    fs::create_dir_all(&folder)?;
    let copy = folder.join(format!(".{BACKUP_PREFIX}{stamp}.db.tmp"));
    let mut unfinished = Unfinished(vec![copy.clone()]);
    vacuum_into(&conn, &copy)?;
    drop(conn);

    let manifest = Manifest {
        format: 1,
        created_at: clock::now(),
        crewline_version: super::upgrade::VERSION.to_string(),
        file: info,
    };
    let dest = match out {
        Some(p) => p.to_path_buf(),
        None => folder.join(format!("{BACKUP_PREFIX}{stamp}.tar")),
    };
    let tmp = dest.with_extension("tar.tmp");
    unfinished.0.push(tmp.clone());
    {
        let f = File::create(&tmp)?;
        crate::config::tighten_file(&tmp)?;
        let mut tar = tar::Builder::new(f);
        let body = serde_json::to_vec_pretty(&manifest)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o600);
        h.set_mtime(chrono::Utc::now().timestamp().max(0) as u64);
        h.set_cksum();
        tar.append_data(&mut h, MANIFEST, body.as_slice())?;
        let mut dbf = File::open(&copy)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(dbf.metadata()?.len());
        h.set_mode(0o600);
        h.set_mtime(chrono::Utc::now().timestamp().max(0) as u64);
        h.set_cksum();
        tar.append_data(&mut h, ARCHIVE_DB, &mut dbf)?;
        let secrets = dir.join(ARCHIVE_SECRETS);
        if secrets.exists() {
            let body = fs::read(&secrets)?;
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o600);
            h.set_mtime(chrono::Utc::now().timestamp().max(0) as u64);
            h.set_cksum();
            tar.append_data(&mut h, ARCHIVE_SECRETS, body.as_slice())?;
        }
        let f = tar.into_inner()?;
        f.sync_all()?;
    }
    fs::remove_file(&copy)?;
    fs::rename(&tmp, &dest)?;
    unfinished.0.clear();
    super::fsync_dir(&folder);
    if out.is_none() {
        super::prune_any(&folder, &[BACKUP_PREFIX, OLD_BACKUP_PREFIX], KEEP_BACKUPS)?;
    }
    let bytes = fs::metadata(&dest)?.len();
    Ok(BackupReport { path: dest, manifest, bytes })
}

/// Reads a backup archive's manifest and extracts its database to `dest`.
/// Only the two expected entries are accepted, and nothing is written
/// anywhere but `dest`.
pub fn extract(archive: &Path, dest: &Path) -> Result<Manifest> {
    let mut tar = tar::Archive::new(File::open(archive)?);
    let mut manifest: Option<Manifest> = None;
    let mut got_db = false;
    for entry in tar.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            return Err(Error::Refused("the archive holds something other than plain files".into()));
        }
        let name = entry.path()?.to_string_lossy().to_string();
        match name.as_str() {
            MANIFEST if manifest.is_none() => {
                let mut s = String::new();
                entry.by_ref().take(1 << 20).read_to_string(&mut s)?;
                manifest = Some(serde_json::from_str(&s).map_err(|e| Error::Refused(format!("bad manifest: {e}")))?);
            }
            ARCHIVE_DB if !got_db => {
                let mut f = File::create(dest)?;
                crate::config::tighten_file(dest)?;
                std::io::copy(&mut entry, &mut f)?;
                f.sync_all()?;
                got_db = true;
            }
            // Read by the server's and host's restore, never written here.
            ARCHIVE_SECRETS | ARCHIVE_SECRETS_ENC => {}
            other if ARCHIVE_LAN_FILES.contains(&other) => {}
            other => return Err(Error::Refused(format!("unexpected entry in the archive: {other}"))),
        }
    }
    match (manifest, got_db) {
        (Some(m), true) => Ok(m),
        _ => Err(Error::Refused("not a Teambrew backup archive".into())),
    }
}

/// The newest backup archive in `backups/`, by name.
pub fn last_backup(dir: &Path) -> Option<PathBuf> {
    let mut names: Vec<(String, PathBuf)> = fs::read_dir(dir.join("backups"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let stamp = after_backup_prefix(&name).filter(|s| s.ends_with(".tar"))?.to_string();
            Some((stamp, e.path()))
        })
        .collect();
    names.sort();
    names.pop().map(|(_, p)| p)
}

/// The files of a backup that has not finished: removed if it stops early,
/// so a failure (a full disk, say) leaves nothing behind.
struct Unfinished(Vec<PathBuf>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}
