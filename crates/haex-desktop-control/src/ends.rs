//! What ends or pauses a session from the system's side, handed to the session that has the access at the moment.

use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::backend::Reports;

#[derive(Default)]
pub(crate) struct Ends(Mutex<State>);

#[derive(Default)]
struct State {
    reports: Option<Reports>,
    ended: bool,
    locked: bool,
}

impl Ends {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What happened between two sessions counts for the next one.
    pub(crate) fn report_to(&self, reports: Reports) {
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

    /// Nobody has the access any more: that it ends now is no news for its last session.
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn forget(&self) {
        self.state().reports = None;
    }

    pub(crate) fn sharing_ended(&self) {
        let reports = {
            let mut state = self.state();
            state.ended = true;
            state.reports.clone()
        };
        if let Some(reports) = reports {
            reports.sharing_ended();
        }
    }

    pub(crate) fn locked(&self, locked: bool) {
        let reports = {
            let mut state = self.state();
            state.locked = locked;
            state.reports.clone()
        };
        if let Some(reports) = reports.filter(|_| locked) {
            reports.screen_locked();
        }
    }

    pub(crate) fn user_moved(&self) {
        let reports = self.state().reports.clone();
        if let Some(reports) = reports {
            reports.user_moved();
        }
    }
}
