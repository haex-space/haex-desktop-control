use std::time::Instant;

use super::*;
use crate::lock::{DeviceState, device_state_in};
use crate::stand_in::StandIn;
use crate::types::Key;

struct Desk {
    screen: StandIn,
    directory: tempfile::TempDir,
}

fn desk() -> Desk {
    Desk {
        screen: StandIn::new(),
        directory: tempfile::tempdir().expect("a directory"),
    }
}

impl Desk {
    fn options(&self) -> SessionOptions {
        SessionOptions::in_directory(self.directory.path())
    }

    async fn session(&self) -> Session {
        let started = Session::start(self.screen.screen(), self.options()).await;
        started.expect("the device is free")
    }

    /// Waits until the session has let go of the device.
    async fn free(&self) {
        let begun = Instant::now();
        loop {
            let state = device_state_in(self.directory.path());
            if matches!(state, Ok(DeviceState::Free { since: Some(_) })) {
                return;
            }
            assert!(begun.elapsed() < Duration::from_secs(20), "still {state:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// Long enough that no test sees its end.
fn long_series() -> Vec<Step> {
    let step = Step::Keys {
        keys: vec![Key::Character('x')],
    };
    vec![step; 10_000]
}

/// The system stops answering with a key down, so that a series hangs in the middle.
fn hang_with_a_key_down(screen: &StandIn) {
    screen.after_inputs(1, |screen| screen.hang(true));
}

fn error(report: &Report) -> Option<&'static str> {
    report.failed.as_ref().map(|failed| failed.error.code())
}

#[tokio::test]
async fn the_second_session_is_refused_and_gets_its_screen_back() {
    let desk = desk();
    let first = desk.session().await;
    let refused = Session::start(desk.screen.screen(), desk.options()).await;
    let refused = refused.err().expect("the device is taken");
    assert_eq!(refused.error, Error::Busy);
    let access = first.end().await;
    assert!(access.is_some(), "the access can be used again");
    let screen = refused.screen.expect("the access comes back");
    let second = Session::start(screen, desk.options()).await;
    second.expect("the device is free as soon as end returns");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_from_another_thread_ends_a_long_series() {
    let desk = desk();
    let session = desk.session().await;
    let mut events = session.events();
    let stopper = session.stopper();
    let (stopped, when) = std::sync::mpsc::channel();
    desk.screen.after_inputs(20, move |screen| {
        let screen = screen.clone();
        std::thread::spawn(move || {
            stopper.stop();
            let _ = stopped.send((Instant::now(), screen.inputs().len()));
        });
    });
    let report = session.run(&long_series(), None).await;
    let answered = Instant::now();
    assert_eq!(error(&report), Some("stopped"));
    let (stopped, before) = when.recv().expect("it was stopped");
    // One that was on its way, and the release.
    let after = desk.screen.inputs().len();
    assert!(
        after <= before + 2,
        "{before} inputs at the stop, {after} in the end"
    );
    let delay = answered - stopped;
    assert!(delay < Duration::from_millis(300), "{delay:?}");
    assert!(!desk.screen.holds_anything());
    assert_eq!(events.recv().await, Ok(Event::Stopped));
    assert_eq!(
        error(&session.run(&long_series(), None).await),
        Some("stopped")
    );
    assert_eq!(
        session.look(Look::default()).await.err(),
        Some(Error::Stopped)
    );
}

#[tokio::test]
async fn a_stop_does_not_wait_for_a_system_that_hangs() {
    let desk = desk();
    let session = desk.session().await;
    let stopper = session.stopper();
    desk.screen.after_inputs(1, move |screen| {
        screen.hang(true);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stopper.stop();
        });
    });
    let report = session.run(&long_series(), None).await;
    assert_eq!(error(&report), Some("stopped"));
    let access = session.end().await;
    assert!(
        access.is_none(),
        "an access with a key held is not used again"
    );
    assert_eq!(
        device_state_in(desk.directory.path()),
        Ok(DeviceState::Free { since: None }),
        "nobody may believe that everything was released"
    );
}

#[tokio::test]
async fn a_pause_lets_nothing_through_until_the_resume() {
    let desk = desk();
    let session = desk.session().await;
    let mut events = session.events();
    desk.screen
        .after_inputs(5, |screen| screen.user_moves(1.0, 1.0));
    let report = session.run(&long_series(), None).await;
    assert_eq!(error(&report), Some("paused"));
    assert!(!desk.screen.holds_anything());
    assert_eq!(events.recv().await, Ok(Event::UserMoved));
    let state = device_state_in(desk.directory.path());
    assert!(matches!(state, Ok(DeviceState::Paused { .. })), "{state:?}");

    let before = desk.screen.inputs().len();
    let enter = [Step::Keys {
        keys: vec![Key::Enter],
    }];
    assert_eq!(error(&session.run(&enter, None).await), Some("paused"));
    assert_eq!(
        session.look(Look::default()).await.err(),
        Some(Error::Paused)
    );
    assert_eq!(session.elements(None).await.err(), Some(Error::Paused));
    assert_eq!(desk.screen.inputs().len(), before);

    session.resume().expect("it goes on");
    assert_eq!(
        device_state_in(desk.directory.path()),
        Ok(DeviceState::Running)
    );
    assert_eq!(error(&session.run(&enter, None).await), None);
    assert_eq!(desk.screen.inputs().len(), before + 2);
}

#[tokio::test]
async fn a_dropped_session_releases_and_frees_the_device() {
    let desk = desk();
    let session = desk.session().await;
    let held = tokio::sync::Notify::new();
    let held = std::sync::Arc::new(held);
    let told = held.clone();
    desk.screen.after_inputs(1, move |_| told.notify_one());
    {
        let text = long_series();
        tokio::select! {
            _ = session.run(&text, None) => panic!("the text is too short"),
            () = held.notified() => {}
        }
    }
    drop(session);
    desk.free().await;
    assert!(!desk.screen.holds_anything());
}

#[tokio::test]
async fn a_series_nobody_waits_for_ends_and_the_session_goes_on() {
    let desk = desk();
    let session = desk.session().await;
    let text = long_series();
    let given_up = tokio::time::timeout(Duration::from_millis(50), session.run(&text, None)).await;
    assert!(given_up.is_err(), "the text is too short: {given_up:?}");
    let enter = [Step::Keys {
        keys: vec![Key::Enter],
    }];
    let report = session.run(&enter, None).await;
    assert_eq!(error(&report), None);
    // The whole text is twenty thousand.
    let count = desk.screen.inputs().len();
    assert!(count < 1000, "the text was written to its end: {count}");
    assert!(!desk.screen.holds_anything());
}

/// A program that hangs: its thread no longer turns to the future it waits for.
#[tokio::test(flavor = "current_thread")]
async fn a_caller_that_hangs_loses_the_screen() {
    let desk = desk();
    let options = SessionOptions {
        patience: Duration::from_millis(500),
        ..desk.options()
    };
    let session = Session::start(desk.screen.screen(), options).await;
    let session = session.expect("the device is free");
    let text = long_series();
    let mut run = std::pin::pin!(session.run(&text, None));
    let begun = tokio::time::timeout(Duration::from_millis(50), run.as_mut()).await;
    assert!(begun.is_err(), "the text is too short: {begun:?}");
    // Deliberately blocks the only thread of this runtime.
    std::thread::sleep(Duration::from_secs(3));
    assert!(!desk.screen.holds_anything());
    assert_eq!(session.state(), SessionState::Ended);
}

/// Waiting for a slow system is no silence.
#[tokio::test]
async fn a_caller_that_waits_patiently_keeps_the_screen() {
    let desk = desk();
    let options = SessionOptions {
        patience: Duration::from_millis(500),
        ..desk.options()
    };
    let session = Session::start(desk.screen.screen(), options).await;
    let session = session.expect("the device is free");
    hang_with_a_key_down(&desk.screen);
    let text = long_series();
    let waited = tokio::time::timeout(Duration::from_secs(2), session.run(&text, None)).await;
    assert!(waited.is_err(), "{waited:?}");
    assert_eq!(session.state(), SessionState::Running);
}

#[tokio::test]
async fn a_locked_screen_ends_the_session_and_ended_sharing_the_access() {
    for (happens, event, comes_back) in [
        (
            StandIn::lock_screen as fn(&StandIn),
            Event::ScreenLocked,
            true,
        ),
        (StandIn::end_sharing, Event::SharingEnded, false),
    ] {
        let desk = desk();
        let session = desk.session().await;
        let mut events = session.events();
        desk.screen.after_inputs(3, happens);
        let report = session.run(&long_series(), None).await;
        assert_eq!(error(&report), Some("stopped"), "{event:?}");
        assert!(!desk.screen.holds_anything(), "{event:?}");
        assert_eq!(events.recv().await, Ok(event));
        assert_eq!(events.recv().await, Ok(Event::Stopped));
        assert_eq!(session.end().await.is_some(), comes_back, "{event:?}");
    }
}

#[tokio::test]
async fn an_access_whose_sharing_ended_between_two_sessions_is_refused() {
    let desk = desk();
    let access = desk.session().await.end().await.expect("the access");
    desk.screen.end_sharing();
    let refused = Session::start(access, desk.options()).await;
    let refused = refused.err().expect("the access is worth nothing");
    assert!(refused.screen.is_none());
    // The device is free, and a new access works.
    desk.session().await;
}

/// The key goes up only after the pause, so others must not be told before.
#[tokio::test]
async fn a_pause_is_told_when_everything_is_released() {
    let desk = desk();
    let session = desk.session().await;
    let stopper = session.stopper();
    let directory = desk.directory.path().to_owned();
    let (sender, seen) = std::sync::mpsc::channel();
    desk.screen.after_inputs(1, move |screen| {
        stopper.pause();
        let _ = sender.send((screen.holds_anything(), device_state_in(&directory)));
    });
    let report = session.run(&long_series(), None).await;
    assert_eq!(error(&report), Some("paused"));
    assert_eq!(seen.recv(), Ok((true, Ok(DeviceState::Running))));
    let state = device_state_in(desk.directory.path());
    assert!(matches!(state, Ok(DeviceState::Paused { .. })), "{state:?}");

    // A series that is refused sends nothing, so the time goes on.
    tokio::time::sleep(Duration::from_millis(100)).await;
    session.run(&long_series(), None).await;
    let state = device_state_in(desk.directory.path());
    assert!(
        matches!(state, Ok(DeviceState::Paused { since }) if since >= Duration::from_millis(100)),
        "{state:?}"
    );
}

#[tokio::test]
async fn a_look_nobody_waits_for_does_not_hold_up_the_next_command() {
    let desk = desk();
    let session = desk.session().await;
    let short = Duration::from_millis(50);
    desk.screen.hang(true);
    let look = tokio::time::timeout(short, session.look(Look::default())).await;
    assert!(look.is_err(), "{look:?}");
    let elements = tokio::time::timeout(short, session.elements(None)).await;
    assert!(elements.is_err(), "{elements:?}");
    desk.screen.hang(false);
    let look = tokio::time::timeout(Duration::from_secs(5), session.look(Look::default())).await;
    assert!(matches!(look, Ok(Ok(_))), "{look:?}");
}

/// The caller would go on although nobody knows whether everything got through.
#[tokio::test]
async fn a_series_whose_end_the_system_does_not_confirm_fails() {
    let desk = desk();
    let session = desk.session().await;
    desk.screen.after_inputs(1, |screen| screen.hang(true));
    let text = Step::Type { text: "x".into() };
    let report = session.run(&[text], None).await;
    assert_eq!((report.done, error(&report)), (0, Some("system")));
}

/// The next session must not take the device for clean when nobody knows whether the last input got through.
#[tokio::test]
async fn a_system_that_falls_silent_leaves_the_device_as_after_a_crash() {
    let clean = async |at_work: bool| {
        let desk = desk();
        let session = desk.session().await;
        if at_work {
            desk.screen.after_inputs(3, |screen| screen.fall_silent());
            let report = session.run(&long_series(), None).await;
            assert_eq!(error(&report), Some("stopped"));
        } else {
            desk.screen.fall_silent();
        }
        assert!(session.end().await.is_none(), "the access is worth nothing");
        let state = device_state_in(desk.directory.path());
        matches!(state, Ok(DeviceState::Free { since: Some(_) }))
    };
    assert!(!clean(true).await);
    // Everything was confirmed before, so nothing is open.
    assert!(clean(false).await);
}
