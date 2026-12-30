//! Operates the elements of real programs on a Mac: dialogs of the system, TextEdit and a page in a browser.
//!
//! `cargo run --release --example macos_elements -- --in-a-virtual-machine`. It opens and closes programs and is meant for a Mac
//! that nobody uses, so it refuses to run on a real one.

#[cfg(target_os = "macos")]
mod ask;
#[cfg(target_os = "macos")]
#[path = "macos_elements/check.rs"]
mod check;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    return check::main();
    #[cfg(not(target_os = "macos"))]
    Err("only on macOS".into())
}
