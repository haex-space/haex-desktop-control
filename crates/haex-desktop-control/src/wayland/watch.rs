//! What the system tells while an access lives, handed to the session that has it at the moment.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use crate::backend::Reports;
use crate::own_movement::OwnMovement;
use crate::types::Position;

#[derive(Default)]
pub(super) struct Watch(Mutex<State>);

#[derive(Default)]
struct State {
    reports: Option<Reports>,
    own: OwnMovement,
    pointer: Option<Position>,
    ended: bool,
    locked: bool,
}

impl Watch {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What happened between two sessions counts for the next one.
    pub(super) fn report_to(&self, reports: Reports) {
        let (ended, locked) = {
            let mut state = self.state();
            state.reports = Some(reports.clone());
            (state.ended, state.locked)
        };
        if ended {
            reports.sharing_ended();
        } else if locked {
            reports.screen_locked();
        }
    }

    pub(super) fn sharing_ended(&self) {
        let reports = {
            let mut state = self.state();
            state.ended = true;
            state.reports.clone()
        };
        if let Some(reports) = reports {
            reports.sharing_ended();
        }
    }

    pub(super) fn locked(&self, locked: bool) {
        let reports = {
            let mut state = self.state();
            state.locked = locked;
            state.reports.clone()
        };
        if let Some(reports) = reports.filter(|_| locked) {
            reports.screen_locked();
        }
    }

    /// Before a movement is sent.
    pub(super) fn sent(&self, now: Instant, to: Position) {
        self.state().own.sent(now, to);
    }

    /// The movement that was sent last did not go out.
    pub(super) fn withdrawn(&self) {
        self.state().own.withdrawn();
    }

    /// The system says where the pointer is.
    pub(super) fn pointer_at(&self, now: Instant, at: Position) {
        let reports = {
            let mut state = self.state();
            state.pointer = Some(at);
            let moved = state.own.is_users(now, at);
            state.reports.clone().filter(|_| moved)
        };
        if let Some(reports) = reports {
            reports.user_moved();
        }
    }

    pub(super) fn pointer(&self) -> Option<Position> {
        self.state().pointer
    }
}
