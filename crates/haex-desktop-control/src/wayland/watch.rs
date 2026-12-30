//! Where the pointer is by the system's word, and whose movement brought it there.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use crate::ends::Ends;
use crate::own_movement::{OwnMovement, near};
use crate::types::{Position, ScreenId};

#[derive(Default)]
pub(super) struct Watch {
    pub(super) ends: Ends,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    own: OwnMovement,
    /// Unknown from the moment a movement goes elsewhere until the system tells again.
    pointer: Option<Position>,
    /// Where it was before that movement.
    before: Option<Position>,
    /// What each screen told last.
    told: HashMap<u32, Position>,
    /// The screen the pointer went to last, by a report or by a movement that was sent.
    on: Option<ScreenId>,
    /// Where it was before that movement.
    on_before: Option<ScreenId>,
    /// The screen that told of it last. A movement that was sent may have been lost.
    arrived: Option<ScreenId>,
}

impl Watch {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Before a movement is sent.
    pub(super) fn sent(&self, now: Instant, to: Position) {
        let mut state = self.state();
        state.own.sent(now, to);
        state.before = state.pointer;
        state.on_before = state.on.replace(to.screen);
        // Where it is already, no movement will be told.
        state.pointer = state.pointer.filter(|at| near(*at, to));
    }

    /// The movement that was sent last did not go out.
    pub(super) fn withdrawn(&self) {
        let mut state = self.state();
        state.own.withdrawn();
        state.pointer = state.pointer.or(state.before);
        state.on = state.on_before;
    }

    /// The system says where the pointer is.
    pub(super) fn pointer_at(&self, now: Instant, at: Position) {
        if self.is_users(now, at) {
            self.ends.user_moved();
        }
    }

    fn is_users(&self, now: Instant, at: Position) -> bool {
        let mut state = self.state();
        let repeated = state.told.insert(at.screen.0, at) == Some(at);
        // Each screen tells for itself. One that the pointer has left may say late where it was.
        if repeated && state.on.is_some_and(|on| on != at.screen) {
            return false;
        }
        state.on = Some(at.screen);
        state.arrived = state.on;
        state.pointer = Some(at);
        state.own.is_users(now, at)
    }

    /// The screen on which it arrived last.
    pub(super) fn screen(&self) -> Option<ScreenId> {
        self.state().arrived
    }

    pub(super) fn pointer(&self) -> Option<Position> {
        self.state().pointer
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
