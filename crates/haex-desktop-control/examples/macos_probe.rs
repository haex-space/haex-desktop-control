//! Asks a Mac what is possible there, before this library supports macOS.
//!
//! `cargo run --release --example macos_probe`, about a minute. It operates only its own window and only while that is in front:
//! please touch nothing meanwhile, because input goes to whatever window is there. The picture holds nothing but that window and is
//! not stored. Of other programs it reads two things: where the mouse is moved to, and how many entries the menu bar of the Finder
//! has. It prints lines that say what worked; those are what to send back. With `--alone` it leaves out what
//! needs a person.
//!
//! What it needs is allowed to the whole terminal, not to the probe alone: switch it off again in the system settings afterwards.

#[cfg(target_os = "macos")]
#[path = "macos_probe/probe.rs"]
mod probe;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    return probe::main();
    #[cfg(not(target_os = "macos"))]
    Err("only on macOS".into())
}
