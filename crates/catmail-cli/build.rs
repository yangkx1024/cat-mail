//! The `catmail` executable's main-thread stack on Windows: 8 MiB, as on macOS and Linux,
//! instead of Windows' 1 MiB. clap builds the whole command tree on it, and in a debug
//! build that alone takes about 1 MiB. Nothing on other systems.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    const STACK: u32 = 8 * 1024 * 1024;
    let arg = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => format!("/STACK:{STACK}"),
        _ => format!("-Wl,--stack,{STACK}"),
    };
    // The binary only: tests run on threads of their own.
    println!("cargo:rustc-link-arg-bins={arg}");
}
