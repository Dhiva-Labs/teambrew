// A static musl build made with the system gcc instead of musl-gcc needs
// shims for glibc's C23 symbol names (shim/isoc23.c). Only then.
fn main() {
    println!("cargo:rerun-if-changed=shim/isoc23.c");
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("musl") {
        return;
    }
    let var = format!("CC_{}", target.replace('-', "_"));
    let cc = std::env::var(&var).unwrap_or_default();
    if cc.is_empty() || cc.contains("musl") {
        return;
    }
    // An object, not an archive: the linker keeps it whatever the order.
    let objs =
        cc::Build::new().file("shim/isoc23.c").flag("-std=gnu17").flag("-U_FORTIFY_SOURCE").compile_intermediates();
    for o in objs {
        println!("cargo:rustc-link-arg-bins={}", o.display());
    }
    // It comes after libc on the link line: ask for what it calls up front.
    for f in ["strtol", "strtoul", "strtoll", "strtoull", "vsscanf"] {
        println!("cargo:rustc-link-arg-bins=-Wl,-u,{f}");
    }
}
