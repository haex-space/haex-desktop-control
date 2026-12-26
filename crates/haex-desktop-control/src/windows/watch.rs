//! Hears every movement of the pointer and the lock of the screen, on a thread that does nothing else: Windows holds up the
//! mouse until a hook has answered.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use super::sys;
use crate::ends::Ends;
use crate::error::Error;

/// While an element is operated, and no longer than this, the mouse of other programs is held back.
const OPERATED: Duration = Duration::from_secs(4);
/// What an element does with the mouse comes this much later at most.
const LATE: Duration = Duration::from_millis(100);
/// A hand on the desk moves the mouse a little without meaning to, in pixels.
const TOLERANCE: i32 = 3;
/// How long the pointer may be elsewhere than the last report said before that counts as a movement of the user.
const UNTOLD: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Watch {
    pub(super) ends: Ends,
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
    /// Until when the mouse of other programs is held back.
    operated: Option<Instant>,
    /// Whether it was.
    held_back: bool,
    /// The buttons whose press was held back. Of these the release is too, and of no others: they would stay down.
    buttons: Vec<u32>,
}

/// What another program does with the mouse, and with which button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Foreign {
    Down(u32),
    Up(u32),
    Other,
}

/// An element is being operated. Windows presses some of them by moving the pointer there and clicking, whatever is there by
/// then: that must not happen without the checks of a click.
pub(super) struct Operating(Arc<Watch>);

impl Operating {
    /// The time counts from here, right before the element is pressed.
    pub(super) fn go(&self) {
        self.0.state().operated = Some(Instant::now() + OPERATED);
    }

    /// Whether the mouse was held back, so that the element may have done only a part or nothing.
    pub(super) fn wanted_mouse(&self) -> bool {
        self.0.state().held_back
    }
}

impl Drop for Operating {
    fn drop(&mut self) {
        self.0.state().operated = Some(Instant::now() + LATE);
    }
}

fn near(one: (i32, i32), other: (i32, i32)) -> bool {
    (one.0 - other.0).abs() <= TOLERANCE && (one.1 - other.1).abs() <= TOLERANCE
}

impl Watch {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Before a movement is sent: until the system tells of it, nobody knows where the pointer is. Returns where it rested.
    pub(super) fn sent(&self, to: (i32, i32)) -> Option<(i32, i32)> {
        let mut state = self.state();
        state.arrived = None;
        state.sent = Some(to);
        state.rest
    }

