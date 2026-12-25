//! One session per device, also between programs.
//!
//! Three files in the user's runtime directory. One is locked while a session lives, so that a crash frees it. One says
//! whether the session runs or is paused; it is separate because Windows lets nobody read a locked file. One is locked by
//! everybody who wants the session to wait.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::error::Error;

const LOCK: &str = "haex-desktop-control.lock";
const STATE: &str = "haex-desktop-control.state";
const HOLD: &str = "haex-desktop-control.hold";

/// Whether an agent operates this device, whichever program started it.
///
/// The times are there because what the agent sent last is still on its way to a window for a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    /// No session.
    Free {
        /// How long ago the last one released everything it held. `None` if there was none, or if it crashed or could not release
        /// everything: a key may still be down then.
        since: Option<Duration>,
    },
    /// A session runs, or is paused but has not let go of everything yet. Any click or key may be the agent's.
    Running,
    /// A session is paused.
    Paused {
        /// How long ago the system took the last input, or the pause came, whichever was later.
        since: Duration,
    },
}

/// Whether an agent operates this device. For programs that do not own the session.
///
/// Treat an error like [`DeviceState::Running`].
pub fn device_state() -> Result<DeviceState, Error> {
    read_state(&runtime_directory()?)
}

/// [`device_state`] of a test that keeps its lock in a directory of its own.
#[cfg(feature = "stand-in")]
pub fn device_state_in(directory: &Path) -> Result<DeviceState, Error> {
    read_state(directory)
}

fn read_state(directory: &Path) -> Result<DeviceState, Error> {
    let file = match File::open(directory.join(LOCK)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DeviceState::Free { since: None });
        }
        Err(error) => return Err(Error::system(error)),
    };
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            let since = time_since(directory, "free ");
            return Ok(DeviceState::Free { since });
        }
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(error)) => return Err(Error::system(error)),
    }
    // Whatever is not clearly a pause counts as running.
    let paused = time_since(directory, "paused ");
    Ok(paused.map_or(DeviceState::Running, |since| DeviceState::Paused { since }))
}

/// How long ago this was written, if it is what was written last.
fn time_since(directory: &Path, state: &str) -> Option<Duration> {
    let written = fs::read_to_string(directory.join(STATE)).ok()?;
    let millis = written.strip_prefix(state)?.strip_suffix('\n')?;
    let at = UNIX_EPOCH.checked_add(Duration::from_millis(millis.parse().ok()?))?;
    Some(SystemTime::now().duration_since(at).unwrap_or_default())
}

/// Makes every session on this device wait, whichever program it belongs to, until this is dropped. A crash frees it too.
///
/// For the time in which the user is asked something: the agent must neither answer nor cover the question. Several can be held at
/// once, and the session waits for the last. Only what is held down at that moment is still released. No [`resume`](crate::Session::resume) is needed afterwards.
#[derive(Debug)]
pub struct DeviceHold {
    locked: File,
    taken: Instant,
}

impl DeviceHold {
    /// Holds the device.
    pub fn take() -> Result<Self, Error> {
        Self::take_in_directory(&runtime_directory()?)
    }

    /// [`take`](Self::take) of a test that keeps its lock in a directory of its own.
    #[cfg(feature = "stand-in")]
    pub fn take_in(directory: &Path) -> Result<Self, Error> {
        Self::take_in_directory(directory)
    }

    fn take_in_directory(directory: &Path) -> Result<Self, Error> {
        let file = open(directory, HOLD)?;
        // Waits at most for a session that looks whether somebody holds the device.
        file.lock_shared().map_err(Error::system)?;
        Ok(Self {
            locked: file,
            taken: Instant::now(),
        })
    }

    /// For how long. One input that was allowed just before can still be sent and arrive, so give it a moment before an answer
    /// counts. Taking the hold does not wait for it, because a system that hangs would then hold up the question.
    pub fn held_for(&self) -> Duration {
        self.taken.elapsed()
    }
}

/// Closing the file is not enough: a process that this program is just starting has a copy of it for a moment, and with it
/// the lock.
impl Drop for DeviceHold {
    fn drop(&mut self) {
        let _ = self.locked.unlock();
    }
}

/// Looks whether somebody holds the device.
///
/// Two threads that ask at once would take each other for a hold.
pub(crate) struct HoldCheck(Mutex<File>);

impl HoldCheck {
    pub(crate) fn new(directory: &Path) -> Result<Self, Error> {
        open(directory, HOLD).map(Mutex::new).map(Self)
    }

    /// Whatever goes wrong counts as held.
    pub(crate) fn is_held(&self) -> bool {
        let file = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        file.try_lock().is_err() || file.unlock().is_err()
    }
}

fn open(directory: &Path, name: &str) -> Result<File, Error> {
    fs::create_dir_all(directory).map_err(Error::system)?;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join(name))
        .map_err(Error::system)
}

/// Held as long as the session lives.
pub(crate) struct DeviceLock {
    directory: PathBuf,
    locked: File,
}

/// As with [`DeviceHold`].
impl Drop for DeviceLock {
    fn drop(&mut self) {
        let _ = self.locked.unlock();
    }
}

impl DeviceLock {
    pub(crate) fn take(directory: &Path) -> Result<Self, Error> {
        let file = open(directory, LOCK)?;
        // Someone who only reads the state holds the file for a moment, which must not look like a session.
        for attempt in 0.. {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if attempt < 10 => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryLockError::WouldBlock) => return Err(Error::Busy),
                Err(TryLockError::Error(error)) => return Err(Error::system(error)),
            }
        }
        let lock = Self {
            directory: directory.to_owned(),
            locked: file,
        };
        lock.say_running()?;
        Ok(lock)
    }

    pub(crate) fn say_running(&self) -> Result<(), Error> {
        self.say("running\n")
    }

    pub(crate) fn say_paused(&self) -> Result<(), Error> {
        self.say_with_time("paused")
    }

    /// Said before the lock goes, by a session that holds nothing any more.
    pub(crate) fn say_free(&self) -> Result<(), Error> {
        self.say_with_time("free")
    }

    fn say_with_time(&self, state: &str) -> Result<(), Error> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        self.say(&format!("{state} {}\n", now.as_millis()))
    }

    fn say(&self, state: &str) -> Result<(), Error> {
        fs::write(self.directory.join(STATE), state).map_err(Error::system)
    }
}

/// A directory that is the same for every program of this user.
#[cfg(target_os = "linux")]
pub(crate) fn runtime_directory() -> Result<PathBuf, Error> {
    use std::os::unix::fs::MetadataExt;

    if let Some(directory) = std::env::var_os("XDG_RUNTIME_DIR").filter(|path| !path.is_empty()) {
        return Ok(directory.into());
    }
    let user = fs::metadata("/proc/self").map_err(Error::system)?.uid();
    let directory = PathBuf::from(format!("/run/user/{user}"));
    if directory.is_dir() {
        Ok(directory)
    } else {
        Err(Error::system("the user has no runtime directory"))
    }
}

/// A directory that is the same for every program of this user. `TMPDIR` is not: shells and sandboxes change it.
#[cfg(not(target_os = "linux"))]
pub(crate) fn runtime_directory() -> Result<PathBuf, Error> {
    let (variable, below) = if cfg!(windows) {
        ("LOCALAPPDATA", "haex-desktop-control")
    } else {
        ("HOME", "Library/Caches/haex-desktop-control")
    };
    std::env::var_os(variable)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(below))
        .ok_or_else(|| Error::system(format!("{variable} is not set")))
}

#[cfg(test)]
#[path = "lock_tests.rs"]
mod tests;
