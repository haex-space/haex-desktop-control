//! A session: the only way to operate a screen.
//!
//! The screen lives on a thread of its own with a runtime of its own. So a program that hangs cannot keep a stop from working,
//! and a caller needs no particular runtime.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, oneshot};

use crate::allowed;
use crate::backend::{Reports, Screen};
use crate::caller::{self, Caller, Gone};
use crate::control::{Control, SessionState};
use crate::error::Error;
use crate::lock::{self, DeviceLock, HoldCheck};
use crate::series::Hands;
use crate::types::{
    Abilities, Element, Event, Failure, Look, LookResult, PictureId, Report, ScreenInfo, Step,
    WindowId,
};

/// A caller that gives no sign of life for this long loses the screen.
const PATIENCE: Duration = Duration::from_secs(5);

/// How a session runs.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    directory: Option<PathBuf>,
    pub(crate) patience: Duration,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            directory: None,
            patience: PATIENCE,
        }
    }
}

impl SessionOptions {
    /// Keeps the lock of the device in this directory, so that tests do not get in each other's way.
    #[cfg(feature = "stand-in")]
    pub fn in_directory(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: Some(directory.into()),
            ..Self::default()
        }
    }
}

/// A session that did not start. The screen comes back, because asking the user for it again is a nuisance.
#[derive(thiserror::Error)]
#[error("{error}")]
pub struct NotStarted {
    /// Why.
    #[source]
    pub error: Error,
    /// The access that was handed in, unless its sharing has ended or the system could not even start a thread.
    pub screen: Option<Box<dyn Screen>>,
}

impl std::fmt::Debug for NotStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotStarted")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

enum Command {
    Look(Look, oneshot::Sender<Result<LookResult, Error>>),
    Elements(
        Option<WindowId>,
        oneshot::Sender<Result<Vec<Element>, Error>>,
    ),
    Run(Vec<Step>, Option<PictureId>, Caller<Report>),
}

/// The one session of this device.
///
/// Dropping it stops it without waiting. A program that is about to exit calls [`end`](Self::end) instead, so that what is held
/// is released before.
pub struct Session {
    control: Arc<Control>,
    commands: mpsc::UnboundedSender<Command>,
    screen: Option<oneshot::Receiver<Option<Box<dyn Screen>>>>,
    abilities: Abilities,
    screens: Vec<ScreenInfo>,
}

impl Session {
    /// Starts the one session of this device.
    pub async fn start(
        screen: Box<dyn Screen>,
        options: SessionOptions,
    ) -> Result<Self, NotStarted> {
        let abilities = screen.abilities();
        let screens = screen.screens();
        let (commands, received) = mpsc::unbounded_channel();
        let (started, start) = oneshot::channel();
        let (give_back, returned) = oneshot::channel();
        std::thread::Builder::new()
            .name("haex-desktop-control".into())
            .spawn(move || work(screen, options, received, started, give_back))
            .map_err(|error| NotStarted {
                error: Error::system(error),
                screen: None,
            })?;
        let control = start.await.unwrap_or_else(|_| {
            Err(NotStarted {
                error: Error::system("the session's thread ended"),
                screen: None,
            })
        })?;
        Ok(Self {
            control,
            commands,
            screen: Some(returned),
            abilities,
            screens,
        })
    }

    /// What works in this session.
    pub fn abilities(&self) -> Abilities {
        self.abilities
    }

    /// The screens, the main one first.
    pub fn screens(&self) -> &[ScreenInfo] {
        &self.screens
    }

    /// Looks at the screen. The picture that comes back is from now on the one positions belong to.
    pub async fn look(&self, options: Look) -> Result<LookResult, Error> {
        self.ask(|answer| Command::Look(options, answer)).await
    }

    /// The elements of a window, or all windows, each as an element with the role `window`, and what is in the front one.
    pub async fn elements(&self, window: Option<WindowId>) -> Result<Vec<Element>, Error> {
        self.ask(|answer| Command::Elements(window, answer)).await
    }

    async fn ask<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T, Error>>) -> Command,
    ) -> Result<T, Error> {
        let (answer, answered) = oneshot::channel();
        // Both fail only when the worker is gone, and it goes only when the session has ended.
        self.commands
            .send(command(answer))
            .map_err(|_| Error::Stopped)?;
        answered.await.unwrap_or(Err(Error::Stopped))
    }

    /// Does the steps one after the other, up to the first that fails.
    ///
    /// Steps with a position need the picture the position was read from, and it must be the last one. Dropping the future
    /// ends the series and releases what it holds.
    pub async fn run(&self, steps: &[Step], picture: Option<PictureId>) -> Report {
        if let Some(report) = allowed::refused(steps, self.abilities, self.state()) {
            return report;
        }
        let (caller, waiting) = caller::call();
        let sent = self
            .commands
            .send(Command::Run(steps.to_vec(), picture, caller));
        let report = match sent {
            Ok(()) => waiting.answer().await,
            Err(_) => None,
        };
        report.unwrap_or_else(|| ended_early(0, Error::Stopped))
    }

    /// Lets nothing through until [`resume`](Self::resume). A running series fails with `paused`.
    ///
    /// To make the session wait while the user is asked something, in this program or another, take a
    /// [`DeviceHold`](crate::DeviceHold) instead.
    pub fn pause(&self) {
        self.control.pause();
    }

    /// Goes on after a pause. On an error the session stays as it is.
    pub fn resume(&self) -> Result<(), Error> {
        self.control.resume()
    }

    /// Ends the session, from any thread, without waiting. No input follows; what is held is released.
    pub fn stop(&self) {
        self.control.stop();
    }

    /// Stops the session from elsewhere, for example a button, without sharing the session itself.
    pub fn stopper(&self) -> Stopper {
        Stopper(self.control.clone())
    }

    /// Whether the session runs. A [`DeviceHold`](crate::DeviceHold) does not change it.
    pub fn state(&self) -> SessionState {
        self.control.state()
    }

    /// What happens from now on. Something that happened before is only in [`state`](Self::state).
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.control.events()
    }

    /// Ends the session and gives back the access for the next one, unless the system took it away.
    pub async fn end(mut self) -> Option<Box<dyn Screen>> {
        self.stop();
        self.screen.take()?.await.ok().flatten()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.control.stop();
    }
}

