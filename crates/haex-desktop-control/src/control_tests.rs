use std::time::Duration;

use super::*;
use crate::lock::DeviceState;

fn control() -> (tempfile::TempDir, Control) {
    let directory = tempfile::tempdir().expect("a directory");
    let lock = DeviceLock::take(directory.path()).expect("the device is free");
    (directory, Control::new(lock))
}

fn told(directory: &tempfile::TempDir) -> DeviceState {
    crate::lock::device_state_in(directory.path()).expect("the state can be read")
}

#[test]
fn an_ended_session_never_acts_again() {
    let (_directory, control) = control();
    control.stop();
    control.pause();
    assert_eq!(control.resume(), Err(Error::Stopped));
    assert_eq!(control.may_act(control.turn()), Err(Error::Stopped));
}

#[test]
fn a_pause_ends_the_turn_even_if_it_is_over_at_once() {
    let (_directory, control) = control();
    let turn = control.turn();
    control.pause();
    control.resume().expect("it goes on");
    assert_eq!(control.may_act(turn), Err(Error::Paused));
    assert_eq!(control.may_act(control.turn()), Ok(()));
}

#[test]
fn others_see_a_session_until_it_has_released_everything() {
    let (directory, control) = control();
    control.stop();
    assert_eq!(told(&directory), DeviceState::Running);
    control.free_device();
    let state = told(&directory);
    assert!(
        matches!(state, DeviceState::Free { since: Some(since) } if since < Duration::from_secs(60)),
        "{state:?}"
    );
}

#[test]
fn a_moving_hand_is_told_once_per_pause() {
    let (_directory, control) = control();
    let mut events = control.events();
    for _ in 0..3 {
        control.user_moved();
    }
    assert_eq!(events.try_recv(), Ok(Event::UserMoved));
    assert!(events.try_recv().is_err(), "told more than once");
    control.resume().expect("it goes on");
    control.user_moved();
    assert_eq!(events.try_recv(), Ok(Event::UserMoved));
}

/// Pauses and resumes at the same time: whatever wins, what others are told is what holds.
#[test]
fn others_are_told_what_holds() {
    let (directory, control) = control();
    for round in 0..200 {
        control.pause();
        std::thread::scope(|scope| {
            scope.spawn(|| control.pause());
            scope.spawn(|| drop(control.resume()));
        });
        let told = told(&directory);
        match control.state() {
            SessionState::Running => assert_eq!(told, DeviceState::Running, "round {round}"),
            _ => assert!(
                matches!(told, DeviceState::Paused { .. }),
                "round {round}: {told:?}"
            ),
        }
    }
}