    /// The movement was not sent after all. Whoever goes there now is the user, and so is whoever got there meanwhile
    /// from where the pointer rested before.
    pub(super) fn not_sent(&self, before: Option<(i32, i32)>) {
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
    pub(super) fn pointer(&self) -> Option<(i32, i32)> {
        self.state().arrived
    }

    /// Before an element is operated by its own interface.
    pub(super) fn operating(self: &Arc<Self>) -> Operating {
        let mut state = self.state();
        state.operated = Some(Instant::now() + OPERATED);
        state.held_back = false;
        drop(state);
        Operating(self.clone())
    }

    /// The system tells of something another program does with the mouse. True if that must not happen now.
    pub(super) fn holds_back(&self, what: Foreign) -> bool {
        let mut state = self.state();
        if let Foreign::Up(button) = what {
            let at = state.buttons.iter().position(|down| *down == button);
            return at.map(|at| state.buttons.remove(at)).is_some();
        }
        let now = state.operated.is_some_and(|end| Instant::now() < end);
        if let Foreign::Down(button) = what
            && now
        {
            state.buttons.push(button);
        }
        state.held_back |= now;
        now
    }

    /// The system tells of a movement and whether this library made it.
    pub(super) fn moved(&self, to: (i32, i32), own: bool) {
        let users = {
            let mut state = self.state();
            state.elsewhere = None;
            if own {
                state.arrived = Some(to);
                state.sent = None;
                state.rest = Some(to);
                false
            } else {
                let users = state.rest.is_some_and(|rest| !near(rest, to));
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

    /// Windows takes a hook away that was slow, without a word, and tells it nothing of windows with higher rights. So the
    /// place of the pointer is compared now and then. True if it moved and the hook told nothing: it may be gone.
    pub(super) fn seen(&self, now: Instant, at: (i32, i32)) -> bool {
        let users = {
            let mut state = self.state();
            // Where the agent sent it, or right beside it if it was not there before.
            let there = |to| to == at || near(to, at) && state.rest != Some(at);
            if state.sent.is_some_and(there) {
                *state = State {
                    arrived: Some(at),
                    rest: Some(at),
                    operated: state.operated,
                    held_back: state.held_back,
                    buttons: std::mem::take(&mut state.buttons),
                    ..State::default()
                };
                return true;
            }
            if state.rest.is_none_or(|rest| near(rest, at)) {
                state.rest.get_or_insert(at);
                state.elsewhere = None;
                return false;
            }
            let since = *state.elsewhere.get_or_insert(now);
            let users = now.duration_since(since) >= UNTOLD;
            if users {
                *state = State {
                    rest: Some(at),
                    operated: state.operated,
                    held_back: state.held_back,
                    buttons: std::mem::take(&mut state.buttons),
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

thread_local! {
    /// The hook has no other way to its watch. Windows calls it on the thread that installed it.
    static HERE: RefCell<Option<Arc<Watch>>> = const { RefCell::new(None) };
}

/// What the system calls on this thread goes to its watch.
pub(super) fn here<T>(what: impl FnOnce(&Watch) -> T) -> Option<T> {
    let watch = HERE.with(|here| here.borrow().clone());
    watch.map(|watch| what(&watch))
}

/// Dropping it ends the thread.
pub(super) struct Watcher {
    pub(super) watch: Arc<Watch>,
    thread: u32,
}

impl Watcher {
    pub(super) fn start() -> Result<Self, Error> {
        let watch = Arc::new(Watch::default());
        let (tell, told) = mpsc::channel();
        let own = watch.clone();
        std::thread::Builder::new()
            .name("haex-desktop-watch".into())
            .spawn(move || {
                HERE.with(|here| *here.borrow_mut() = Some(own.clone()));
                let ears = match sys::Ears::open() {
                    Ok(ears) => ears,
                    Err(error) => return drop(tell.send(Err(error))),
                };
                // Registered before, so that a lock that comes meanwhile is not missed.
                own.ends.locked(sys::is_locked());
                if tell.send(Ok(sys::this_thread())).is_ok() {
                    ears.listen();
                }
                // Whoever has the access hears nothing any more from here on.
                own.ends.sharing_ended();
            })
            .map_err(Error::system)?;
        let thread = told
            .recv()
            .map_err(|_| Error::system("the thread that watches the user ended"))??;
        Ok(Self { watch, thread })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        sys::end_thread(self.thread);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the user was noticed.
    fn after(what: impl FnOnce(&Watch)) -> bool {
        let watch = Watch::default();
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
        let slowly = |watch: &Watch| (1..6).for_each(|x| watch.moved((100 + x, 100), false));
        assert!(after(slowly));
    }

    #[test]
    fn the_mouse_of_programs_is_held_back_while_an_element_is_operated() {
        let watch = Arc::new(Watch::default());
        assert!(!watch.holds_back(Foreign::Down(1)));
        let operating = watch.operating();
        assert!(!operating.wanted_mouse());
        assert!(!watch.holds_back(Foreign::Up(1)), "it was pressed before");
        assert!(!operating.wanted_mouse());
        assert!(watch.holds_back(Foreign::Other));
        assert!(operating.wanted_mouse());
        assert!(watch.holds_back(Foreign::Down(1)));
        drop(operating);
        assert!(watch.holds_back(Foreign::Other), "it may come late");
        std::thread::sleep(LATE);
        assert!(!watch.holds_back(Foreign::Other));
        assert!(watch.holds_back(Foreign::Up(1)), "nobody pressed it");
        assert!(!watch.holds_back(Foreign::Up(1)));
        assert!(!watch.operating().wanted_mouse(), "that was the one before");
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
    fn a_movement_of_the_agent_is_known_without_the_hook() {
        let now = Instant::now();
        let watch = Watch::default();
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
    fn a_movement_that_was_not_sent_is_not_the_agents() {
        let now = Instant::now();
        let watch = Watch::default();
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
        let stays = |watch: &Watch| {
            let before = watch.sent((100, 100));
            assert!(watch.seen(Instant::now(), (100, 100)));
            watch.not_sent(before);
        };
        assert!(!after(stays), "it never moved");
    }

    #[test]
    fn a_pointer_right_beside_its_goal_has_arrived_only_if_it_moved() {
        let now = Instant::now();
        let watch = Watch::default();
        watch.moved((100, 100), true);
        watch.sent((500, 500));
        assert!(watch.seen(now, (501, 500)));
        assert_eq!(watch.pointer(), Some((501, 500)));
        watch.sent((503, 500));
        assert!(!watch.seen(now, (501, 500)), "where it was before");
        assert_eq!(watch.pointer(), None);
    }
}
