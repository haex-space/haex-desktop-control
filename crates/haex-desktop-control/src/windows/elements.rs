//! Operates the elements of windows, and holds the mouse of the system back meanwhile.

use std::sync::Arc;

use super::sys;
use super::sys::elements::Automation;
use super::watch::Watcher;
use crate::backend::MayAct;
use crate::elements::{self, Go, Known, Placed};
use crate::error::Error;
use crate::types::{ElementId, WindowId};

pub(super) struct Elements {
    known: elements::Elements<Automation>,
    watcher: Arc<Watcher>,
}

impl Elements {
    pub(super) fn start(watcher: Arc<Watcher>) -> Result<Self, Error> {
        let known = elements::Elements::start()?;
        Ok(Self { known, watcher })
    }

    /// `what` gets a question to ask right before it does something, because all before that may take long.
    async fn operate(
        &self,
        may_act: MayAct,
        what: impl FnOnce(&Known<Automation>, Go) -> Result<(), Error> + Send + 'static,
    ) -> Result<(), Error> {
        let watcher = self.watcher.clone();
        self.known.ask(move |known, waited_for| {
            let mouse = watcher.watch.operating();
            let go = || {
                if !waited_for() {
                    return Err(Error::Stopped);
                }
                // Windows would let this through. But as with input, nothing goes on behind a window with higher rights.
                sys::reaches_front()?;
                may_act()?;
                mouse.go();
                Ok(())
            };
            let done = what(known, &go);
            if mouse.wanted_mouse() {
                return Err(Error::InvalidStep {
                    what: "Windows wanted to click on this element, which was held back. It may have worked all the same: look \
                           first, and click at its position if it did not"
                        .into(),
                });
            }
            done
        })
        .await
    }

    /// Nothing is held back: listing presses nothing.
    pub(super) async fn list(
        &self,
        window: Option<WindowId>,
        may_act: MayAct,
    ) -> Result<Vec<Placed>, Error> {
        let list =
            move |known: &mut Known<Automation>, _: &dyn Fn() -> bool| known.list(window, &may_act);
        self.known.ask(list).await
    }

    pub(super) async fn press(&self, element: ElementId, may_act: MayAct) -> Result<(), Error> {
        self.operate(may_act, move |known, go| known.press(element, go))
            .await
    }

    pub(super) async fn set_text(
        &self,
        element: ElementId,
        text: &str,
        may_act: MayAct,
    ) -> Result<(), Error> {
        let text = text.to_owned();
        self.operate(may_act, move |known, go| known.set_text(element, &text, go))
            .await
    }
}
