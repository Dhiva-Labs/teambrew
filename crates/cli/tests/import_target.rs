//! `crewline import` never turns the desktop app's own data folder into a
//! server's: with no --data-dir and no workspace file there, it is refused
//! and nothing is written.

use std::process::Command;

#[test]
fn import_without_a_data_dir_never_makes_the_desktop_folder_a_server() {
    let home = tempfile::tempdir().unwrap();
    let xdg = home.path().join("xdg");
    let file = home.path().join("some.tar");
    std::fs::write(&file, b"not checked: refused before").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_crewline"))
        .arg("import")
        .arg(&file)
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", &xdg)
        .env_remove("CREWLINE_DATA_DIR")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--data-dir"), "{err}");
    assert!(!xdg.join("crewline").join("crewline.db").exists());
}
