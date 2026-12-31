//! macOS: the user allows each program once to see the screen and to operate it. Every movement tells who made it.

mod keys;
mod programs;
mod sys;
mod watch;

use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::backend::{Backend, MayAct, Press, Reports, Screen};
use crate::elements::Elements;
use crate::error::Error;
use crate::picture::Frame;
use crate::types::{
    Abilities, AccessOptions, Button, Element, ElementId, Key, Position, ScreenId, ScreenInfo,
    WindowId,
};
use sys::{Automation, Monitor, Place};
use watch::Watcher;

pub(crate) struct Macos;

const ABILITIES: Abilities = Abilities {
    picture: true,
    elements: true,
    element_positions: true,
    pointer: true,
    keyboard: true,
    open_program: true,
    notices_user: true,
};

/// How long the system may take for what was sent.
const SETTLED: Duration = Duration::from_secs(1);

#[async_trait]
impl Backend for Macos {
    async fn abilities(&self) -> Abilities {
        if sys::has_desktop() && sys::is_new_enough() {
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
        if !sys::is_new_enough() {
            return Err(Error::Unsupported {
                reason: "it needs macOS 14 or newer".into(),
            });
        }
        let permissions = [
            (
                sys::may_see(),
                "seeing the screen",
                "Screen & System Audio Recording",
            ),
            (sys::may_operate(), "operating programs", "Accessibility"),
        ];
        for (allowed, what, name) in permissions {
            if !allowed {
                return Err(Error::PermissionMissing {
                    what: what.into(),
                    how: format!(
                        "allow this program \"{name}\" in the system settings under \"Privacy & Security\" and start it again"
                    ),
                });
            }
        }
        Ok(crate::view_only::as_asked(
            Box::new(Access {
                monitors: sys::monitors()?,
                watcher: Watcher::start()?,
                elements: Elements::start()?,
                keys: Vec::new(),
                buttons: Vec::new(),
                found: None,
                aimed: None,
                clicked: None,
            }),
            &options,
        ))
    }
}

/// The last press of a button.
struct Clicked {
    button: Button,
    at: Place,
    when: Instant,
    /// How many times in a row.
    count: i64,
}

struct Access {
    watcher: Watcher,
    monitors: Vec<Monitor>,
    elements: Elements<Automation>,
    /// The keys that are down, each with its code.
    keys: Vec<(Key, u16)>,
    buttons: Vec<Button>,
    /// The code of the key that goes down next.
    found: Option<(Key, u16)>,
    /// Where the last movement went.
    aimed: Option<Place>,
    clicked: Option<Clicked>,
}

/// Nobody hears of it any more. That the watcher ends then is no news for its last session.
impl Drop for Access {
    fn drop(&mut self) {
        self.watcher.watch.told.ends.forget();
    }
}

impl Access {
    /// A click after the pointer was elsewhere is a new one, also if it comes back in time for a double click.
    fn leave_click(&mut self, to: Place) {
        self.clicked.take_if(|last| !last.at.is_near(to));
    }

    /// The screen as it is now: the user may have changed its size or its place.
    fn monitor(&self, screen: ScreenId) -> Result<Monitor, Error> {
        let known = self.monitors.get(screen.0 as usize);
        let known = known.ok_or_else(|| Error::InvalidStep {
            what: format!("there is no screen {}", screen.0),
        })?;
        let now = sys::monitors()?;
        now.into_iter()
            .find(|monitor| monitor.id == known.id)
            .ok_or_else(|| Error::system("the screen is no longer there"))
    }

    /// `now` are the screens as they are at the moment.
    fn position(&self, now: &[Monitor], at: Place) -> Option<Position> {
        self.monitors.iter().enumerate().find_map(|(index, known)| {
            let monitor = now.iter().find(|monitor| monitor.id == known.id)?;
            let (x, y) = monitor.pixel(at)?;
            let screen = ScreenId(index as u32);
            Some(Position { screen, x, y })
        })
    }
}

#[async_trait]
impl Screen for Access {
    fn abilities(&self) -> Abilities {
        ABILITIES
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        let screens = self.monitors.iter().enumerate();
        screens
            .map(|(index, monitor)| ScreenInfo {
                id: ScreenId(index as u32),
                name: format!("{}", index + 1),
                width: monitor.width,
                height: monitor.height,
            })
            .collect()
    }

    fn report_to(&mut self, reports: Reports) {
        // The first click of a session goes on with nothing of the one before.
        self.clicked = None;
        self.aimed = None;
        self.watcher.watch.told.ends.report_to(reports);
    }

    async fn frame(&mut self, screen: ScreenId) -> Result<Frame, Error> {
        let monitor = self.monitor(screen)?;
        let pixels = sys::pixels(&monitor).await?;
        Frame::new(monitor.width, monitor.height, pixels)
    }

    async fn elements(
        &mut self,
        window: Option<WindowId>,
        may_act: MayAct,
    ) -> Result<Vec<Element>, Error> {
        let listed = self.elements.list(window, may_act).await?;
        let now = sys::monitors()?;
        let placed = listed.into_iter().map(|(element, middle)| Element {
            position: middle.and_then(|at| self.position(&now, Place::from_units(at))),
            ..element
        });
        Ok(placed.collect())
    }

