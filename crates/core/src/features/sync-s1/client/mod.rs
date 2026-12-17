//! This computer's side of offline copies (SYNC.md, sections 7 to 9 and 11).
//!
//! Everything sits in the desktop app's data folder, folders 0700 and files
//! 0600, and none of it is ever in a backup, a bundle or an export:
//!
//! ```text
//! <data>/
//!   sync/<instance_id>.json          this computer's settings for one team's copy
//!   sync/<instance_id>.token         only with "Save on this computer without encryption"
//!   replicas/<instance_id>.db        the confirmed copy, instance.mode = 'replica'
//!   replicas/<instance_id>.db.building
//!   replicas/archive/<instance_id>-e<counter>-<stamp>.db   archived by a reset; 30 days
//! ```
//!
//! - [`engine`]: one team's copy: sign-in, snapshot, pull, resets, rebuilds,
//!   wipes, status.
//! - [`replica`]: the replica file: schema, applying lines and pages, swaps.
//! - [`validate`]: checks every incoming line and page before it touches SQLite.
//! - [`transport`]: how the engine reaches the authority (L1's pinned client
//!   at integration; an in-process router in tests).
//! - [`keyring`]: where the device token lives.
//! - [`view`]: the read-only copy view, served on its own loopback listener.
//! - [`archive`]: archives and "Export what the server lost".
//! - [`bridge`]: offline reads for `crewline mcp --team`.
//! - [`pending`]: "Export pending changes" (empty in S1: no outbox yet).

pub mod archive;
pub mod bridge;
pub mod engine;
pub mod keyring;
pub mod pending;
pub mod replica;
pub mod settings;
pub mod transport;
pub mod validate;
pub mod view;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The folders and files of one team's copy.
#[derive(Clone, Debug)]
pub struct Paths {
    pub dir: PathBuf,
    pub instance_id: String,
}

impl Paths {
    /// Checks the instance id's shape, so it can never escape the folders.
    pub fn new(dir: &Path, instance_id: &str) -> Result<Paths> {
        let ok = !instance_id.is_empty()
            && instance_id.len() <= 64
            && instance_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !ok {
            return Err(Error::Invalid("an instance id is letters, digits and dashes".into()));
        }
        Ok(Paths { dir: dir.to_path_buf(), instance_id: instance_id.to_string() })
    }

    pub fn sync_dir(&self) -> PathBuf {
        self.dir.join("sync")
    }

    pub fn replicas_dir(&self) -> PathBuf {
        self.dir.join("replicas")
    }

    pub fn archive_dir(&self) -> PathBuf {
        self.replicas_dir().join("archive")
    }

    pub fn settings(&self) -> PathBuf {
        self.sync_dir().join(format!("{}.json", self.instance_id))
    }

    pub fn token_file(&self) -> PathBuf {
        self.sync_dir().join(format!("{}.token", self.instance_id))
    }

    pub fn replica(&self) -> PathBuf {
        self.replicas_dir().join(format!("{}.db", self.instance_id))
    }

    pub fn building(&self) -> PathBuf {
        self.replicas_dir().join(format!("{}.db.building", self.instance_id))
    }

    /// Makes the folders, readable only by their owner.
    pub fn ensure_dirs(&self) -> Result<()> {
        for d in [self.sync_dir(), self.replicas_dir(), self.archive_dir()] {
            fs::create_dir_all(&d)?;
            fs::set_permissions(&d, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}

/// Removes a SQLite file with its -wal and -shm, if they exist.
pub fn remove_db(path: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let p = PathBuf::from(format!("{}{suffix}", path.display()));
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Writes a file atomically: `.tmp`, fsync, rename; 0600.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    {
        let mut f = fs::OpenOptions::new().create(true).truncate(true).write(true).open(&tmp)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent()
        && let Ok(d) = fs::File::open(parent)
    {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Tidies the copies at start (SYNC.md, 7.1): removes `*.building` files,
/// `-wal` and `-shm` files with no main file, and archives older than 30
/// days. Answers how many files it removed.
pub fn tidy(dir: &Path) -> Result<usize> {
    let mut n = 0;
    let replicas = dir.join("replicas");
    for folder in [replicas.clone(), replicas.join("archive")] {
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            let orphan = ["-wal", "-shm"].iter().any(|s| {
                name.strip_suffix(s).is_some_and(|main| !folder.join(main).exists())
            });
            if name.contains(".building") || orphan {
                fs::remove_file(&p)?;
                n += 1;
            }
        }
    }
    n += archive::purge_old_archives(dir)?;
    Ok(n)
}
