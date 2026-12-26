//! Asks a Mac what is possible there, before this library supports macOS.
//!
//! `cargo run --release --example macos_probe`, about a minute. It operates only its own window and only while that is in front.
//! No picture is stored. It prints lines that say what worked; those are what to send back. With `--alone` it leaves out what
//! needs a person.

#[cfg(target_os = "macos")]
#[path = "macos_probe/probe.rs"]
mod probe;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    return probe::main();
    #[cfg(not(target_os = "macos"))]
    Err("only on macOS".into())
}