    async fn move_pointer(&mut self, to: Position) -> Result<(), Error> {
        let place = self.monitor(to.screen)?.place(to.x, to.y);
        self.aimed = Some(place);
        if self.buttons.is_empty() {
            self.leave_click(place);
        }
        let told = &self.watcher.watch.told;
        let before = told.sent(place.units());
        sys::move_pointer(place, self.buttons.last().copied())
            .inspect_err(|_| told.not_sent(before))
    }

    async fn pointer(&mut self) -> Result<Option<Position>, Error> {
        let Some(units) = self.watcher.watch.told.pointer() else {
            return Ok(None);
        };
        Ok(self.position(&sys::monitors()?, Place::from_units(units)))
    }

    async fn button(&mut self, button: Button, press: Press) -> Result<(), Error> {
        // It never went down, because the user has the pointer. Letting go now would end what the user drags.
        if press == Press::Up && !self.buttons.contains(&button) {
            return Ok(());
        }
        let mut at = sys::pointer()?;
        if press == Press::Down {
            // The place was checked, and wherever the user took the pointer since then was not.
            if let Some(aimed) = self.aimed {
                if !aimed.is_near(at) {
                    return Err(Error::PointerNotThere);
                }
                at = aimed;
            }
            // The system counts only the clicks of a real mouse.
            let again = self.clicked.as_ref().filter(|last| {
                last.button == button
                    && last.at.is_near(at)
                    && last.when.elapsed() < sys::double_click()
            });
            let count = again.map_or(1, |last| last.count + 1);
            self.clicked = Some(Clicked {
                button,
                at,
                when: Instant::now(),
                count,
            });
            // Noted first, so that a release follows whatever becomes of it.
            self.buttons.push(button);
        } else {
            let arrived = self.watcher.watch.told.pointer().map(Place::from_units);
            at = let_go(at, self.aimed, arrived);
        }
        let count = self.clicked.as_ref().map_or(1, |last| last.count);
        sys::button(button, press, at, count)?;
        if press == Press::Up {
            self.buttons.retain(|down| *down != button);
            // After a drag.
            self.leave_click(at);
        }
        Ok(())
    }

    async fn scroll(&mut self, right: i32, down: i32) -> Result<(), Error> {
        sys::scroll(right, down)
    }

    async fn type_text(&mut self, text: &str) -> Result<(), Error> {
        sys::text(text)
    }

    async fn find_key(&mut self, key: Key) -> Result<(), Error> {
        self.found = None;
        self.found = Some((key, keys::find(key, &held(&self.keys)).await?));
        Ok(())
    }

    async fn key(&mut self, key: Key, press: Press) -> Result<(), Error> {
        if press == Press::Down {
            let code = match self.found.take() {
                Some((found, code)) if found == key => code,
                _ => keys::find(key, &held(&self.keys)).await?,
            };
            self.keys.push((key, code));
            return sys::key(code, press, &held(&self.keys));
        }
        let Some(index) = self.keys.iter().rposition(|(down, _)| *down == key) else {
            return Ok(());
        };
        let (key, code) = self.keys.remove(index);
        sys::key(code, press, &held(&self.keys)).inspect_err(|_| self.keys.push((key, code)))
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
        // Everything takes the same way in its order, so what was sent before the sign is through when the sign is.
        let sign = self.watcher.watch.next_sign();
        sys::sign(sign)?;
        let end = Instant::now() + SETTLED;
        while !self.watcher.watch.has_seen(sign) {
            if Instant::now() >= end {
                return Err(Error::system("macOS does not take the input"));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(())
    }

    fn input_outlives_sharing(&self) -> bool {
        // What goes to the system and what tells of it are two ways.
        true
    }

    async fn open_program(&mut self, name: &str, may_start: MayAct) -> Result<(), Error> {
        programs::open(name, may_start).await
    }
}

fn held(keys: &[(Key, u16)]) -> Vec<Key> {
    keys.iter().map(|(key, _)| *key).collect()
}

/// Where a button goes up. While the pointer is where the agent took it, that is the place that was checked, also if the user
/// takes it away in this moment: until that is noticed, which takes about 150 ms where only the comparison of the place tells of
/// it, a drag that is broken off ends at the place the agent was at. Otherwise something was broken off, and it goes up where the pointer is.
fn let_go(now: Place, aimed: Option<Place>, arrived: Option<Place>) -> Place {
    let there = |aimed: &Place| arrived.is_some_and(|at| at.is_near(*aimed));
    aimed.filter(there).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_button_goes_up_at_the_checked_place_unless_the_user_took_the_pointer() {
        let at = |x| Place::from_units((x * sys::UNITS, 0));
        let goes_up = |aimed, arrived| let_go(at(500), aimed, arrived).units();
        assert_eq!(goes_up(Some(at(100)), Some(at(101))), at(100).units());
        // The user was noticed, or the movement did not arrive.
        assert_eq!(goes_up(Some(at(100)), None), at(500).units());
        assert_eq!(goes_up(Some(at(100)), Some(at(50))), at(500).units());
        assert_eq!(goes_up(None, None), at(500).units());
    }
}
