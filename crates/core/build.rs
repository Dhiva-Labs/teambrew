// The UI is embedded from ui/dist. Make sure the folder exists, so a build
// without the UI still compiles (it then serves a notice instead).
fn main() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
    if !dist.exists() {
        std::fs::create_dir_all(&dist).expect("create ui/dist");
    }
    println!("cargo:rerun-if-changed=../../ui/dist");
}
