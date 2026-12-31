//! Linux with Wayland: the desktop's portal asks the user, takes the input and shares the screen through PipeWire.

mod direct;
mod elements;
mod keys;
mod method;
mod pointer;
mod portal;
mod stream;
mod strokes;
mod turned;
mod viewing;
mod watch;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::backend::{Backend, MayAct, Press, Reports, Screen};
use crate::elements::Elements;
use crate::error::Error;
use crate::picture::Frame;
use crate::programs;
use crate::types::{
    Abilities, AccessOptions, Button, Element, ElementId, Key, Position, ScreenId, ScreenInfo,
    WindowId,
};
use direct::Input;
use elements::Assistive;
use portal::Portal;
use stream::{Feed, Streams};
use watch::Watch;

/// How long the programs may take to hear that nobody listens to them any more.
const RESTING: Duration = Duration::from_millis(1500);
/// How long the first picture of a screen may take.
const FIRST_PICTURE: Duration = Duration::from_secs(5);

pub(crate) struct Wayland;

#[async_trait]
impl Backend for Wayland {
    async fn abilities(&self) -> Abilities {
        match portal::abilities().await {
            Ok(devices) => abilities(devices, elements::is_there().await),
            Err(_) => Abilities::default(),
        }
    }

    async fn access(&self, options: AccessOptions) -> Result<Box<dyn Screen>, Error> {
        let watch = Arc::new(Watch::default());
        let screen_only = options.screen_only;
        let (portal, shared) = Portal::open(options, watch.clone()).await?;
        let nodes = shared
            .screens
            .iter()
            .map(|screen| (screen.node, screen.pointer_for));
        let nodes = nodes.collect();
        let streams = Streams::open(shared.remote, nodes, watch.clone())?;
        // The first picture tells how large the screen is in pixels.
        for feed in streams.feeds() {
            feed.size(FIRST_PICTURE).await?;
        }
        // The rest works without them too.
        let elements = tokio::task::spawn_blocking(Elements::start).await;
        let elements = elements.map_err(Error::system).flatten();
        if let Err(error) = &elements {
            tracing::warn!(%error, "the elements of windows cannot be listed");
        }
        Ok(Box::new(Access {
            portal,
            elements: elements.ok(),
            streams,
            screens: shared.screens,
            devices: shared.devices,
            restore_token: shared.restore_token,
            screen_only,
            watch,
            barriers: programs::desktops().iter().any(|name| name == "GNOME"),
            pressed: 0,
        }))
    }
}

/// What the user allowed to operate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Devices {
    pointer: bool,
    keyboard: bool,
}

/// A screen as the portal names it.
struct Shared {
    node: u32,
    /// The size of the screen for which the system tells the pointer's shape, if not for its pixels. It is smaller than
    /// those when the screen is scaled.
    pointer_for: Option<(u32, u32)>,
    name: String,
    place: Place,
}

/// By what the system's input service knows a screen.
#[derive(Debug, Clone)]
struct Place {
    name: Option<String>,
    position: Option<(i32, i32)>,
    /// It is the only one the user shared.
    only: bool,
}

/// Elements need neither pointer nor keyboard. But who refused these wants nothing to be pressed or written, by whatever way.
fn leave_allowed(element: &mut Element, devices: Devices) {
    element.actions.retain(|action| match action.as_str() {
        "press" => devices.pointer,
        "set text" => devices.keyboard,
        _ => false,
    });
}

/// Only pointer and keyboard depend on what the user allowed: no access comes without a screen and the pointer's place.
fn abilities(devices: Devices, elements: bool) -> Abilities {
    Abilities {
        picture: true,
        elements,
        element_positions: false,
        pointer: devices.pointer,
        keyboard: devices.keyboard,
        open_program: true,
        notices_user: true,
    }
}

struct Access {
    portal: Portal,
    /// Missing where the system has no bus for assistive tools.
    elements: Option<Elements<Assistive>>,
    streams: Streams,
    screens: Vec<Shared>,
    devices: Devices,
    restore_token: Option<String>,
    /// Only seeing was asked for.
    screen_only: bool,
    watch: Arc<Watch>,
    /// The desktop stops a pointer that goes past the end of its panel to the next screen, wherever that way leads.
    barriers: bool,
    /// How many mouse buttons are down.
    pressed: u32,
}

impl Drop for Access {
    fn drop(&mut self) {
        if let Some(elements) = &self.elements {
            elements.rest(RESTING);
        }
    }
}

impl Access {
    fn assistive(&self) -> Result<&Elements<Assistive>, Error> {
        self.elements.as_ref().ok_or_else(|| Error::Unsupported {
            reason: "the system has no bus for assistive tools (at-spi2-core)".into(),
        })
    }

    /// The same, to do something with one of them.
    fn operating(&self, allowed: bool) -> Result<&Elements<Assistive>, Error> {
        if !allowed {
            return Err(Error::Unsupported {
                reason: "the user allowed no input, so elements can be listed only".into(),
            });
        }
        self.assistive()
    }