/// Stops or pauses a session without owning it.
#[derive(Clone)]
pub struct Stopper(Arc<Control>);

impl Stopper {
    /// [`Session::stop`].
    pub fn stop(&self) {
        self.0.stop();
    }

    /// [`Session::pause`].
    pub fn pause(&self) {
        self.0.pause();
    }
}

/// Without a word of the system that everything got through, the last step is not known to be done.
fn confirmed(report: Report, released: Result<(), Error>) -> Report {
    match released {
        Err(error) if report.failed.is_none() => ended_early(report.done.saturating_sub(1), error),
        _ => report,
    }
}

fn ended_early(step: usize, error: Error) -> Report {
    Report {
        done: step,
        failed: Some(Failure { step, error }),
        changed: None,
    }
}

type Started = oneshot::Sender<Result<Arc<Control>, NotStarted>>;

fn work(
    mut screen: Box<dyn Screen>,
    options: SessionOptions,
    commands: mpsc::UnboundedReceiver<Command>,
    started: Started,
    give_back: oneshot::Sender<Option<Box<dyn Screen>>>,
) {
    let begin = || {
        let directory = options
            .directory
            .clone()
            .map_or_else(lock::runtime_directory, Ok)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(Error::system)?;
        let control = Control::new(DeviceLock::take(&directory)?);
        Ok((runtime, control, HoldCheck::new(&directory)?))
    };
    let (runtime, control, hold) = match begin() {
        Ok((runtime, control, hold)) => (runtime, Arc::new(control), hold),
        Err(error) => {
            let _ = started.send(Err(NotStarted {
                error,
                screen: Some(screen),
            }));
            return;
        }
    };
    screen.report_to(Reports(control.clone()));
    if !control.has_screen() {
        // It ended while no session was there to hear it.
        control.free_device();
        let _ = started.send(Err(NotStarted {
            error: Error::system("the sharing of the screen has ended"),
            screen: None,
        }));
        return;
    }
    // Whatever happens below, even a panic, the session counts as ended and the device becomes free.
    let _end = End(control.clone());
    if started.send(Ok(control.clone())).is_err() {
        // Whoever started it is gone already.
        control.stop();
    }
    let mut hands = Hands::new(screen, control.clone(), hold);
    runtime.block_on(serve(&mut hands, commands, &control, options.patience));
    // What went wrong is with the control already.
    let _ = runtime.block_on(hands.release_all());
    // The next session types into the same desktop.
    runtime.block_on(hands.text_settled());
    let screen = control.has_screen().then(|| hands.into_screen());
    control.free_device();
    let _ = give_back.send(screen);
}

struct End(Arc<Control>);

impl Drop for End {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.stop();
            self.0.leave_unreleased();
            self.0.free_device();
        }
    }
}

async fn serve(
    hands: &mut Hands,
    mut commands: mpsc::UnboundedReceiver<Command>,
    control: &Control,
    patience: Duration,
) {
    loop {
        let command = tokio::select! {
            biased;
            () = control.ended() => return,
            command = commands.recv() => command,
        };
        match command {
            // The session was dropped.
            None => return,
            Some(Command::Look(options, mut answer)) => {
                let turn = hands.begin_turn();
                let result = tokio::select! {
                    biased;
                    halted = control.halted(turn) => Err(halted),
                    // Nobody waits any more, and the next command must not wait for a system that hangs.
                    () = answer.closed() => continue,
                    result = hands.look(options) => result,
                };
                if answer.send(result).is_err() {
                    hands.forget_picture();
                }
            }
            Some(Command::Elements(window, mut answer)) => {
                let turn = hands.begin_turn();
                let result = tokio::select! {
                    biased;
                    halted = control.halted(turn) => Err(halted),
                    () = answer.closed() => continue,
                    result = hands.elements(window) => result,
                };
                let _ = answer.send(result);
            }
            Some(Command::Run(steps, picture, mut caller)) => {
                control.at_work();
                let result = tokio::select! {
                    biased;
                    gone = caller.gone(patience) => Err(gone),
                    report = hands.run(&steps, picture) => Ok(report),
                };
                // Before the answer: whoever reads it may rely on nothing being held.
                let released = hands.release_all().await;
                control.settled();
                match result {
                    Ok(report) => caller.answer(confirmed(report, released)),
                    Err(Gone::Dropped) => {}
                    Err(Gone::Silent) => {
                        tracing::warn!("the caller gave no sign of life, the session ends");
                        control.stop();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
