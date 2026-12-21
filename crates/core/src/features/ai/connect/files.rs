//! Reading and writing a Claude app's config file safely: never through a
//! link, a one-time backup next to it, then a temp file (0600 from the
//! start, since it holds a token) renamed over the original.

use std::io::Write;
use std::path::{Path, PathBuf};

pub const BACKUP_SUFFIX: &str = ".teambrew-backup";

/// The file's text, or None when it does not exist. A link is refused:
/// Teambrew writes only the exact path it knows, never where a link points.
pub fn read(path: &Path) -> Result<Option<String>, String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "{} is a link to another file, so Teambrew leaves it alone. Add the entry by hand instead.",
                path.display()
            ));
        }
        Ok(m) if !m.is_file() => return Err(format!("{} is not a file.", path.display())),
        Ok(_) => {}
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    String::from_utf8(bytes).map(Some).map_err(|_| format!("{} is not UTF-8 text.", path.display()))
}

pub fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(BACKUP_SUFFIX);
    PathBuf::from(s)
}

/// Copies the file to `<file>.teambrew-backup` the first time only (the
/// person's own version from before Teambrew ever touched it). Some(path)
/// when a backup was made now.
pub fn backup_once(path: &Path) -> Result<Option<PathBuf>, String> {
    let b = backup_path(path);
    if !path.is_file() || std::fs::symlink_metadata(&b).is_ok() {
        return Ok(None);
    }
    let data = std::fs::read(path).map_err(|e| format!("Could not back up {}: {e}", path.display()))?;
    write_new(&b, &data).map_err(|e| format!("Could not write the backup {}: {e}", b.display()))?;
    Ok(Some(b))
}

fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = open_private(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// Writes `text` to `path` atomically: a private temp file in the same
/// folder, then a rename. Makes the folder (0700) when it is missing. The
/// result is 0600 on Unix.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| format!("{} has no folder", path.display()))?;
    if !dir.exists() {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    }
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("{} is a link to another file, so Teambrew leaves it alone.", path.display()));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.teambrew-{}", crate::features::ai::tokens::random_hex(6)));
    let res = (|| -> std::io::Result<()> {
        write_new(&tmp, text.as_bytes())?;
        std::fs::rename(&tmp, path)?;
        crate::platform::set_mode(path, 0o600)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Could not write {}: {e}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_is_atomic_private_and_backs_up_once() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a/b/conf.json");
        assert_eq!(read(&p).unwrap(), None);
        assert_eq!(backup_once(&p).unwrap(), None, "nothing to back up yet");
        write_atomic(&p, "{\"v\":1}").unwrap();
        assert_eq!(read(&p).unwrap().as_deref(), Some("{\"v\":1}"));
        let made = backup_once(&p).unwrap().unwrap();
        assert_eq!(made, t.path().join("a/b/conf.json.teambrew-backup"));
        write_atomic(&p, "{\"v\":2}").unwrap();
        assert_eq!(backup_once(&p).unwrap(), None, "only the first time");
        assert_eq!(std::fs::read_to_string(&made).unwrap(), "{\"v\":1}");
        // No temp files left behind.
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&made).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(t.path().join("a")).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_are_refused() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real.json");
        std::fs::write(&real, "{}").unwrap();
        let link = t.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read(&link).unwrap_err().contains("link"));
        assert!(write_atomic(&link, "{\"x\":1}").is_err());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "{}");
    }
}
