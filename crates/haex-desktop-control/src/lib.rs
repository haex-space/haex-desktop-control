#![doc = include_str!("../README.md")]

mod backend;
mod caller;
mod control;
mod error;
mod lock;
mod picture;
mod series;
mod session;
#[cfg(feature = "stand-in")]
pub mod stand_in;
mod types;

use std::sync::Arc;

pub use async_trait::async_trait;
pub use backend::{Backend, Press, Reports, Screen};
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
    Err(Error::Unsupported {
        reason: format!("{} is not supported yet", std::env::consts::OS),
    })
}
