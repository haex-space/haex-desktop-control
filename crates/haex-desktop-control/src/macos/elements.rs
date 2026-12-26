//! Operates the elements of windows.

use super::sys::Automation;
use crate::backend::MayAct;
use crate::elements::{self, Go, Known, Placed};
use crate::error::Error;
use crate::types::{ElementId, WindowId};

pub(super) struct Elements(elements::Elements<Automation>);

impl Elements {
    pub(super) fn start() -> Result<Self, Error> {
        elements::Elements::start().map(Self)
    }

    /// `what` gets a question to ask right before it does something, because all before that may take long.
    async fn operate(
        &self,
        may_act: MayAct,
        what: impl FnOnce(&Known<Automation>, Go) -> Result<(), Error> + Send + 'static,
    ) -> Result<(), Error> {
        let what = move |known: &mut Known<Automation>, waited_for: &dyn Fn() -> bool| {
            what(known, &|| {
                if waited_for() {
                    may_act()
                } else {
                    Err(Error::Stopped)
                }
            })
        };
        self.0.ask(what).await
    }

    pub(super) async fn list(&self, window: Option<WindowId>) -> Result<Vec<Placed>, Error> {
        self.0.list(window).await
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
