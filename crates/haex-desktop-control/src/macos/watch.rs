//! Hears every movement of the pointer and looks whether the screen is locked, on a thread that does nothing else.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use super::sys;
use crate::error::Error;
use crate::told::Told;

/// How often the lock and the place of the pointer are asked for.
const COMPARE: Duration = Duration::from_millis(50);
/// A hand on the desk moves the mouse a little without meaning to: 3 points.
const TOLERANCE: i32 = 3 * sys::UNITS;
/// So many times in a row the system may switch the tap off before it counts as taken away.
const OFF: u32 = 20;

/// The signs of all accesses in this program: every tap hears each of them, so none may stand for another.
static SIGNS: AtomicU32 = AtomicU32::new(0);

pub(super) struct Watch {
    pub(super) told: Told,
    /// The last own sign that was sent, and the last that was heard.
    sent: AtomicU32,
    seen: AtomicU32,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            told: Told::new(TOLERANCE),
            sent: AtomicU32::new(0),
            seen: AtomicU32::new(0),
        }
    }
}

impl Watch {
    /// The number of a sign that follows all input sent until now. Never 0, which is none.
    pub(super) fn next_sign(&self) -> u32 {
        // Far more than a session sends, and it fits beside the mark.
        let sign = SIGNS.fetch_add(1, Ordering::SeqCst) % 0x7fff_ffff + 1;
        self.sent.store(sign, Ordering::SeqCst);
        sign
    }

    /// Only for signs of this program. One of another access is either older than the last own one or left out here.
    pub(super) fn sees(&self, sign: u32) {
        if sign <= self.sent.load(Ordering::SeqCst) {
            self.seen.fetch_max(sign, Ordering::SeqCst);
        }
    }

    /// The next one may have come already: a call that was given up sends its sign too.
    pub(super) fn has_seen(&self, sign: u32) -> bool {
        self.seen.load(Ordering::SeqCst) >= sign
    }
}

/// Dropping it ends the thread.
pub(super) struct Watcher {
    pub(super) watch: Arc<Watch>,
    end: Arc<AtomicBool>,
}

impl Watcher {
    pub(super) fn start() -> Result<Self, Error> {
        let watch = Arc::new(Watch::default());
        let end = Arc::new(AtomicBool::new(false));
        let (tell, told) = mpsc::channel();
        let (own, ends) = (watch.clone(), end.clone());
        std::thread::Builder::new()
            .name("haex-desktop-watch".into())
            .spawn(move || {
                let ears = match sys::Ears::open(own.clone()) {
                    Ok(ears) => ears,
                    Err(error) => return drop(tell.send(Err(error))),
                };
                let mut locked = sys::is_locked();
                own.told.ends.locked(locked);
                // So that the first movement of the user is one already.
                if let Ok(at) = sys::pointer() {
                    own.told.seen(Instant::now(), at.units());
                }
                if tell.send(Ok(())).is_err() {
                    return;
                }
                let mut off = 0;
                while !ends.load(Ordering::SeqCst) && off < OFF {
                    ears.listen(COMPARE);
                    let now = sys::is_locked();
                    if now != locked {
                        locked = now;
                        own.told.ends.locked(locked);
                    }
                    if let Ok(at) = sys::pointer() {
                        own.told.seen(Instant::now(), at.units());
                    }
                    off = if ears.are_open() { 0 } else { off + 1 };
                }
                // Whoever has the access hears nothing any more from here on.
                own.told.ends.sharing_ended();
            })
            .map_err(Error::system)?;
        told.recv()
            .map_err(|_| Error::system("the thread that watches the user ended"))??;
        Ok(Self { watch, end })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.end.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_of_another_access_says_nothing() {
        let (one, other) = (Watch::default(), Watch::default());
        let first = one.next_sign();
        let theirs = other.next_sign();
        one.sees(theirs);
        assert!(!one.has_seen(first));
        one.sees(first);
        assert!(one.has_seen(first));
        // Theirs was sent before the next own one, so it does not stand for it.
        let next = one.next_sign();
        one.sees(theirs);
        assert!(!one.has_seen(next));
        one.sees(next);
        assert!(one.has_seen(next) && one.has_seen(first));
    }
}
