//! Where the workspace lives on disk, and the storage checks (plan, 9.1).

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The data folder of the `.deb`: `$XDG_DATA_HOME/teambrew`, or
/// `~/.local/share/teambrew`. Never `~/Documents`. On Windows,
/// `%LOCALAPPDATA%\Teambrew` (plan, section 4).
///
/// Before 0.3.0-pre.2 the app was called Crewline and kept its data in
/// `crewline` (`Crewline` on Windows). [`default_data_dir`] moves that
/// folder here the first time it runs.
fn default_data_path() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| Error::Refused("LOCALAPPDATA is not set; pass --data-dir".into()))?;
        return Ok(PathBuf::from(base).join("Teambrew"));
    }
    #[allow(unreachable_code)]
    if let Some(x) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(x);
        if p.is_absolute() {
            return Ok(p.join("teambrew"));
        }
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::Refused("HOME is not set; pass --data-dir".into()))?;
    Ok(PathBuf::from(home).join(".local/share/teambrew"))
}

/// The default data folder, after moving an old Crewline one there if
/// this is the first start under the new name. Only the default folder is
/// ever moved: a `--data-dir` someone chose stays where it is.
pub fn default_data_dir() -> Result<PathBuf> {
    let dir = default_data_path()?;
    if let Some(old) = legacy_sibling(&dir) {
        migrate_legacy_dir(&old, &dir)?;
    }
    Ok(dir)
}

/// The same folder under the old product name, if `new` is one of ours.
pub fn legacy_sibling(new: &Path) -> Option<PathBuf> {
    let old = match new.file_name()?.to_str()? {
        "teambrew" => "crewline",
        "Teambrew" => "Crewline",
        _ => return None,
    };
    Some(new.with_file_name(old))
}

/// What [`migrate_legacy_dir`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Migrated {
    /// The new folder exists already, or there is no old one.
    Nothing,
    /// The old folder was renamed to the new one.
    Renamed,
    /// The folders are on different disks: the old one was copied and
    /// left in place, with a note saying where its data went.
    Copied,
}

/// The note left in an old folder that was copied rather than moved.
pub const LEGACY_NOTE: &str = "MOVED-TO-TEAMBREW.txt";

/// Moves the old Crewline data folder `old` to `new`, once: only when `new`
/// does not exist and `old` is a folder. Refuses while a program still
/// holds the old folder's lock (the old app is running), so it never moves
/// a workspace that is open. On the same disk this is a rename; across
/// disks it copies into a temporary folder beside `new`, renames that into
/// place, and keeps `old` with a note.
pub fn migrate_legacy_dir(old: &Path, new: &Path) -> Result<Migrated> {
    if fs::symlink_metadata(new).is_ok() || !old.is_dir() {
        return Ok(Migrated::Nothing);
    }
    if crate::ops::DataLock::held_elsewhere(old) {
        return Err(Error::Refused(format!(
            "The old Crewline app is still using {}. Close it, then start Teambrew again: \
             Teambrew moves that workspace to {} the first time it starts.",
            old.display(),
            new.display()
        )));
    }
    match fs::rename(old, new) {
        Ok(()) => return Ok(Migrated::Renamed),
        Err(e) if fs::symlink_metadata(new).is_ok() => return Err(e.into()),
        Err(_) => {}
    }
    // Most likely another disk: copy, then put the copy in place whole.
    let name = new.file_name().and_then(|n| n.to_str()).unwrap_or("teambrew");
    let tmp = new.with_file_name(format!(".{name}.migrating"));
    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    copy_tree(old, &tmp)?;
    fs::rename(&tmp, new)?;
    let note = format!(
        "Teambrew (formerly Crewline) copied this folder to\n{}\nand uses that copy now. \
         This folder is no longer used; delete it once you have checked that copy.\n",
        new.display()
    );
    let _ = fs::write(old.join(LEGACY_NOTE), note);
    Ok(Migrated::Copied)
}

