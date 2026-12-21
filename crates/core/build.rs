// The UI is embedded from ui/dist. Make sure the folder exists, so a build
// without the UI still compiles (it then serves a notice instead).
fn main() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
    if !dist.exists() {
        std::fs::create_dir_all(&dist).expect("create ui/dist");
    }
    println!("cargo:rerun-if-changed=../../ui/dist");
    // A release build may embed the bundled Google client (docs/GOOGLE.md).
    // Each build-time value may still be given by its old CREWLINE_ name.
    for name in ["GOOGLE_CLIENT_ID", "GOOGLE_CLIENT_SECRET", "GOOGLE_RELAY_URL", "CHANNEL"] {
        let (new, old) = (format!("TEAMBREW_{name}"), format!("CREWLINE_{name}"));
        println!("cargo:rerun-if-env-changed={new}");
        println!("cargo:rerun-if-env-changed={old}");
        if std::env::var_os(&new).is_none()
            && let Ok(v) = std::env::var(&old)
        {
            println!("cargo:rustc-env={new}={v}");
        }
    }
}
