//! The release and operations commands refuse a data folder that belongs to
//! another user (docs/SECURITY.md), so a plain `sudo teambrew backup` can't
//! leave root-owned files the service can't read.

use std::os::unix::fs::MetadataExt;
use std::process::Command;

#[test]
fn commands_refuse_a_data_folder_of_another_user() {
    // `/` belongs to root: someone else's folder, unless this runs as root.
    let other = std::path::Path::new("/");
    if std::fs::metadata(other).unwrap().uid() == unsafe { libc::geteuid() } {
        eprintln!("skipped: / is this user's own folder here");
        return;
    }
    for args in [
        vec!["backup"],
        vec!["migrate", "--check"],
        vec!["update-check"],
        vec!["update-check", "--off"],
        vec!["reminders"],
    ] {
        let out =
            Command::new(env!("CARGO_BIN_EXE_teambrew")).args(&args).arg("--data-dir").arg(other).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(err.contains("belongs to another user"), "{args:?}: {err}");
        assert!(err.contains("sudo -u"), "{args:?} says how to run it: {err}");
    }
}
