//! The few calls that differ between Linux and Windows, in one place.
//!
//! On Linux every function here does exactly what the call sites did before
//! (chmod, flock, statvfs, getrlimit, SIGTERM). On Windows:
//! - File modes do not exist. [`set_mode`] and [`OpenModeExt::private_mode`]
//!   do nothing, and [`mode_of`] and [`uid_of`] answer `None`, so the doctor
//!   reports "not checked" instead of a failure. The default data folder,
//!   `%LOCALAPPDATA%\Teambrew`, inherits the user profile's ACL (the user,
//!   SYSTEM and Administrators only); a custom `--data-dir` gets whatever ACL
//!   its parent has (docs/INSTALL-windows.md).
//! - The program lock is `LockFileEx` through `std::fs::File::try_lock`.
//! - Free space is not measured (`None`, so the check is skipped).
//! - "Terminate" is the console close or system shutdown event.

use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

/// Sets a Unix permission mode; a no-op on Windows.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// The permission bits (`mode & 0o777`), or `None` where there are none.
pub fn mode_of(meta: &Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// The owning uid, or `None` where there is none.
pub fn uid_of(meta: &Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(meta.uid())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// This process's effective uid, or `None` where there is none.
pub fn euid() -> Option<u32> {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions.
        Some(unsafe { libc::geteuid() })
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Does `meta` belong to someone other than this process's user? Always
/// false where ownership is not a uid (Windows).
pub fn foreign_owner(meta: &Metadata) -> Option<u32> {
    match (uid_of(meta), euid()) {
        (Some(owner), Some(me)) if owner != me => Some(owner),
        _ => None,
    }
}

/// Everything this process creates is readable only by its user (umask
/// 077); a no-op on Windows.
pub fn private_umask() {
    #[cfg(unix)]
    // SAFETY: umask has no preconditions.
    unsafe {
        libc::umask(0o077);
    }
}

/// `OpenOptions::mode` where it exists.
pub trait OpenModeExt {
    fn private_mode(&mut self, mode: u32) -> &mut Self;
}

impl OpenModeExt for std::fs::OpenOptions {
    fn private_mode(&mut self, mode: u32) -> &mut Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            self.mode(mode)
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            self
        }
    }
}

impl OpenModeExt for tokio::fs::OpenOptions {
    fn private_mode(&mut self, mode: u32) -> &mut Self {
        #[cfg(unix)]
        {
            self.mode(mode)
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            self
        }
    }
}

/// Takes an exclusive, non-blocking lock on `file`; false when another
/// process holds it.
pub fn try_lock_exclusive(file: &File) -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: flock only reads the descriptor of an open file.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
    }
    #[cfg(not(unix))]
    {
        file.try_lock().is_ok()
    }
}

/// Free bytes on the filesystem holding `dir`; `None` when not measured.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        let c = CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        Some(st.f_bavail as u64 * st.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// The soft limit on open descriptors. Windows has no such limit on
/// sockets, so it answers a generous fixed figure.
// rlim_t is u64 here but not on every Unix.
#[allow(clippy::unnecessary_cast)]
pub fn open_files_soft_limit() -> u64 {
    #[cfg(unix)]
    {
        let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: getrlimit only writes the struct it is given.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } == 0 { r.rlim_cur as u64 } else { 1024 }
    }
    #[cfg(not(unix))]
    {
        8192
    }
}

/// Resolves when the system asks this process to stop: SIGTERM on Unix, the
/// console close or shutdown event on Windows. Never resolves when the
/// handler cannot be installed.
pub async fn terminate() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut t) => {
                t.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        match (windows::ctrl_close(), windows::ctrl_shutdown()) {
            (Ok(mut close), Ok(mut shutdown)) => {
                tokio::select! {
                    _ = close.recv() => {},
                    _ = shutdown.recv() => {},
                }
            }
            _ => std::future::pending::<()>().await,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::future::pending::<()>().await
    }
}

/// This computer's host name: `/proc/sys/kernel/hostname` on Linux (as
/// before), `COMPUTERNAME` on Windows.
pub fn hostname() -> Option<String> {
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|s| s.trim().to_string())
    }
}
