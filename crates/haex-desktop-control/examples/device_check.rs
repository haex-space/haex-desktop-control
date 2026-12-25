//! Checks this device with a fullscreen window of its own, and operates nothing else. No picture is stored.
//!
//! `cargo run --release --example device_check`, about a minute after the system's dialog. The window tells by its colour what
//! it wants: grey, hands off; green, move the mouse once; blue, move the mouse against the agent. Escape ends it.
//!
//! With `--stress-in-a-virtual-machine` it also types much and stops often. `vm/cosmic.nix` describes such a machine.

#[cfg(target_os = "linux")]
#[path = "device_check/linux.rs"]
mod check;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    return check::main();
    #[cfg(not(target_os = "linux"))]
    Err("only on Linux yet".into())
}
