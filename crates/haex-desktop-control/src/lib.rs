#![doc = include_str!("../README.md")]

mod allowed;
mod backend;
mod caller;
mod control;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod elements;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod ends;
mod error;
mod lock;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod named;
#[cfg(target_os = "linux")]
mod own_movement;
mod picture;
#[cfg(target_os = "linux")]
mod programs;
mod series;
mod session;
#[cfg(feature = "stand-in")]
pub mod stand_in;
#[cfg(any(windows, target_os = "macos"))]
mod told;
mod types;
#[cfg(any(windows, target_os = "macos", test, feature = "stand-in"))]
mod view_only;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod windows;

use std::sync::Arc;

pub use async_trait::async_trait;
pub use backend::{Backend, MayAct, Press, Reports, Screen};
pub use control::SessionState;
pub use error::Error;
#[cfg(feature = "stand-in")]
pub use lock::device_state_in;
pub use lock::{DeviceHold, DeviceState, device_state};
pub use picture::Frame;
pub use session::{NotStarted, Session, SessionOptions, Stopper};
pub use types::*;

/// The way to the screen of this device, or [`Error::Unsupported`] with the reason why there is none.
pub fn system() -> Result<Arc<dyn Backend>, Error> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty()) {
            return Ok(Arc::new(wayland::Wayland));
        }
        Err(Error::Unsupported {
            reason: "only desktops with Wayland are supported yet".into(),
        })
    }
    #[cfg(windows)]
    {
        Ok(Arc::new(windows::Windows))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Arc::new(macos::Macos))
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    Err(Error::Unsupported {
        reason: format!("{} is not supported yet", std::env::consts::OS),
    })
}
