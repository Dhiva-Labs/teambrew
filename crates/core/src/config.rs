//! Where the workspace lives on disk, and the storage checks (plan, 9.1).

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The data folder of the `.deb`: `$XDG_DATA_HOME/crewline`, or
/// `~/.local/share/crewline`. Never `~/Documents`. On Windows,
/// `%LOCALAPPDATA%\Crewline` (plan, section 4).
pub fn default_data_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| Error::Refused("LOCALAPPDATA is not set; pass --data-dir".into()))?;
        return Ok(PathBuf::from(base).join("Crewline"));
    }
    #[allow(unreachable_code)]
    if let Some(x) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(x);
        if p.is_absolute() {
            return Ok(p.join("crewline"));
        }
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::Refused("HOME is not set; pass --data-dir".into()))?;
    Ok(PathBuf::from(home).join(".local/share/crewline"))
}

/// Creates the folder readable only by its owner, and tightens an existing
/// one. Refuses a folder that belongs to another user.
pub fn prepare_data_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let meta = fs::metadata(dir)?;
    if let Some(owner) = crate::platform::foreign_owner(&meta) {
        return Err(Error::Refused(format!(
            "{} belongs to another user (uid {owner}); Crewline will not use it",
            dir.display(),
        )));
    }
    if crate::platform::mode_of(&meta).is_some_and(|m| m & 0o077 != 0) {
        crate::platform::set_mode(dir, 0o700)?;
    }
    for sub in ["snapshots", "backups"] {
        let p = dir.join(sub);
        fs::create_dir_all(&p)?;
        crate::platform::set_mode(&p, 0o700)?;
    }
    Ok(())
}

/// Makes a file readable only by its owner.
pub fn tighten_file(path: &Path) -> Result<()> {
    if path.exists() {
        crate::platform::set_mode(path, 0o600)?;
    }
    Ok(())
}

/// The filesystem type of the mount holding `path`, from /proc/self/mountinfo.
pub fn fs_type(path: &Path) -> Option<String> {
    let path = fs::canonicalize(path).ok()?;
    let info = fs::read_to_string("/proc/self/mountinfo").ok()?;
    fs_type_from_mountinfo(&info, &path)
}

pub fn fs_type_from_mountinfo(info: &str, path: &Path) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for line in info.lines() {
        // id parent major:minor root mountpoint options [optional...] - fstype source superoptions
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let (Some(mp), Some(fstype)) = (left.split(' ').nth(4), right.split(' ').next()) else { continue };
        let mount_point = unescape(mp);
        let fstype = fstype.to_string();
        let mp = Path::new(&mount_point);
        if path.starts_with(mp) {
            let len = mount_point.len();
            if best.as_ref().is_none_or(|(l, _)| len >= *l) {
                best = Some((len, fstype));
            }
        }
    }
    best.map(|(_, t)| t)
}

fn unescape(s: &str) -> String {
    s.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

/// Network filesystems, where SQLite's WAL mode does not work.
pub fn is_network_fs(fstype: &str) -> bool {
    const NET: &[&str] = &[
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "9p",
        "afs",
        "ceph",
        "glusterfs",
        "lustre",
        "gpfs",
        "ncpfs",
        "coda",
        "davfs",
        "fuse.sshfs",
        "fuse.rclone",
        "fuse.s3fs",
        "fuse.gcsfuse",
        "fuse.davfs2",
        "fuse.glusterfs",
        "fuse.cephfs",
        "fuse.smbnetfs",
        "fuse.gvfsd-fuse",
    ];
    NET.contains(&fstype)
}

/// Is `dir` inside a Dropbox, OneDrive, Syncthing, Google Drive, iCloud or
/// Nextcloud folder? Best effort: marker files and the folder names those
/// tools use.
pub fn sync_folder(dir: &Path) -> Option<&'static str> {
    let dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    for a in dir.ancestors() {
        if a.join(".stfolder").exists() {
            return Some("Syncthing");
        }
        if a.join(".dropbox").exists() || a.join(".dropbox.cache").exists() {
            return Some("Dropbox");
        }
        if a.join(".owncloudsync.log").exists() || a.join(".sync_journal.db").exists() {
            return Some("Nextcloud");
        }
        let name = a.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if name == "Dropbox" || name.starts_with("Dropbox (") {
            return Some("Dropbox");
        }
        if name == "OneDrive" || name.starts_with("OneDrive - ") || name.starts_with("OneDrive-") {
            return Some("OneDrive");
        }
        if name == "Google Drive" || name == "GoogleDrive" || name.starts_with("Google Drive (") {
            return Some("Google Drive");
        }
        if name == "Nextcloud" || name == "ownCloud" {
            return Some("Nextcloud");
        }
        if name == "iCloud Drive" || name == "Mobile Documents" {
            return Some("iCloud Drive");
        }
        if name == "pCloudDrive" {
            return Some("pCloud");
        }
    }
    None
}

