//! The direct way for input, which the portal opens: one connection, in which everything keeps its order.
//!
//! The portal's single calls are not used. COSMIC works on them at the same time, so that keys overtake each other; it only
//! taps every key, so that no shortcut can be held; and every character leaves open files waiting in the portal.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use futures_util::StreamExt;
use reis::PendingRequestResult;
use reis::ei;
use reis::event::{Device, DeviceCapability, EiEvent, EiEventConverter, Region};
use reis::tokio::{EiEventStream, ei_handshake};
use rustix::time::{ClockId, clock_gettime};
use tokio::sync::oneshot;

use super::keys::{KeyTable, With};
use super::strokes::Strokes;
use super::{Devices, Place};
use crate::backend::Press;
use crate::error::Error;
use crate::types::{Button, Key};

/// How long the system may take until its devices are ready.
const READY: Duration = Duration::from_secs(2);
/// How long it may take to answer for an input. Then nobody knows what became of it, and the access ends.
const TAKEN: Duration = Duration::from_secs(5);
/// One notch of the wheel.
const NOTCH: i32 = 120;
/// How long the user may hold a modifier before a text that goes by keys is given up.
const MODIFIED: Duration = Duration::from_secs(1);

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
    /// Tells the parts in which this text can be written. Nothing is sent.
    Split {
        text: String,
        tell: oneshot::Sender<Vec<String>>,
    },
}

impl Input {
    pub(super) fn releases(&self) -> bool {
        matches!(self, Self::Button(_, Press::Up) | Self::Key(_, Press::Up))
    }
}

struct Known {
    device: Device,
    ready: bool,
    /// Only a keyboard has them.
    keys: Option<KeyTable>,
    /// The layout in use, of those in the table.
    layout: u32,
    /// The modifiers that are locked, such as caps lock.
    locked: u32,
    /// Modifiers that are down or count for the next key, on any keyboard of the user.
    modified: bool,
    /// What writes a text with this keyboard, for the layout and the locked modifiers it was made for.
    strokes: Option<((u32, u32), Strokes)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    Key(Key),
    Button(Button),
}

/// Something that is down. Its release names the same code on the same device, also when the layout or the devices have
/// changed meanwhile.
struct Down {
    what: What,
    /// Gone when the system has let go of it.
    device: Option<Device>,
    code: u32,
}

