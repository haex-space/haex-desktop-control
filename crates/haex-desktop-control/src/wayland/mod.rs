//! Linux with Wayland: the desktop's portal asks the user, takes the input and shares the screen through PipeWire.

mod direct;
mod keys;
mod method;
mod portal;
mod stream;
mod strokes;
mod watch;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::backend::{Backend, MayAct, Press, Reports, Screen};
use crate::error::Error;
use crate::picture::Frame;
use crate::programs;
use crate::types::{
    Abilities, AccessOptions, Button, Element, ElementId, Key, Position, ScreenId, ScreenInfo,
    WindowId,
};
use direct::Input;
use portal::Portal;
use stream::{Feed, Streams};
use watch::Watch;

/// How long the first picture of a screen may take.
const FIRST_PICTURE: Duration = Duration::from_secs(5);

pub(crate) struct Wayland;

#[async_trait]
impl Backend for Wayland {
    async fn abilities(&self) -> Abilities {
        match portal::abilities().await {
            Ok(devices) => abilities(devices),
            Err(_) => Abilities::default(),
        }
    }

    async fn access(&self, options: AccessOptions) -> Result<Box<dyn Screen>, Error> {
        let watch = Arc::new(Watch::default());
        let (portal, shared) = Portal::open(options, watch.clone()).await?;
        let nodes = shared.screens.iter().map(|screen| screen.node).collect();
        let streams = Streams::open(shared.remote, nodes, watch.clone())?;
        // The first picture tells how large the screen is in pixels.
        for feed in streams.feeds() {
            feed.size(FIRST_PICTURE).await?;
        }
        Ok(Box::new(Access {
            portal,
            streams,
            screens: shared.screens,
            devices: shared.devices,
            restore_token: shared.restore_token,
            watch,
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

/// Only pointer and keyboard depend on what the user allowed: no access comes without a screen and the pointer's place.
fn abilities(devices: Devices) -> Abilities {
    Abilities {
        picture: true,
        elements: false,
        element_positions: false,
        pointer: devices.pointer,
        keyboard: devices.keyboard,
        open_program: true,
        notices_user: true,
    }
}

struct Access {
    portal: Portal,
    streams: Streams,
    screens: Vec<Shared>,
    devices: Devices,
    restore_token: Option<String>,
    watch: Arc<Watch>,
}

impl Access {
    fn feed(&self, screen: ScreenId) -> Result<&Arc<Feed>, Error> {
        let feed = self.streams.feeds().get(screen.0 as usize);
        feed.ok_or_else(|| Error::InvalidStep {
            what: format!("there is no screen {}", screen.0),
        })
    }
}

#[async_trait]
impl Screen for Access {
    fn abilities(&self) -> Abilities {
        abilities(self.devices)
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

    async fn elements(&mut self, _: Option<WindowId>, _: MayAct) -> Result<Vec<Element>, Error> {
        Err(no_elements())
    }

    async fn move_pointer(&mut self, to: Position) -> Result<(), Error> {
        let feed = self.feed(to.screen)?;
        let (width, height) = feed.size_now().unwrap_or((1, 1));
        let input = Input::Move {
            to: self.screens[to.screen.0 as usize].place.clone(),
            x: to.x / f64::from(width),
            y: to.y / f64::from(height),
        };
        self.portal.send_movement(input, to).await
    }

    async fn pointer(&mut self) -> Result<Option<Position>, Error> {
        Ok(self.watch.pointer())
    }

    async fn button(&mut self, button: Button, press: Press) -> Result<(), Error> {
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

    async fn press_element(&mut self, _element: ElementId, _may_act: MayAct) -> Result<(), Error> {
        Err(no_elements())
    }

    async fn set_element_text(
        &mut self,
        _element: ElementId,
        _text: &str,
        _may_act: MayAct,
    ) -> Result<(), Error> {
        Err(no_elements())
    }

    async fn settled(&mut self) -> Result<(), Error> {
        self.portal.settled().await
    }

    async fn open_program(&mut self, name: &str, may_start: MayAct) -> Result<(), Error> {
        programs::open(name, may_start).await
    }
}

fn no_elements() -> Error {
    Error::Unsupported {
        reason: "elements cannot be listed yet".into(),
    }
}