/// What the storage checks found. A network drive is refused unless
/// overridden; a sync folder only warns for a workspace on this computer.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Storage {
    pub fs_type: Option<String>,
    pub network: bool,
    pub sync_tool: Option<&'static str>,
}

impl Storage {
    pub fn inspect(dir: &Path) -> Storage {
        let fs_type = fs_type(dir);
        Storage { network: fs_type.as_deref().is_some_and(is_network_fs), fs_type, sync_tool: sync_folder(dir) }
    }

    pub fn refuse_network(&self, dir: &Path, override_ok: bool) -> Result<()> {
        if self.network && !override_ok {
            return Err(Error::Refused(format!(
                "{} is on a network drive ({}). SQLite's WAL mode does not work over a network filesystem, \
                 so Crewline will not open a workspace there. Move the data folder to a local disk, \
                 or start with --i-understand-network-fs.",
                dir.display(),
                self.fs_type.as_deref().unwrap_or("unknown")
            )));
        }
        Ok(())
    }

    pub fn sync_warning(&self) -> Option<String> {
        self.sync_tool.map(|tool| {
            format!(
                "Your workspace is inside a {tool} folder. Sync tools can copy the database without its \
                 -wal file, leaving a stale or broken copy on other computers. Keep the workspace outside synced folders."
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "\
22 1 259:3 / / rw,relatime shared:1 - ext4 /dev/nvme1n1p3 rw
40 22 0:45 / /home/me/net rw,relatime shared:20 - nfs4 server:/export rw,vers=4.2
41 22 0:46 / /home/me/ssh\\040box rw,nosuid shared:21 - fuse.sshfs me@box: rw
";

    #[test]
    fn finds_the_longest_mount() {
        assert_eq!(fs_type_from_mountinfo(INFO, Path::new("/home/me/x")).as_deref(), Some("ext4"));
        assert_eq!(fs_type_from_mountinfo(INFO, Path::new("/home/me/net/crewline")).as_deref(), Some("nfs4"));
        assert_eq!(fs_type_from_mountinfo(INFO, Path::new("/home/me/ssh box/c")).as_deref(), Some("fuse.sshfs"));
    }

    #[test]
    fn classifies_network_filesystems() {
        for t in ["nfs", "nfs4", "cifs", "smb3", "fuse.sshfs", "9p"] {
            assert!(is_network_fs(t), "{t}");
        }
        for t in ["ext4", "btrfs", "xfs", "tmpfs", "zfs", "fuse.portal"] {
            assert!(!is_network_fs(t), "{t}");
        }
    }

    #[test]
    fn spots_sync_folders() {
        let t = tempfile::tempdir().unwrap();
        let synced = t.path().join("Sync/work/crewline");
        fs::create_dir_all(&synced).unwrap();
        assert_eq!(sync_folder(&synced), None);
        fs::write(t.path().join("Sync/.stfolder"), "").unwrap();
        assert_eq!(sync_folder(&synced), Some("Syncthing"));
        let od = t.path().join("OneDrive - Contoso/crewline");
        fs::create_dir_all(&od).unwrap();
        assert_eq!(sync_folder(&od), Some("OneDrive"));
    }

    #[test]
    fn network_drive_is_refused_unless_overridden() {
        let s = Storage { fs_type: Some("nfs4".into()), network: true, sync_tool: None };
        assert!(s.refuse_network(Path::new("/x"), false).is_err());
        assert!(s.refuse_network(Path::new("/x"), true).is_ok());
    }
}
