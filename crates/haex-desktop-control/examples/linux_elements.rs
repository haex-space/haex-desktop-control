//! Operates the elements of a real program on Linux: a form that `zenity` shows, which has to be installed.
//!
//! `cargo run --release --example linux_elements`, a few seconds after the system's dialog. It opens and closes only this form.

#[cfg(target_os = "linux")]
mod ask;
#[cfg(target_os = "linux")]
#[path = "linux_elements/check.rs"]
mod check;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    return check::main();
    #[cfg(not(target_os = "linux"))]
    Err("only on Linux".into())
}
