//! Windows: it asks nobody, tells of every movement who made it, and takes input in its order.

mod elements;
mod keys;
mod programs;
mod sys;
mod watch;

use std::sync::Arc;

use async_trait::async_trait;

use crate::backend::{Backend, MayAct, Press, Reports, Screen};
use crate::error::Error;
use crate::picture::Frame;
use crate::types::{
    Abilities, AccessOptions, Button, Element, ElementId, Key, Position, ScreenId, ScreenInfo,
    WindowId,
};
use elements::Elements;
use keys::With;
use sys::{Monitor, Mouse, Stroke};
use watch::Watcher;

pub(crate) struct Windows;

const ABILITIES: Abilities = Abilities {
    picture: true,
    elements: true,
    element_positions: true,
    pointer: true,
    keyboard: true,
    open_program: true,
    notices_user: true,
};

#[async_trait]
impl Backend for Windows {
    async fn abilities(&self) -> Abilities {
        if sys::has_desktop() {
            ABILITIES
        } else {
            Abilities::default()
        }
    }

    async fn access(&self, options: AccessOptions) -> Result<Box<dyn Screen>, Error> {
        if !sys::has_desktop() {
            return Err(Error::Unsupported {
                reason: "this program does not run on a user's desktop".into(),
            });
        }
        let monitors = sys::monitors()?;
        let watcher = Arc::new(Watcher::start()?);
        Ok(crate::view_only::as_asked(
            Box::new(Access {
                elements: Elements::start(watcher.clone())?,
                watcher,
                monitors,
                down: Vec::new(),
            }),
            &options,
        ))
    }
}

struct Access {
    /// Shared with what is still operated when the access goes: until then the mouse has to be watched.
    watcher: Arc<Watcher>,
    elements: Elements,
    monitors: Vec<Monitor>,
    /// The keys that are down, each with the stroke that pressed it.
    down: Vec<(Key, Stroke)>,
}

/// Nobody hears of it any more. That the watcher ends then is no news for its last session.
impl Drop for Access {
    fn drop(&mut self) {
        self.watcher.watch.told.ends.forget();
    }
}

impl Access {
    /// The screen as it is now: the user may have changed its size or its place.
    fn monitor(&self, screen: ScreenId) -> Result<Monitor, Error> {
        let known = self.monitors.get(screen.0 as usize);
        let known = known.ok_or_else(|| Error::InvalidStep {
            what: format!("there is no screen {}", screen.0),
        })?;
        let now = sys::monitors()?;
        now.into_iter()
            .find(|monitor| monitor.name == known.name)
            .ok_or_else(|| Error::system("the screen is no longer there"))
    }

    /// Where a point of the whole desktop is on its screen, by the screens as they are now.
    fn position(&self, now: &[Monitor], (x, y): (i32, i32)) -> Option<Position> {
        now.iter().find_map(|monitor| {
            let screen = self
                .monitors
                .iter()
                .position(|one| one.name == monitor.name)?;
            let (left, top) = (x - monitor.x, y - monitor.y);
            let inside = |at: i32, size: u32| at >= 0 && at.cast_unsigned() < size;
            (inside(left, monitor.width) && inside(top, monitor.height)).then(|| Position {
                screen: ScreenId(screen as u32),
                x: f64::from(left),
                y: f64::from(top),
            })
        })
    }

    fn with(&self) -> With {
        let down = |key| self.down.iter().any(|(down, _)| *down == key);
        if [Key::Control, Key::Alt, Key::Super].into_iter().any(down) {
            With::Shortcut
        } else if down(Key::Shift) {
            With::Shift
        } else {
            With::Nothing
        }
    }
}

#[async_trait]
impl Screen for Access {
    fn abilities(&self) -> Abilities {
        ABILITIES
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        self.monitors
            .iter()
            .enumerate()
            .map(|(index, monitor)| ScreenInfo {
                id: ScreenId(index as u32),
                name: format!("{}", index + 1),
                width: monitor.width,
                height: monitor.height,
            })
            .collect()
    }

    fn report_to(&mut self, reports: Reports) {
        self.watcher.watch.told.ends.report_to(reports);
    }

    async fn frame(&mut self, screen: ScreenId) -> Result<Frame, Error> {
        let monitor = self.monitor(screen)?;
        Frame::new(monitor.width, monitor.height, sys::pixels(&monitor)?)
    }

    async fn elements(
        &mut self,
        window: Option<WindowId>,
        may_act: MayAct,
    ) -> Result<Vec<Element>, Error> {
        let listed = self.elements.list(window, may_act).await?;
        let now = sys::monitors()?;
        let placed = listed.into_iter().map(|(element, middle)| Element {
            position: middle.and_then(|at| self.position(&now, at)),
            ..element
        });
        Ok(placed.collect())
    }

    async fn move_pointer(&mut self, to: Position) -> Result<(), Error> {
        // With such a window in front, Windows drops movements too, wherever they go.
        sys::reaches_front()?;
        let monitor = self.monitor(to.screen)?;
        let x = monitor.x + to.x as i32;
        let y = monitor.y + to.y as i32;
        let before = self.watcher.watch.told.sent((x, y));
        sys::mouse(Mouse::Move(x, y)).inspect_err(|_| self.watcher.watch.told.not_sent(before))
    }

    async fn pointer(&mut self) -> Result<Option<Position>, Error> {
        let Some(at) = self.watcher.watch.told.pointer() else {
            return Ok(None);
        };
        Ok(self.position(&sys::monitors()?, at))
    }

    async fn button(&mut self, button: Button, press: Press) -> Result<(), Error> {
        if press == Press::Down {
            sys::reaches_pointer()?;
        }
        sys::mouse(Mouse::Button(button, press))?;
        released(press)
    }

    async fn scroll(&mut self, right: i32, down: i32) -> Result<(), Error> {
        sys::reaches_pointer()?;
        for turn in [Mouse::Down(down), Mouse::Right(right)] {
            sys::mouse(turn)?;
        }
        Ok(())
    }

    async fn type_text(&mut self, text: &str) -> Result<(), Error> {
        sys::reaches_front()?;
        sys::text(text)
    }

    async fn key(&mut self, key: Key, press: Press) -> Result<(), Error> {
        if press == Press::Down {
            sys::reaches_front()?;
            let stroke = keys::find(key, self.with())?;
            // Noted first, so that a release follows whatever becomes of it.
            self.down.push((key, stroke));
            return sys::key(stroke, press);
        }
        let Some(index) = self.down.iter().rposition(|(down, _)| *down == key) else {
            return Ok(());
        };
        sys::key(self.down[index].1, press)?;
        released(press)?;
        self.down.remove(index);
        Ok(())
    }

    async fn press_element(&mut self, element: ElementId, may_act: MayAct) -> Result<(), Error> {
        self.elements.press(element, may_act).await
    }

    async fn set_element_text(
        &mut self,
        element: ElementId,
        text: &str,
        may_act: MayAct,
    ) -> Result<(), Error> {
        self.elements.set_text(element, text, may_act).await
    }

    async fn settled(&mut self) -> Result<(), Error> {
        // Windows takes every input before the call for it returns. An element that a slow program is just being told to press is
        // no input, and what was not told yet when it was given up never is.
        Ok(())
    }

    async fn open_program(&mut self, name: &str, may_start: MayAct) -> Result<(), Error> {
        programs::open(name, may_start).await
    }
}

/// A window with higher rights may have come to the front since the press. Windows then drops the release without a word, and what
/// was pressed stays down.
fn released(press: Press) -> Result<(), Error> {
    match press {
        Press::Down => Ok(()),
        Press::Up => sys::reaches_front(),
    }
}
