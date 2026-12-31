//! Checks this device with a fullscreen window of its own, and operates nothing else. No picture is stored.
//!
//! `cargo run --release --example device_check`, about a minute, on Linux after the system's dialog. The window tells in
//! words and by its colour what it wants: brown, allow the access; grey, hands off; green, move the mouse once; blue, move the
//! mouse against the agent. Escape ends it.
//!
//! With `--stress-in-a-virtual-machine` it also types much and stops often. `vm/cosmic.nix`,
//! `vm/gnome.nix`, `vm/kde.nix` and `vm/windows/machine.sh` make such machines.

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
#[path = "device_check/check.rs"]
mod check;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod virtual_machine;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    return check::main();
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    Err("only on Linux, Windows and macOS".into())
}
