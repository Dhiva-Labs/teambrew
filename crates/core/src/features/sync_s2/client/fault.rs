//! Test-only kill points (docs/dev/SYNC.md, 13.1). In debug builds, when
//! `CREWLINE_SYNC_FAULT` names the point reached, the process stops there:
//! with `CREWLINE_SYNC_FAULT_MARKER` set it writes that file and waits to be
//! killed (the test sends SIGKILL); otherwise it aborts. Release builds
//! compile this to nothing.

pub fn hit(point: &str) {
    #[cfg(debug_assertions)]
    if std::env::var("CREWLINE_SYNC_FAULT").is_ok_and(|want| want == point) {
        if let Some(marker) = std::env::var_os("CREWLINE_SYNC_FAULT_MARKER") {
            let _ = std::fs::write(marker, point);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        std::process::abort();
    }
    #[cfg(not(debug_assertions))]
    let _ = point;
}
