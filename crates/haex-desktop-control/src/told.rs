//! Tells the movements of the user from those of the agent, on systems that say who made each of them.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::ends::Ends;

/// A hand on the desk moves the mouse a little without meaning to. In the units of the system, if it does not say otherwise.
const TOLERANCE: i32 = 3;
/// How long the pointer may be elsewhere than the last report said before that counts as a movement of the user.
const UNTOLD: Duration = Duration::from_millis(100);

pub(crate) struct Told {
    pub(crate) ends: Ends,
    tolerance: i32,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Where the last movement of the agent went, once the system has told of it.
    arrived: Option<(i32, i32)>,
    /// Where the agent's movement goes that the system has not told of yet.
    sent: Option<(i32, i32)>,
    /// Where the pointer was last known to rest.
    rest: Option<(i32, i32)>,
    /// Since when it is elsewhere without a report.
    elsewhere: Option<Instant>,
}

impl Default for Told {
    fn default() -> Self {
        Self::new(TOLERANCE)
    }
}

impl Told {
    pub(crate) fn new(tolerance: i32) -> Self {
        Self {
            ends: Ends::default(),
            tolerance,
            state: Mutex::default(),
        }
    }

    fn near(&self, one: (i32, i32), other: (i32, i32)) -> bool {
        (one.0 - other.0).abs() <= self.tolerance && (one.1 - other.1).abs() <= self.tolerance
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Before a movement is sent: until the system tells of it, nobody knows where the pointer is. Returns where it rested.
    pub(crate) fn sent(&self, to: (i32, i32)) -> Option<(i32, i32)> {
        let mut state = self.state();
        state.arrived = None;
        state.sent = Some(to);
        state.rest
    }

    /// The movement was not sent after all. Whoever goes there now is the user, and so is whoever got there meanwhile
    /// from where the pointer rested before.
    pub(crate) fn not_sent(&self, before: Option<(i32, i32)>) {
        let users = {
            let mut state = self.state();
            let users = state.sent.take().is_none() && before.is_some() && before != state.rest;
            if users {
                state.arrived = None;
            }
            users
        };
        if users {
            self.ends.user_moved();
        }
    }

    /// Where the agent's last movement arrived.
    pub(crate) fn pointer(&self) -> Option<(i32, i32)> {
        self.state().arrived
    }

    /// The system tells of a movement and whether this library made it.
    pub(crate) fn moved(&self, to: (i32, i32), own: bool) {
        let users = {
            let mut state = self.state();
            state.elsewhere = None;
            if own {
                state.arrived = Some(to);
                // A report may come late, when the next movement is on its way already.
                state.sent = state.sent.filter(|sent| !self.near(*sent, to));
                state.rest = Some(to);
                false
            } else {
                let users = state.rest.is_some_and(|rest| !self.near(rest, to));
                if users || state.rest.is_none() {
                    state.rest = Some(to);
                    state.arrived = None;
                }
                users
            }
        };
        if users {
            self.ends.user_moved();
        }
    }

    /// A system may stop telling without a word: Windows takes a hook away that was slow and tells it nothing of windows with
    /// higher rights, macOS switches a tap off. So the place of the pointer is compared now and then. True if it moved and nothing
    /// was told: whoever listens may be gone. The first place it is given is where the pointer rests.
    pub(crate) fn seen(&self, now: Instant, at: (i32, i32)) -> bool {
        let users = {
            let mut state = self.state();
            // Where the agent sent it, or right beside it if it was not there before.
            let there = |to| to == at || self.near(to, at) && state.rest != Some(at);
            if state.sent.is_some_and(there) {
                *state = State {
                    arrived: Some(at),
                    rest: Some(at),
                    ..State::default()
                };
                return true;
            }
            if state.rest.is_none_or(|rest| self.near(rest, at)) {
                state.rest.get_or_insert(at);
                state.elsewhere = None;
                return false;
            }
            let since = *state.elsewhere.get_or_insert(now);
            let users = now.duration_since(since) >= UNTOLD;
            if users {
                *state = State {
                    rest: Some(at),
                    ..State::default()
                };
            }
            users
        };
        if users {
            self.ends.user_moved();
        }
        users
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the user was noticed.
    fn after(what: impl FnOnce(&Told)) -> bool {
        let watch = Told::default();
        watch.moved((100, 100), true);
        what(&watch);
        // What the user did takes the pointer away from the agent.
        watch.pointer().is_none()
    }

    #[test]
    fn a_movement_is_the_agents_only_if_it_made_it() {
        assert!(!after(|watch| watch.moved((500, 500), true)));
        assert!(after(|watch| watch.moved((500, 500), false)));
        assert!(
            !after(|watch| watch.moved((102, 99), false)),
            "a shaking desk"
        );
        let slowly = |watch: &Told| (1..6).for_each(|x| watch.moved((100 + x, 100), false));
        assert!(after(slowly));
    }

    #[test]
    fn a_pointer_that_is_elsewhere_for_a_while_was_moved_by_the_user() {
        let now = Instant::now();
        assert!(!after(|watch| assert!(!watch.seen(now, (500, 500)))));
        assert!(after(|watch| {
            watch.seen(now, (500, 500));
            assert!(watch.seen(now + UNTOLD, (510, 500)));
        }));
        assert!(!after(|watch| {
            watch.seen(now, (500, 500));
            watch.moved((500, 500), true);
            watch.seen(now + UNTOLD, (500, 500));
        }));
    }

    #[test]
    fn the_first_movement_of_the_user_is_noticed() {
        let watch = Told::default();
        let now = Instant::now();
        assert!(!watch.seen(now, (100, 100)));
        // It went on before anything told of it.
        assert!(!watch.seen(now, (500, 500)));
        assert!(watch.seen(now + UNTOLD, (500, 500)));
    }

    #[test]
    fn a_movement_of_the_agent_is_known_without_the_hook() {
        let now = Instant::now();
        let watch = Told::default();
        watch.moved((100, 100), true);
        watch.sent((500, 500));
        assert!(!watch.seen(now, (100, 100)), "not there yet");
        assert_eq!(watch.pointer(), None);
        assert!(watch.seen(now + UNTOLD, (500, 500)), "the hook is gone");
        assert_eq!(watch.pointer(), Some((500, 500)));
        // Once it is there, only the user can move it on.
        assert!(!watch.seen(now + UNTOLD, (600, 500)));
        assert!(watch.seen(now + 2 * UNTOLD, (600, 500)));
        assert_eq!(watch.pointer(), None);
    }

    #[test]
    fn a_late_report_says_nothing_about_the_next_movement() {
        let now = Instant::now();
        assert!(!after(|watch| {
            watch.sent((300, 300));
            watch.sent((500, 500));
            watch.moved((300, 300), true);
            // Nothing tells of the second one.
            watch.seen(now, (500, 500));
            watch.seen(now + UNTOLD, (500, 500));
        }));
    }

    #[test]
    fn a_movement_that_was_not_sent_is_not_the_agents() {
        let now = Instant::now();
        let watch = Told::default();
        watch.moved((100, 100), true);
        let before = watch.sent((500, 500));
        watch.not_sent(before);
        assert!(!watch.seen(now, (500, 500)));
        assert!(watch.seen(now + UNTOLD, (500, 500)));
        assert_eq!(watch.pointer(), None);
    }

    #[test]
    fn a_user_who_went_there_before_the_sending_failed_is_noticed() {
        assert!(after(|watch| {
            let before = watch.sent((500, 500));
            assert!(watch.seen(Instant::now(), (500, 500)));
            assert!(watch.pointer().is_some(), "taken for the agent");
            watch.not_sent(before);
        }));
        let stays = |watch: &Told| {
            let before = watch.sent((100, 100));
            assert!(watch.seen(Instant::now(), (100, 100)));
            watch.not_sent(before);
        };
        assert!(!after(stays), "it never moved");
    }

    #[test]
    fn a_pointer_right_beside_its_goal_has_arrived_only_if_it_moved() {
        let now = Instant::now();
        let watch = Told::default();
        watch.moved((100, 100), true);
        watch.sent((500, 500));
        assert!(watch.seen(now, (501, 500)));
        assert_eq!(watch.pointer(), Some((501, 500)));
        watch.sent((503, 500));
        assert!(!watch.seen(now, (501, 500)), "where it was before");
        assert_eq!(watch.pointer(), None);
    }
}