pub(super) struct Direct {
    events: EiEventStream,
    converter: EiEventConverter,
    devices: Vec<Known>,
    /// How often a device was started.
    started: u32,
    down: Vec<Down>,
    /// The system takes a text as it is. GNOME does not: there it goes by the keys that write it.
    takes_text: bool,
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
            down: Vec::new(),
            takes_text: false,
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
            keyboard: self
                .find::<ei::Keyboard>()
                .is_ok_and(|(known, _)| known.keys.is_some())
                && (self.offers::<ei::Text>() || !self.takes_text),
        }
    }

    fn offers<T: ei::Interface>(&self) -> bool {
        self.find::<T>().is_ok()
    }

    /// The devices that can do it, the newest first: when the screens change, the system replaces its devices.
    fn ready<T: ei::Interface>(&self) -> impl Iterator<Item = (&Known, T)> {
        let ready = self.devices.iter().rev().filter(|known| known.ready);
        ready.filter_map(|known| Some((known, known.device.interface::<T>()?)))
    }

    fn find<T: ei::Interface>(&self) -> Result<(&Known, T), Error> {
        self.ready::<T>().next().ok_or_else(|| Error::Unsupported {
            reason: "this desktop does not offer this way of input".into(),
        })
    }

    /// Waits for what the system says next. An error means that the connection has ended.
    pub(super) async fn next(&mut self) -> Result<(), Error> {
        let ended = || Error::system("the system ended the access");
        match self.events.next().await.ok_or_else(ended)? {
            Ok(PendingRequestResult::Request(event)) => {
                if let ei::Event::Seat(_, ei::seat::Event::Capability { interface, .. }) = &event {
                    self.takes_text |= interface == "ei_text";
                }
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
                    self.lost(&removed.device);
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
                EiEvent::DevicePaused(paused) => {
                    self.lost(&paused.device);
                    self.set_ready(&paused.device, false);
                }
                EiEvent::KeyboardModifiers(now) => {
                    if let Some(known) = self.known(&now.device) {
                        known.layout = now.group;
                        known.locked = now.locked;
                        known.modified = now.depressed != 0 || now.latched != 0;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn add(&mut self, device: Device) {
        let keys = read_keys(&device).unwrap_or_else(|error| {
            tracing::warn!(%error, "the keyboard cannot be read");
            None
        });
        self.devices.push(Known {
            device,
            ready: false,
            keys,
            layout: 0,
            locked: 0,
            modified: false,
            strokes: None,
        });
    }

    fn known(&mut self, device: &Device) -> Option<&mut Known> {
        self.devices
            .iter_mut()
            .find(|known| known.device == *device)
    }

    fn set_ready(&mut self, device: &Device, ready: bool) {
        if let Some(known) = self.known(device) {
            known.ready = ready;
        }
    }

    /// The system lets go of everything that is down on this device.
    fn lost(&mut self, device: &Device) {
        for down in &mut self.down {
            down.device.take_if(|on| on == device);
        }
    }

    fn flush(&self) -> Result<(), Error> {
        self.converter.connection().flush().map_err(Error::system)
    }

    /// Returns when the system has taken the input. The outer error means that the connection has ended.
    pub(super) async fn input(&mut self, input: Input) -> Result<Result<(), Error>, Error> {
        let device = match self.write(input) {
            Ok(Some(device)) => device,
            Ok(None) => return Ok(Ok(())),
            Err(error) => return Ok(Err(error)),
        };
        let connection = self.converter.connection();
        device.device().frame(connection.serial(), microseconds());

        let taken = connection.connection().sync(1);
        let (tell, mut told) = oneshot::channel();
        self.converter.add_callback_handler(taken, move |_| {
            let _ = tell.send(());
        });
        self.flush()?;
        let answered = async {
            while let Err(oneshot::error::TryRecvError::Empty) = told.try_recv() {
                self.next().await?;
            }
            Ok(Ok(()))
        };
        tokio::time::timeout(TAKEN, answered)
            .await
            .unwrap_or_else(|_| Err(Error::system("the system does not answer for the input")))
    }

    pub(super) fn takes_text(&self) -> bool {
        self.takes_text
    }

    /// Before a text that goes by keys, waits until no modifier is down: with a control that the user holds, it would become
    /// shortcuts. The system also tells late that those of the text before were released. An error means that the
    /// connection has ended.
    pub(super) async fn ready_for(&mut self, input: &Input) -> Result<(), Error> {
        if self.takes_text || !matches!(input, Input::Text(_)) {
            return Ok(());
        }
        let free = async {
            while self.modified() {
                self.next().await?;
            }
            Ok(())
        };
        tokio::time::timeout(MODIFIED, free).await.unwrap_or(Ok(()))
    }

    fn modified(&self) -> bool {
        self.find::<ei::Keyboard>()
            .is_ok_and(|(known, _)| known.modified)
    }

    /// What writes a text now, and the device that has the keys.
    fn strokes(&mut self) -> Result<(Device, &Strokes), Error> {
        let device = self.find::<ei::Keyboard>()?.0.device.clone();
        let known = self.known(&device).ok_or_else(let_go_already)?;
        let state = (known.layout, known.locked);
        if known.strokes.as_ref().is_none_or(|(of, _)| *of != state) {
            let keys = known.keys.as_ref().ok_or_else(|| Error::Unsupported {
                reason: "this desktop does not tell its keyboard".into(),
            })?;
            known.strokes = Some((state, Strokes::new(keys.text(), state.0, state.1)?));
        }
        let (_, strokes) = known.strokes.as_ref().ok_or_else(let_go_already)?;
        Ok((device, strokes))
    }

    /// The device that got it. None when there was nothing to do.
    fn write(&mut self, input: Input) -> Result<Option<Device>, Error> {
        if let Input::Split { text, tell } = input {
            let parts = if self.takes_text {
                vec![text]
            } else {
                self.strokes()?.1.split(&text)?
            };
            let _ = tell.send(parts);
            return Ok(None);
        }
        // What was held belongs to what comes now: without its control, a shortcut would write a letter.
        if !input.releases() && self.down.iter().any(|down| down.device.is_none()) {
            self.down.retain(|down| down.device.is_some());
            return Err(let_go_already());
        }
        match input {
            Input::Move { to, x, y } => {
                let (known, pointer, region) = self.place(&to)?;
                let at = |part: f64, start: u32, size: u32| {
                    (f64::from(start) + part.clamp(0.0, 1.0) * f64::from(size)) as f32
                };
                pointer.motion_absolute(
                    at(x, region.x, region.width),
                    at(y, region.y, region.height),
                );
                Ok(Some(known.device.clone()))
            }
            Input::Button(button, press) => {
                // BTN_LEFT, BTN_RIGHT and BTN_MIDDLE of the kernel.
                let code = match button {
                    Button::Left => 0x110,
                    Button::Right => 0x111,
                    Button::Middle => 0x112,
                };
                match press {
                    Press::Down => {
                        let (known, buttons) = self.find::<ei::Button>()?;
                        let device = known.device.clone();
                        buttons.button(code, ei::button::ButtonState::Press);
                        self.hold(What::Button(button), &device, code);
                        Ok(Some(device))
                    }
                    Press::Up => {
                        let Some((device, code)) = self.let_go(What::Button(button))? else {
                            return Ok(None);
                        };
                        interface::<ei::Button>(&device)?
                            .button(code, ei::button::ButtonState::Released);
                        Ok(Some(device))
                    }
                }
            }
            Input::Scroll { right, down } => {
                let (known, wheel) = self.find::<ei::Scroll>()?;
                wheel.scroll_discrete(right.saturating_mul(NOTCH), down.saturating_mul(NOTCH));
                Ok(Some(known.device.clone()))
            }
            Input::Key(key, Press::Down) => {
                let (known, keyboard) = self.find::<ei::Keyboard>()?;
                let keys = known.keys.as_ref().ok_or_else(|| Error::Unsupported {
                    reason: "this desktop does not tell its keyboard".into(),
                })?;
                let down = |key| self.down.iter().any(|down| down.what == What::Key(key));
                let with = if [Key::Control, Key::Alt, Key::Super].into_iter().any(down) {
                    With::Shortcut
                } else if down(Key::Shift) {
                    With::Shift
                } else {
                    With::Nothing
                };
                let code = keys.find(key, known.layout, with)?;
                let device = known.device.clone();
                keyboard.key(code, ei::keyboard::KeyState::Press);
                self.hold(What::Key(key), &device, code);
                Ok(Some(device))
            }
            Input::Key(key, Press::Up) => {
                let Some((device, code)) = self.let_go(What::Key(key))? else {
                    return Ok(None);
                };
                interface::<ei::Keyboard>(&device)?.key(code, ei::keyboard::KeyState::Released);
                Ok(Some(device))
            }
            Input::Split { .. } => Ok(None),
            Input::Text(text) if !self.takes_text => {
                if self.modified() {
                    return Err(Error::InvalidStep {
                        what: "a modifier key is held down on the keyboard, so the text would become shortcuts"
                            .into(),
                    });
                }
                let (device, strokes) = self.strokes()?;
                let strokes = strokes.write(&text)?;
                let keyboard = interface::<ei::Keyboard>(&device)?;
                let serial = self.converter.connection().serial();
                for (code, down) in strokes {
                    let state = if down {
                        ei::keyboard::KeyState::Press
                    } else {
                        ei::keyboard::KeyState::Released
                    };
                    keyboard.key(code, state);
                    // The protocol allows a key only once in each frame.
                    device.device().frame(serial, microseconds());
                }
                Ok(Some(device))
            }
            Input::Text(text) => {
                let (known, writer) = self.find::<ei::Text>()?;
                writer.utf8(&text);
                Ok(Some(known.device.clone()))
            }
        }
    }

    /// The part of a device that stands for the screen, by its name if the system gives one. There can be one device for
    /// all screens or one for each.
    fn place(&self, to: &Place) -> Result<(&Known, ei::PointerAbsolute, &Region), Error> {
        self.find::<ei::PointerAbsolute>()?;
        let all: Vec<_> = self
            .ready::<ei::PointerAbsolute>()
            .flat_map(|(known, pointer)| {
                let regions = known.device.regions().iter();
                regions.map(move |region| (known, pointer.clone(), region))
            })
            .collect();
        let named = |region: &Region| to.name.is_some() && region.mapping_id == to.name;
        let placed =
            |region: &Region| to.position == Some((region.x.cast_signed(), region.y.cast_signed()));
        let first = |fits: &dyn Fn(&Region) -> bool| all.iter().find(|(_, _, one)| fits(one));
        let only = all.first().filter(|_| all.len() == 1 && to.only);
        let found = first(&named).or_else(|| first(&placed)).or(only);
        found.cloned().ok_or_else(|| {
            Error::system("the system does not say where the screen is for the pointer")
        })
    }

    fn hold(&mut self, what: What, device: &Device, code: u32) {
        let device = Some(device.clone());
        self.down.push(Down { what, device, code });
    }

    /// The device and the code with which it was pressed, or none if it is not down.
    ///
    /// The system lets go of everything itself when it takes a device away or pauses it. That is an error, once: what
    /// comes next in the series counted on it.
    fn let_go(&mut self, what: What) -> Result<Option<(Device, u32)>, Error> {
        let Some(index) = self.down.iter().position(|down| down.what == what) else {
            return Ok(None);
        };
        let down = self.down.swap_remove(index);
        let device = down.device.ok_or_else(let_go_already)?;
        Ok(Some((device, down.code)))
    }
}

fn interface<T: ei::Interface>(device: &Device) -> Result<T, Error> {
    device.interface::<T>().ok_or_else(|| Error::Unsupported {
        reason: "this desktop does not offer this way of input".into(),
    })
}

fn let_go_already() -> Error {
    Error::system("the system let go of what was held down")
}

fn read_keys(device: &Device) -> Result<Option<KeyTable>, Error> {
    let Some(keymap) = device.keymap() else {
        return Ok(None);
    };
    let table = File::from(keymap.fd.try_clone().map_err(Error::system)?);
    let mut text = vec![0; keymap.size as usize];
    table.read_exact_at(&mut text, 0).map_err(Error::system)?;
    KeyTable::parse(&text).map(Some)
}

/// By the clock that the protocol asks for.
fn microseconds() -> u64 {
    let now = clock_gettime(ClockId::Monotonic);
    now.tv_sec.cast_unsigned() * 1_000_000 + now.tv_nsec.cast_unsigned() / 1000
}

#[cfg(test)]
#[path = "direct_tests.rs"]
pub(super) mod tests;
