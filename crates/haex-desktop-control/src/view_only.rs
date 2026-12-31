//! An access that was asked for to see only, where the system itself does not take the right to operate away.

use async_trait::async_trait;

use crate::backend::{MayAct, Press, Reports, Screen};
use crate::error::Error;
use crate::picture::Frame;
use crate::types::{
    Abilities, AccessOptions, Button, Element, ElementId, Key, Position, ScreenId, ScreenInfo,
    WindowId,
};

/// The screen as it was asked for: a system that grants the right to operate without being asked for it, or cannot leave it
/// out, must not show that it has it.
pub(crate) fn as_asked(screen: Box<dyn Screen>, options: &AccessOptions) -> Box<dyn Screen> {
    if options.screen_only {
        Box::new(ViewOnly(screen))
    } else {
        screen
    }
}

struct ViewOnly(Box<dyn Screen>);

fn no_input() -> Error {
    Error::Unsupported {
        reason: "only seeing the screen was asked for".into(),
    }
}

#[async_trait]
impl Screen for ViewOnly {
    fn abilities(&self) -> Abilities {
        Abilities {
            pointer: false,
            keyboard: false,
            open_program: false,
            ..self.0.abilities()
        }
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        self.0.screens()
    }

    fn restore_token(&self) -> Option<String> {
        self.0.restore_token()
    }

    fn report_to(&mut self, reports: Reports) {
        self.0.report_to(reports);
    }

    async fn frame(&mut self, screen: ScreenId) -> Result<Frame, Error> {
        self.0.frame(screen).await
    }

    async fn elements(
        &mut self,
        window: Option<WindowId>,
        may_act: MayAct,
    ) -> Result<Vec<Element>, Error> {
        let mut elements = self.0.elements(window, may_act).await?;
        for element in &mut elements {
            element.actions.clear();
        }
        Ok(elements)
    }

    async fn move_pointer(&mut self, _to: Position) -> Result<(), Error> {
        Err(no_input())
    }

    async fn pointer(&mut self) -> Result<Option<Position>, Error> {
        self.0.pointer().await
    }

    async fn button(&mut self, _button: Button, _press: Press) -> Result<(), Error> {
        Err(no_input())
    }

    async fn scroll(&mut self, _right: i32, _down: i32) -> Result<(), Error> {
        Err(no_input())
    }

    async fn type_text(&mut self, _text: &str) -> Result<(), Error> {
        Err(no_input())
    }

    async fn key(&mut self, _key: Key, _press: Press) -> Result<(), Error> {
        Err(no_input())
    }

    async fn press_element(&mut self, _element: ElementId, _may_act: MayAct) -> Result<(), Error> {
        Err(no_input())
    }

    async fn set_element_text(
        &mut self,
        _element: ElementId,
        _text: &str,
        _may_act: MayAct,
    ) -> Result<(), Error> {
        Err(no_input())
    }

    async fn settled(&mut self) -> Result<(), Error> {
        self.0.settled().await
    }

    async fn open_program(&mut self, _name: &str, _may_start: MayAct) -> Result<(), Error> {
        Err(no_input())
    }
}

#[cfg(test)]
#[path = "view_only_tests.rs"]
mod tests;
