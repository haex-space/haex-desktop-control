//! What a system has to bring. Everything that decides about safety is above it, in [`Session`](crate::Session).

use std::sync::Arc;

use async_trait::async_trait;

use crate::control::Control;
use crate::error::Error;
use crate::picture::Frame;
use crate::types::{
    Abilities, AccessOptions, Button, Element, ElementId, Event, Key, Position, ScreenId,
    ScreenInfo, WindowId,
};

/// The way to the screen of one system.
#[async_trait]
pub trait Backend: Send + Sync {
    /// What this device can do.
    async fn abilities(&self) -> Abilities;

    /// Asks the system for access. This may show the system's dialog and take as long as the user does.
    async fn access(&self, options: AccessOptions) -> Result<Box<dyn Screen>, Error>;
}

/// Access to the screens of a device.
///
/// It knows no rules: a session keeps them. Every call may be given up while it waits, so that a stop never waits for the
/// system; a call that was given up may have had its effect.
#[async_trait]
pub trait Screen: Send {
    /// What works with this access.
    fn abilities(&self) -> Abilities;

    /// The screens, the main one first, as far as the system tells which that is.
    fn screens(&self) -> Vec<ScreenInfo>;

    /// A token with which the next access need not ask the user, where the system gives one.
    fn restore_token(&self) -> Option<String> {
        None
    }

    /// From now on, what the system reports goes there and no longer to an earlier one.
    ///
    /// An access can pass from one session to the next. If its sharing has ended by now, report that at once, before this
    /// returns: the earlier session may no longer have been there to hear it.
    fn report_to(&mut self, reports: Reports);

    /// The whole screen as it looks now, without the pointer.
    async fn frame(&mut self, screen: ScreenId) -> Result<Frame, Error>;

    /// The elements of a window, or all windows, each as an element with the role `window`, and what is in the front one.
    /// Pressing a window brings it to the front. Some programs tell of their elements only after they were told to, so `may_act`
    /// is asked right before that.
    async fn elements(
        &mut self,
        window: Option<WindowId>,
        may_act: MayAct,
    ) -> Result<Vec<Element>, Error>;

    /// Sends a movement. It need not have arrived when this returns.
    async fn move_pointer(&mut self, to: Position) -> Result<(), Error>;

    /// Where the pointer is by the system's word, if it told.
    async fn pointer(&mut self) -> Result<Option<Position>, Error>;

    /// Presses or releases a button.
    async fn button(&mut self, button: Button, press: Press) -> Result<(), Error>;

    /// Turns the wheel by notches.
    async fn scroll(&mut self, right: i32, down: i32) -> Result<(), Error>;

    /// The parts in which the system takes a text, with a short pause between them, or an error if it cannot write all of it.
    /// This is also asked before the first step of a series, so that no half of a text is written.
    async fn text_parts(&mut self, text: &str) -> Result<Vec<String>, Error> {
        Ok(vec![text.into()])
    }

    /// Types a short text without line ends, in one go. No key stays down after it.
    async fn type_text(&mut self, text: &str) -> Result<(), Error>;

    /// Finds out what the system needs to press a key, where that may take a while. It is asked right before the key goes down,
    /// together with the keys that are down already, and whether the key may go down is asked after it.
    async fn find_key(&mut self, _key: Key) -> Result<(), Error> {
        Ok(())
    }

    /// Presses or releases a key.
    async fn key(&mut self, key: Key, press: Press) -> Result<(), Error>;

    /// Presses an element by its own interface. The program may do what belongs to it later than this returns. Getting to it may
    /// take a while, so `may_act` is asked right before it is pressed.
    async fn press_element(&mut self, element: ElementId, may_act: MayAct) -> Result<(), Error>;

    /// Gives an element a text by its own interface, with `may_act` as in [`press_element`](Self::press_element).
    async fn set_element_text(
        &mut self,
        element: ElementId,
        text: &str,
        may_act: MayAct,
    ) -> Result<(), Error>;

    /// Returns when no input that was sent is on its way any more, also of calls that were given up. What a program was told to do
    /// with an element is no input: only the program knows when it does it.
    async fn settled(&mut self) -> Result<(), Error>;

    /// Whether input that was sent may still arrive after the sharing has ended. Then [`settled`](Self::settled) is asked also
    /// after that, and an answer that does not come counts as input nobody knows of.
    fn input_outlives_sharing(&self) -> bool {
        false
    }

    /// Opens the one program with this name. Finding it may take a while, so `may_start` is asked right before it starts.
    /// The start itself may wait too, for example for a question of the system to the user. It must not hold up this thread.
    async fn open_program(&mut self, name: &str, may_start: MayAct) -> Result<(), Error>;
}

/// Whether something may still be done, or the reason why not. It may be asked on any thread, also after the call was given up.
pub type MayAct = Box<dyn Fn() -> Result<(), Error> + Send>;

/// Down or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Press {
    Down,
    Up,
}

/// Takes what the system reports, from any thread. It works at once, also in the middle of a step.
#[derive(Clone)]
pub struct Reports(pub(crate) Arc<Control>);

impl Reports {
    /// The user moved the pointer: the session pauses. The event comes once per pause, however often this is called.
    pub fn user_moved(&self) {
        self.0.user_moved();
    }

    /// The screen was locked: the session ends.
    pub fn screen_locked(&self) {
        self.0.tell(Event::ScreenLocked);
        self.0.stop();
    }

    /// The sharing ended: the session ends and this access is worth nothing any more.
    pub fn sharing_ended(&self) {
        self.0.lose_screen();
        self.0.tell(Event::SharingEnded);
        self.0.stop();
    }
}
