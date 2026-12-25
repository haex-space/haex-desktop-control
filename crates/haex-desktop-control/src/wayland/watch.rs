//! What the system tells while an access lives, handed to the session that has it at the moment.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use crate::backend::Reports;
use crate::own_movement::{OwnMovement, near};
use crate::types::Position;

#[derive(Default)]
pub(super) struct Watch(Mutex<State>);

#[derive(Default)]
struct State {
    reports: Option<Reports>,
    own: OwnMovement,
    /// Unknown from the moment a movement goes elsewhere until the system tells again.
    pointer: Option<Position>,
    /// Where it was before that movement.
    before: Option<Position>,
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
        let mut state = self.state();
        state.own.sent(now, to);
        state.before = state.pointer;
        // Where it is already, no movement will be told.
        state.pointer = state.pointer.filter(|at| near(*at, to));
    }

    /// The movement that was sent last did not go out.
    pub(super) fn withdrawn(&self) {
        let mut state = self.state();
        state.own.withdrawn();
        state.pointer = state.pointer.or(state.before);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ScreenId;

    fn at(x: f64) -> Position {
        Position {
            screen: ScreenId(0),
            x,
            y: 5.0,
        }
    }

    #[test]
    fn an_old_report_does_not_prove_that_a_movement_arrived() {
        let (watch, now) = (Watch::default(), Instant::now());
        watch.pointer_at(now, at(100.0));
        // Nothing is told when it stays where it is, for example for a second click.
        watch.sent(now, at(100.0));
        assert_eq!(watch.pointer(), Some(at(100.0)));
        // Away and back, and the system tells of neither.
        watch.sent(now, at(500.0));
        watch.sent(now, at(100.0));
        assert_eq!(watch.pointer(), None);
        watch.pointer_at(now, at(100.0));
        assert_eq!(watch.pointer(), Some(at(100.0)));
    }

    #[test]
    fn a_movement_that_did_not_go_out_changes_nothing() {
        let (watch, now) = (Watch::default(), Instant::now());
        watch.pointer_at(now, at(100.0));
        watch.sent(now, at(500.0));
        watch.withdrawn();
        assert_eq!(watch.pointer(), Some(at(100.0)));
    }
}
