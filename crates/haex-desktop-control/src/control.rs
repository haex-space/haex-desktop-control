//! Whether a session may act. Changed from any thread, read before every single input.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use tokio::sync::{Notify, broadcast};

use crate::error::Error;
use crate::lock::DeviceLock;
use crate::types::Event;

const RUNNING: u64 = 0;
const PAUSED: u64 = 1;
const ENDED: u64 = 2;
/// The state is in the lowest two bits, above them the number of pauses so far. So a resume can tell that a new pause came
/// while it was at work.
const STATE: u64 = 0b11;
const ONE_PAUSE: u64 = 0b100;

/// Whether a session may act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum SessionState {
    Running,
    Paused,
    Ended,
}

/// The time from one pause to the next.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Turn(u64);

pub(crate) struct Control {
    word: AtomicU64,
    changed: Notify,
    screen_lost: AtomicBool,
    /// Told once per pause: a hand on the mouse moves the pointer a hundred times a second.
    movement_told: AtomicBool,
    events: broadcast::Sender<Event>,
    /// Gone once the session has ended and nothing is held any more.
    lock: Mutex<Option<DeviceLock>>,
}

impl Control {
    pub(crate) fn new(lock: DeviceLock) -> Self {
        Self {
            word: AtomicU64::new(RUNNING),
            changed: Notify::new(),
            screen_lost: AtomicBool::new(false),
            movement_told: AtomicBool::new(false),
            events: broadcast::channel(32).0,
            lock: Mutex::new(Some(lock)),
        }
    }

    pub(crate) fn state(&self) -> SessionState {
        match self.word.load(Ordering::SeqCst) & STATE {
            RUNNING => SessionState::Running,
            PAUSED => SessionState::Paused,
            _ => SessionState::Ended,
        }
    }

    /// Begins a series or a look. It ends with the next pause, even if that is over before anyone noticed it.
    pub(crate) fn turn(&self) -> Turn {
        Turn(self.word.load(Ordering::SeqCst))
    }

    /// Asked before every input.
    pub(crate) fn may_act(&self, turn: Turn) -> Result<(), Error> {
        let now = self.word.load(Ordering::SeqCst);
        match now & STATE {
            ENDED => Err(Error::Stopped),
            RUNNING if now == turn.0 => Ok(()),
            _ => Err(Error::Paused),
        }
    }

    /// Never waits.
    pub(crate) fn stop(&self) {
        self.word.store(ENDED, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    pub(crate) fn pause(&self) {
        let paused = self
            .word
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |word| {
                (word & STATE != ENDED).then(|| (word & !STATE) + ONE_PAUSE + PAUSED)
            });
        // Already paused, others know. If a resume is at work, it sees the new count and tells them again.
        if !paused.is_ok_and(|before| before & STATE == RUNNING) {
            return;
        }
        self.changed.notify_waiters();
        let lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = lock.as_ref() {
            self.say_state(lock);
        }
    }

    pub(crate) fn user_moved(&self) {
        self.pause();
        if !self.movement_told.swap(true, Ordering::SeqCst) {
            self.tell(Event::UserMoved);
        }
    }

    /// Others are told before the first input follows. If they cannot be told, the session stays paused.
    pub(crate) fn resume(&self) -> Result<(), Error> {
        let before = self.word.load(Ordering::SeqCst);
        match before & STATE {
            RUNNING => return Ok(()),
            ENDED => return Err(Error::Stopped),
            _ => {}
        }
        let lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let lock = lock.as_ref().ok_or(Error::Stopped)?;
        lock.say_running()?;
        self.movement_told.store(false, Ordering::SeqCst);
        let resumed = self.word.compare_exchange(
            before,
            (before & !STATE) + RUNNING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        if resumed.is_err() {
            self.say_state(lock);
            return self.may_act(self.turn());
        }
        Ok(())
    }

    /// After a series, when nothing is on its way to the system any more: a pause counts from here.
    pub(crate) fn settled(&self) {
        let lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = lock.as_ref() {
            self.say_state(lock);
        }
    }

    fn say_state(&self, lock: &DeviceLock) {
        if self.state() == SessionState::Paused
            && let Err(error) = lock.say_paused()
        {
            // Others go on believing that the session runs, which is the safe mistake.
            tracing::warn!(%error, "the pause could not be told to other programs");
        }
    }

    /// Returns as soon as this turn is over by a pause or a stop.
    pub(crate) async fn halted(&self, turn: Turn) -> Error {
        self.until(|| self.may_act(turn).err()).await
    }

    /// Returns as soon as the session has ended.
    pub(crate) async fn ended(&self) {
        self.until(|| (self.state() == SessionState::Ended).then_some(()))
            .await;
    }

    async fn until<T>(&self, reached: impl Fn() -> Option<T>) -> T {
        loop {
            let mut changed = std::pin::pin!(self.changed.notified());
            // Registered before the look, so that no change falls between them.
            changed.as_mut().enable();
            if let Some(reached) = reached() {
                return reached;
            }
            changed.await;
        }
    }

    pub(crate) fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub(crate) fn tell(&self, event: Event) {
        // Nobody listening is no error.
        let _ = self.events.send(event);
    }

    pub(crate) fn lose_screen(&self) {
        self.screen_lost.store(true, Ordering::SeqCst);
    }

    pub(crate) fn has_screen(&self) -> bool {
        !self.screen_lost.load(Ordering::SeqCst)
    }

    /// The last thing a session does: from here on another one may start.
    pub(crate) fn free_device(&self) {
        let lock = self
            .lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(lock) = lock
            && let Err(error) = lock.say_free()
        {
            tracing::warn!(%error, "the end could not be told to other programs");
        }
        self.tell(Event::Stopped);
    }
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
