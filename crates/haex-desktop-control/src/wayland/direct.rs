//! The direct way for input, which the portal opens: one connection, in which everything keeps its order.
//!
//! The portal's single calls are not used. COSMIC works on them at the same time, so that keys overtake each other; it only
//! taps every key, so that no shortcut can be held; and every character leaves open files waiting in the portal.

use std::collections::HashMap;
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use reis::PendingRequestResult;
use reis::ei;
use reis::event::{Device, DeviceCapability, EiEvent, EiEventConverter};
use reis::tokio::{EiEventStream, ei_handshake};
use tokio::sync::oneshot;

use super::keys::KeyTable;
use super::{Devices, Place};
use crate::backend::Press;
use crate::error::Error;
use crate::types::{Button, Key};

/// How long the system may take until its devices are ready.
const READY: Duration = Duration::from_secs(2);
/// One notch of the wheel.
const NOTCH: i32 = 120;

pub(super) enum Input {
    /// To a part of a screen, from 0 to 1 in both directions.
    Move {
        to: Place,
        x: f64,
        y: f64,
    },
    Button(Button, Press),
    Scroll {
        right: i32,
        down: i32,
    },
    Key(Key, Press),
    Text(String),
}

struct Known {
    device: Device,
    ready: bool,
}

pub(super) struct Direct {
    events: EiEventStream,
    converter: EiEventConverter,
    devices: Vec<Known>,
    /// How often a device was started.
    started: u32,
    keys: Option<KeyTable>,
    /// The keyboard layout in use, of those in the table.
    layout: u32,
    /// What is down. The release must name the same key, also when the layout has changed meanwhile.
    down: HashMap<Key, u32>,
}

impl Direct {
    pub(super) async fn open(socket: OwnedFd, wanted: Devices) -> Result<Self, Error> {
        let context = ei::Context::new(UnixStream::from(socket)).map_err(Error::system)?;
        let mut events = EiEventStream::new(context.clone()).map_err(Error::system)?;
        let sender = ei::handshake::ContextType::Sender;
        let greeting = ei_handshake(&mut events, "haex-desktop-control", sender);
        let greeting = tokio::time::timeout(READY, greeting)
            .await
            .map_err(|_| Error::system("no answer from the system's input service"))?
            .map_err(Error::system)?;
        let mut direct = Self {
            converter: EiEventConverter::new(&context, greeting),
            events,
            devices: Vec::new(),
            started: 0,
            keys: None,
            layout: 0,
            down: HashMap::new(),
        };
        let ready = async {
            loop {
                let now = direct.devices();
                if (now.pointer || !wanted.pointer) && (now.keyboard || !wanted.keyboard) {
                    return Ok(());
                }
                direct.next().await?;
            }
        };
        match tokio::time::timeout(READY, ready).await {
            Ok(result) => result?,
            Err(_) => tracing::warn!("the system does not offer every way of input"),
        }
        Ok(direct)
    }

    /// What can be operated now.
    pub(super) fn devices(&self) -> Devices {
        Devices {
            pointer: self.offers::<ei::PointerAbsolute>()
                && self.offers::<ei::Button>()
                && self.offers::<ei::Scroll>(),
            keyboard: self.keys.is_some()
                && self.offers::<ei::Keyboard>()
                && self.offers::<ei::Text>(),
        }
    }

    fn offers<T: ei::Interface>(&self) -> bool {
        self.find::<T>().is_ok()
    }

    /// The newest device that can do it: when the screens change, the system replaces its devices.
    fn find<T: ei::Interface>(&self) -> Result<(&Device, T), Error> {
        let ready = self.devices.iter().rev().filter(|known| known.ready);
        ready
            .filter_map(|known| Some((&known.device, known.device.interface::<T>()?)))
            .next()
            .ok_or_else(|| Error::Unsupported {
                reason: "this desktop does not offer this way of input".into(),
            })
    }

    /// Waits for what the system says next. An error means that the connection has ended.
    pub(super) async fn next(&mut self) -> Result<(), Error> {
        let ended = || Error::system("the system ended the access");
        match self.events.next().await.ok_or_else(ended)? {
            Ok(PendingRequestResult::Request(event)) => {
                self.converter.handle_event(event).map_err(Error::system)?;
            }
            Ok(PendingRequestResult::ParseError(error)) => return Err(Error::system(error)),
            Ok(PendingRequestResult::InvalidObject(_)) => {}
            Err(error) => return Err(Error::system(error)),
        }
        while let Some(event) = self.converter.next_event() {
            match event {
                EiEvent::Disconnected(_) => return Err(ended()),
                EiEvent::SeatAdded(added) => {
                    added.seat.bind_capabilities(
                        DeviceCapability::PointerAbsolute
                            | DeviceCapability::Button
                            | DeviceCapability::Scroll
                            | DeviceCapability::Keyboard
                            | DeviceCapability::Text,
                    );
                    self.flush()?;
                }
                EiEvent::DeviceAdded(added) => self.add(added.device),
                EiEvent::DeviceRemoved(removed) => {
                    self.devices.retain(|known| known.device != removed.device);
                }
                EiEvent::DeviceResumed(resumed) => {
                    let serial = self.converter.connection().serial();
                    resumed
                        .device
                        .device()
                        .start_emulating(serial, self.started);
                    self.started = self.started.wrapping_add(1);
                    self.set_ready(&resumed.device, true);
                    self.flush()?;
                }
                EiEvent::DevicePaused(paused) => self.set_ready(&paused.device, false),
                EiEvent::KeyboardModifiers(now) => self.layout = now.group,
                _ => {}
            }
        }
        Ok(())
    }

