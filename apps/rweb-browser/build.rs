//! Gives the browser's main thread the same stack on every system. A page is drawn by calls in calls, one for
//! each level it has, and a server chooses how many there are, up to the limit of the format. On Windows a
//! program says itself how large the stack of its main thread is, and has an eighth of this if it does not.

/// What the main thread has on macOS and Linux. A test draws the deepest page there can be on half of it.
const STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is = |name: &str, value: &str| std::env::var(name).is_ok_and(|v| v == value);
    if is("CARGO_CFG_TARGET_OS", "windows") {
        let arg = if is("CARGO_CFG_TARGET_ENV", "msvc") {
            format!("/STACK:{STACK_BYTES}")
        } else {
            format!("-Wl,--stack,{STACK_BYTES}")
        };
        println!("cargo:rustc-link-arg-bins={arg}");
    }
}
