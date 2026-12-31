//! The steps an access does not allow.

use crate::control::SessionState;
use crate::error::Error;
use crate::types::{Abilities, Failure, Report, Step};

/// What a series comes to when one of its steps needs what the access does not have. Nothing of it is done then: a key that
/// was refused only when it goes down would count as held, and releasing it would fail and lose the screen.
pub(crate) fn refused(steps: &[Step], abilities: Abilities, state: SessionState) -> Option<Report> {
    let (step, what) = steps.iter().enumerate().find_map(|(step, one)| {
        let (allowed, what) = match one {
            Step::Move { .. }
            | Step::Click { .. }
            | Step::Drag { .. }
            | Step::Scroll { .. }
            | Step::PressElement { .. } => (abilities.pointer, "the pointer"),
            Step::Type { .. } | Step::Keys { .. } | Step::SetElementText { .. } => {
                (abilities.keyboard, "the keyboard")
            }
            Step::OpenProgram { .. } => (abilities.open_program, "starting programs"),
            Step::Wait { .. } => return None,
        };
        (!allowed).then_some((step, what))
    })?;
    // A session that lets nothing through says that first.
    let error = match state {
        SessionState::Paused => Error::Paused,
        SessionState::Ended => Error::Stopped,
        SessionState::Running => Error::Unsupported {
            reason: format!("this access does not allow {what}"),
        },
    };
    Some(Report {
        done: 0,
        failed: Some(Failure { step, error }),
        changed: None,
    })
}