    fn add(&mut self, device: Device) {
        if let Some(keymap) = device.keymap() {
            let table = File::from(match keymap.fd.try_clone() {
                Ok(file) => file,
                Err(error) => return tracing::warn!(%error, "the keyboard cannot be read"),
            });
            let mut text = vec![0; keymap.size as usize];
            let read = table.read_exact_at(&mut text, 0).map_err(Error::system);
            match read.and_then(|()| KeyTable::parse(&text)) {
                Ok(keys) => self.keys = Some(keys),
                Err(error) => tracing::warn!(%error, "the keyboard cannot be read"),
            }
        }
        self.devices.push(Known {
            device,
            ready: false,
        });
    }

    fn set_ready(&mut self, device: &Device, ready: bool) {
        for known in &mut self.devices {
            if known.device == *device {
                known.ready = ready;
            }
        }
    }

    fn flush(&self) -> Result<(), Error> {
        self.converter.connection().flush().map_err(Error::system)
    }

    /// Returns when the system has taken the input. The outer error means that the connection has ended.
    pub(super) async fn input(&mut self, input: Input) -> Result<Result<(), Error>, Error> {
        let device = match self.write(input) {
            Ok(device) => device,
            Err(error) => return Ok(Err(error)),
        };
        let connection = self.converter.connection();
        let time = SystemTime::now().duration_since(UNIX_EPOCH);
        let time = time.unwrap_or_default().as_micros() as u64;
        device.device().frame(connection.serial(), time);

        let taken = connection.connection().sync(1);
        let (tell, mut told) = oneshot::channel();
        self.converter.add_callback_handler(taken, move |_| {
            let _ = tell.send(());
        });
        self.flush()?;
        loop {
            match told.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => self.next().await?,
                _ => return Ok(Ok(())),
            }
        }
    }

    fn write(&mut self, input: Input) -> Result<Device, Error> {
        match input {
            Input::Move { to, x, y } => {
                let (device, pointer) = self.find::<ei::PointerAbsolute>()?;
                let regions = device.regions();
                let named = regions
                    .iter()
                    .find(|region| to.name.is_some() && region.mapping_id == to.name);
                let placed = regions.iter().find(|region| {
                    to.position == Some((region.x.cast_signed(), region.y.cast_signed()))
                });
                let only = regions.first().filter(|_| regions.len() == 1 && to.only);
                let region = named.or(placed).or(only).ok_or_else(|| {
                    Error::system("the system does not say where the screen is for the pointer")
                })?;
                let at = |part: f64, start: u32, size: u32| {
                    (f64::from(start) + part.clamp(0.0, 1.0) * f64::from(size)) as f32
                };
                pointer.motion_absolute(
                    at(x, region.x, region.width),
                    at(y, region.y, region.height),
                );
                Ok(device.clone())
            }
            Input::Button(button, press) => {
                let (device, buttons) = self.find::<ei::Button>()?;
                // BTN_LEFT, BTN_RIGHT and BTN_MIDDLE of the kernel.
                let code = match button {
                    Button::Left => 0x110,
                    Button::Right => 0x111,
                    Button::Middle => 0x112,
                };
                let state = match press {
                    Press::Down => ei::button::ButtonState::Press,
                    Press::Up => ei::button::ButtonState::Released,
                };
                buttons.button(code, state);
                Ok(device.clone())
            }
            Input::Scroll { right, down } => {
                let (device, wheel) = self.find::<ei::Scroll>()?;
                wheel.scroll_discrete(right.saturating_mul(NOTCH), down.saturating_mul(NOTCH));
                Ok(device.clone())
            }
            Input::Key(key, press) => {
                let known = self.down.get(&key).copied();
                let code = match (known, &self.keys) {
                    (Some(code), _) => code,
                    (None, Some(keys)) => keys.find(key, self.layout)?,
                    (None, None) => {
                        return Err(Error::Unsupported {
                            reason: "this desktop does not tell its keyboard".into(),
                        });
                    }
                };
                let (device, keyboard) = self.find::<ei::Keyboard>()?;
                let device = device.clone();
                let state = match press {
                    Press::Down => ei::keyboard::KeyState::Press,
                    Press::Up => ei::keyboard::KeyState::Released,
                };
                keyboard.key(code, state);
                match press {
                    Press::Down => drop(self.down.insert(key, code)),
                    Press::Up => drop(self.down.remove(&key)),
                }
                Ok(device)
            }
            Input::Text(text) => {
                let (device, writer) = self.find::<ei::Text>()?;
                writer.utf8(&text);
                Ok(device.clone())
            }
        }
    }
}

#[cfg(test)]
#[path = "direct_tests.rs"]
mod tests;
