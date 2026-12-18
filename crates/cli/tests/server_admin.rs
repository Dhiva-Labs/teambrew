//! `crewline admin ...` and `setup-link` from a shell (plan, 9.5): they open
//! the server's existing file as it is, and never create, migrate or
//! restore one, so a wrong or default data folder never quietly becomes a
//! new server.

use std::path::Path;
use std::process::{Command, Output};

use crewline_core::features::server::open;
use crewline_core::ops::DataLock;

/// Runs `crewline <args>` with every default folder pointed into `home`, so
/// a mistake can't reach the real data folder.
fn crewline(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crewline"))
        .args(args)
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("CREWLINE_DATA_DIR", home.join("default-data"))
        .env_remove("CREWLINE_PUBLIC_URL")
        .output()
        .unwrap()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn admin_commands_never_make_a_server_in_an_empty_folder() {
    let home = tempfile::tempdir().unwrap();
    let empty = home.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let missing = home.path().join("missing");
    for dir in [&empty, &missing] {
        let d = dir.to_str().unwrap();
        for args in [
            vec!["admin", "list-users", "--data-dir", d],
            vec!["admin", "reset-password", "x@example.com", "--data-dir", d],
            vec!["setup-link", "--no-check", "--public-url", "https://plan.example.com", "--data-dir", d],
        ] {
            let out = crewline(home.path(), &args);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{args:?} succeeded: {err}");
            assert!(err.contains("holds no team server workspace"), "{args:?}: {err}");
        }
    }
    // Without --data-dir: the default folder (CREWLINE_DATA_DIR here) is
    // refused the same way, and stays unmade.
    let out = crewline(home.path(), &["admin", "list-users"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("holds no team server workspace"), "{err}");
    assert!(entries(&empty).is_empty(), "{:?}", entries(&empty));
    assert!(!missing.exists());
    // Nor did the default folder get one.
    assert!(!home.path().join("default-data").exists());
    assert!(!home.path().join("data").exists());
}

#[test]
fn admin_commands_work_on_the_servers_own_file() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("server");
    std::fs::create_dir(&dir).unwrap();
    {
        // The server's first start makes the folder's layout and the file.
        crewline_core::config::prepare_data_dir(&dir).unwrap();
        let lock = DataLock::try_acquire(&dir).unwrap();
        open::open_server(&lock).unwrap();
    }
    let before = entries(&dir);
    let out = crewline(home.path(), &["admin", "list-users", "--json", "--data-dir", dir.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let d = dir.to_str().unwrap();
    let out = crewline(
        home.path(),
        &["admin", "reset-password", "x@example.com", "--public-url", "https://plan.example.com", "--data-dir", d],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nobody here signs in with x@example.com"));
    // Nothing new beside the file (no snapshot, no restore applied).
    let after: Vec<String> = entries(&dir).into_iter().filter(|n| !n.starts_with("crewline.db-")).collect();
    let before: Vec<String> = before.into_iter().filter(|n| !n.starts_with("crewline.db-")).collect();
    assert_eq!(after, before);
}
