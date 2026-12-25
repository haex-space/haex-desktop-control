//! Tells the movements of the user from those of the agent, by where the system says the pointer is.
//!
//! A reported position is the agent's if it was sent there a moment ago or is still there. Everything else is the user's.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::types::Position;

/// How long a position that was sent may still come back. The slowest on COSMIC took 44 ms.
const ECHO: Duration = Duration::from_millis(500);
/// Systems round, in pixels.
const TOLERANCE: f64 = 3.0;

#[derive(Default)]
pub(crate) struct OwnMovement {
    sent: VecDeque<(Instant, Position)>,
    /// Where the pointer was last known to be: where the user left it, or where a movement of the agent arrived.
    rest: Option<Position>,
}

impl OwnMovement {
    /// Before a movement is sent.
    pub(crate) fn sent(&mut self, now: Instant, to: Position) {
        // The last one stays however old it is: that is where the pointer rests.
        while self.sent.len() > 1 && now - self.sent[0].0 > ECHO {
            self.sent.pop_front();
        }
        self.sent.push_back((now, to));
    }

    /// The movement that was sent last did not go out.
    pub(crate) fn withdrawn(&mut self) {
        self.sent.pop_back();
    }

    /// The system reports the pointer. Whether it was the user who moved it.
    pub(crate) fn is_users(&mut self, now: Instant, at: Position) -> bool {
        let newest = self.sent.len().wrapping_sub(1);
        let own = self
            .sent
            .iter()
            .enumerate()
            .rev()
            .find(|(index, (sent, to))| {
                (*index == newest || now.saturating_duration_since(*sent) <= ECHO) && near(*to, at)
            });
        if let Some((_, (_, to))) = own {
            // Where it was sent, not where it was reported: a slow hand must not drag this place along.
            self.rest = Some(*to);
            return false;
        }
        if self.rest.is_some_and(|rest| near(rest, at)) {
            return false;
        }
        let first = self.rest.is_none() && self.sent.is_empty();
        self.rest = Some(at);
        self.sent.clear();
        !first
    }
}

fn near(one: Position, other: Position) -> bool {
    one.screen == other.screen
        && (one.x - other.x).abs() <= TOLERANCE
        && (one.y - other.y).abs() <= TOLERANCE
}

#[cfg(test)]
#[path = "own_movement_tests.rs"]
mod tests;
