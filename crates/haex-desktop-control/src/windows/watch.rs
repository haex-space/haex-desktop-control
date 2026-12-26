//! Hears every movement of the pointer and the lock of the screen, on a thread that does nothing else: Windows holds up the
//! mouse until a hook has answered.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use super::sys;
use crate::error::Error;
use crate::told::Told;

/// While an element is operated, and no longer than this, the mouse of other programs is held back.
const OPERATED: Duration = Duration::from_secs(4);
/// What an element does with the mouse comes this much later at most.
const LATE: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Watch {
    pub(super) told: Told,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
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

impl Watch {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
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
                own.told.ends.locked(sys::is_locked());
                // So that the first movement of the user is one already.
                if let Some(at) = sys::where_is_the_pointer() {
                    own.told.seen(Instant::now(), at);
                }
                if tell.send(Ok(sys::this_thread())).is_ok() {
                    ears.listen();
                }
                // Whoever has the access hears nothing any more from here on.
                own.told.ends.sharing_ended();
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
}