/// Copies a folder: files keep their permissions; links are copied as links
/// where the system has them and skipped elsewhere.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir(to)?;
    fs::set_permissions(to, fs::metadata(from)?.permissions())?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&src, &dst)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(&src)?, &dst)?;
        } else {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Before 0.3.0-pre.2 the environment variables were named `CREWLINE_*`.
/// For each one set without its `TEAMBREW_*` name, this sets the new name
/// too, so old service files and scripts keep working, and says once on
/// stderr which old names it saw. Call it first thing in `main`, before
/// any thread starts.
pub fn adopt_legacy_env() {
    let mut adopted = Vec::new();
    for (key, value) in std::env::vars_os() {
        let Some(rest) = key.to_str().and_then(|k| k.strip_prefix("CREWLINE_")) else { continue };
        let new = format!("TEAMBREW_{rest}");
        if std::env::var_os(&new).is_none() {
            // SAFETY: called at the start of main, while the process has
            // one thread, so nothing reads the environment concurrently.
            unsafe { std::env::set_var(&new, &value) };
            adopted.push(format!("CREWLINE_{rest}"));
        }
    }
    if !adopted.is_empty() {
        eprintln!("teambrew: using {} (old names; rename them to TEAMBREW_...)", adopted.join(", "));
    }
}

/// Creates the folder readable only by its owner, and tightens an existing
/// one. Refuses a folder that belongs to another user.
pub fn prepare_data_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let meta = fs::metadata(dir)?;
    if let Some(owner) = crate::platform::foreign_owner(&meta) {
        return Err(Error::Refused(format!(
            "{} belongs to another user (uid {owner}); Teambrew will not use it",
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
                 so Teambrew will not open a workspace there. Move the data folder to a local disk, \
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
        assert_eq!(fs_type_from_mountinfo(INFO, Path::new("/home/me/net/teambrew")).as_deref(), Some("nfs4"));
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
        let synced = t.path().join("Sync/work/teambrew");
        fs::create_dir_all(&synced).unwrap();
        assert_eq!(sync_folder(&synced), None);
        fs::write(t.path().join("Sync/.stfolder"), "").unwrap();
        assert_eq!(sync_folder(&synced), Some("Syncthing"));
        let od = t.path().join("OneDrive - Contoso/teambrew");
        fs::create_dir_all(&od).unwrap();
        assert_eq!(sync_folder(&od), Some("OneDrive"));
    }

    #[test]
    fn network_drive_is_refused_unless_overridden() {
        let s = Storage { fs_type: Some("nfs4".into()), network: true, sync_tool: None };
        assert!(s.refuse_network(Path::new("/x"), false).is_err());
        assert!(s.refuse_network(Path::new("/x"), true).is_ok());
    }

    fn old_workspace(parent: &Path) -> PathBuf {
        let old = parent.join("crewline");
        fs::create_dir_all(old.join("backups")).unwrap();
        fs::write(old.join("crewline.db"), b"db").unwrap();
        fs::write(old.join("backups/crewline-backup-1.tar"), b"tar").unwrap();
        old
    }

    #[test]
    fn names_the_old_folder() {
        assert_eq!(
            legacy_sibling(Path::new("/h/.local/share/teambrew")),
            Some(PathBuf::from("/h/.local/share/crewline"))
        );
        assert_eq!(legacy_sibling(Path::new("C:/x/Teambrew")), Some(PathBuf::from("C:/x/Crewline")));
        assert_eq!(legacy_sibling(Path::new("/srv/plan")), None);
    }

    #[test]
    fn moves_the_old_folder_once() {
        let t = tempfile::tempdir().unwrap();
        let old = old_workspace(t.path());
        let new = t.path().join("teambrew");
        assert_eq!(migrate_legacy_dir(&old, &new).unwrap(), Migrated::Renamed);
        assert!(!old.exists());
        assert_eq!(fs::read(new.join("crewline.db")).unwrap(), b"db");
        assert_eq!(fs::read(new.join("backups/crewline-backup-1.tar")).unwrap(), b"tar");
        // A second start, and an old folder made again later, change nothing.
        old_workspace(t.path());
        assert_eq!(migrate_legacy_dir(&old, &new).unwrap(), Migrated::Nothing);
        assert!(old.join("crewline.db").exists());
    }

    #[test]
    fn leaves_things_alone_without_an_old_folder() {
        let t = tempfile::tempdir().unwrap();
        let new = t.path().join("teambrew");
        assert_eq!(migrate_legacy_dir(&t.path().join("crewline"), &new).unwrap(), Migrated::Nothing);
        assert!(!new.exists());
    }

    #[test]
    fn refuses_while_the_old_app_runs() {
        let t = tempfile::tempdir().unwrap();
        let old = old_workspace(t.path());
        let new = t.path().join("teambrew");
        let held = crate::ops::DataLock::try_acquire(&old).unwrap();
        let e = migrate_legacy_dir(&old, &new).unwrap_err().to_string();
        assert!(e.contains("still using"), "{e}");
        assert!(old.join("crewline.db").exists() && !new.exists());
        drop(held);
        assert_eq!(migrate_legacy_dir(&old, &new).unwrap(), Migrated::Renamed);
    }

    #[test]
    fn copies_across_disks_and_keeps_the_old_folder() {
        // /dev/shm is a tmpfs, so a rename from there to the temp folder
        // fails with EXDEV where the two are different filesystems.
        let shm = Path::new("/dev/shm");
        if !shm.is_dir() {
            return;
        }
        let a = tempfile::tempdir_in(shm).unwrap();
        let b = tempfile::tempdir().unwrap();
        let old = old_workspace(a.path());
        let new = b.path().join("teambrew");
        let got = migrate_legacy_dir(&old, &new).unwrap();
        assert_eq!(fs::read(new.join("crewline.db")).unwrap(), b"db");
        assert_eq!(fs::read(new.join("backups/crewline-backup-1.tar")).unwrap(), b"tar");
        assert!(!b.path().join(".teambrew.migrating").exists());
        if got == Migrated::Copied {
            assert!(old.join("crewline.db").exists());
            assert!(fs::read_to_string(old.join(LEGACY_NOTE)).unwrap().contains(&new.display().to_string()));
        }
    }
}