    fn feed(&self, screen: ScreenId) -> Result<&Arc<Feed>, Error> {
        let feed = self.streams.feeds().get(screen.0 as usize);
        feed.ok_or_else(|| Error::InvalidStep {
            what: format!("there is no screen {}", screen.0),
        })
    }

    fn size(&self, screen: ScreenId) -> Result<(f64, f64), Error> {
        let (width, height) = self.feed(screen)?.size_now().unwrap_or((1, 1));
        Ok((f64::from(width), f64::from(height)))
    }

    /// From the middle of one screen to the middle of the other no barrier is in the way. Elsewhere the pointer goes at
    /// once: COSMIC paints it into the picture at every stop, but does not tell of each. So it does with a button down: a
    /// drag stays on one screen, and a late report of the other must not take it there.
    fn way(&self, to: Position) -> Result<Vec<Position>, Error> {
        let left = self.watch.screen();
        let left = left.filter(|left| self.barriers && self.pressed == 0 && *left != to.screen);
        let mut way = Vec::new();
        for screen in left.into_iter().chain(left.map(|_| to.screen)) {
            let (width, height) = self.size(screen)?;
            way.push(Position {
                screen,
                x: width / 2.0,
                y: height / 2.0,
            });
        }
        way.push(to);
        Ok(way)
    }
}

#[async_trait]
impl Screen for Access {
    fn abilities(&self) -> Abilities {
        let mut abilities = abilities(self.devices, self.elements.is_some());
        abilities.open_program &= !self.screen_only;
        abilities
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        let feeds = self.streams.feeds().iter();
        let sizes = feeds.map(|feed| feed.size_now().unwrap_or_default());
        self.screens
            .iter()
            .zip(sizes)
            .enumerate()
            .map(|(index, (screen, (width, height)))| ScreenInfo {
                id: ScreenId(index as u32),
                name: screen.name.clone(),
                width,
                height,
            })
            .collect()
    }

    fn restore_token(&self) -> Option<String> {
        self.restore_token.clone()
    }

    fn report_to(&mut self, reports: Reports) {
        self.watch.ends.report_to(reports);
    }

    async fn frame(&mut self, screen: ScreenId) -> Result<Frame, Error> {
        self.feed(screen)?.frame()
    }

    async fn elements(
        &mut self,
        window: Option<WindowId>,
        may_act: MayAct,
    ) -> Result<Vec<Element>, Error> {
        let listed = self.assistive()?.list(window, may_act).await?;
        let elements = listed.into_iter().map(|(mut element, _)| {
            leave_allowed(&mut element, self.devices);
            element
        });
        Ok(elements.collect())
    }

    async fn move_pointer(&mut self, to: Position) -> Result<(), Error> {
        for to in self.way(to)? {
            let (width, height) = self.size(to.screen)?;
            let input = Input::Move {
                to: self.screens[to.screen.0 as usize].place.clone(),
                x: to.x / width,
                y: to.y / height,
            };
            self.portal.send_movement(input, to).await?;
        }
        Ok(())
    }

    async fn pointer(&mut self) -> Result<Option<Position>, Error> {
        Ok(self.watch.pointer())
    }

    async fn button(&mut self, button: Button, press: Press) -> Result<(), Error> {
        self.pressed = match press {
            Press::Down => self.pressed + 1,
            Press::Up => self.pressed.saturating_sub(1),
        };
        self.portal.send(Input::Button(button, press)).await
    }

    async fn scroll(&mut self, right: i32, down: i32) -> Result<(), Error> {
        self.portal.send(Input::Scroll { right, down }).await
    }

    async fn key(&mut self, key: Key, press: Press) -> Result<(), Error> {
        self.portal.send(Input::Key(key, press)).await
    }

    async fn text_parts(&mut self, text: &str) -> Result<Vec<String>, Error> {
        let (tell, parts) = oneshot::channel();
        let text = text.into();
        self.portal.send(Input::Split { text, tell }).await?;
        parts.await.map_err(Error::system)
    }

    async fn type_text(&mut self, text: &str) -> Result<(), Error> {
        self.portal.send(Input::Text(text.into())).await
    }

    async fn press_element(&mut self, element: ElementId, may_act: MayAct) -> Result<(), Error> {
        let elements = self.operating(self.devices.pointer)?;
        elements.press(element, may_act).await
    }

    async fn set_element_text(
        &mut self,
        element: ElementId,
        text: &str,
        may_act: MayAct,
    ) -> Result<(), Error> {
        let elements = self.operating(self.devices.keyboard)?;
        elements.set_text(element, text, may_act).await
    }

    async fn settled(&mut self) -> Result<(), Error> {
        self.portal.settled().await
    }

    async fn open_program(&mut self, name: &str, may_start: MayAct) -> Result<(), Error> {
        if self.screen_only {
            return Err(Error::Unsupported {
                reason: "only seeing the screen was asked for".into(),
            });
        }
        programs::open(name, may_start).await
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
