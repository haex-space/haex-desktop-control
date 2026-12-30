use std::sync::mpsc::Receiver;

use super::super::tests::{Got, RIGHT, Screen, System, connect, screen};
use super::*;
use crate::wayland::direct::Input;

async fn connected(then: &'static [&'static [Screen]]) -> (Direct, Receiver<Got>) {
    let system = System {
        then,
        ..System::default()
    };
    connect(system).await
}

/// One movement, which the system answers with the next pointer device.
async fn replaced(direct: &mut Direct) -> Result<(), Error> {
    let to = screen(Some("left"), None);
    let (x, y) = (0.5, 0.5);
    direct.input(Input::Move { to, x, y }).await??;
    // The new device comes after the answer.
    while let Ok(heard) = tokio::time::timeout(Duration::from_millis(100), direct.next()).await {
        heard?;
    }
    Ok(())
}

/// The connection after that many replacements, each with the right screen as given. Both screens were shared.
async fn after(moves: usize, then: &'static [&'static [Screen]]) -> Result<Direct, Error> {
    let (mut direct, _got) = connected(then).await;
    let shared = ["left", "right"].map(|name| screen(Some(name), None));
    direct.keep(shared.iter());
    for _ in 0..moves {
        replaced(&mut direct).await?;
    }
    Ok(direct)
}

#[tokio::test]
async fn the_same_screens_on_a_new_device_are_no_change() {
    let direct = after(1, &[&[RIGHT]]).await.expect("a connection");
    assert_eq!(direct.gone_at(), None);
}

#[tokio::test]
async fn a_screen_that_only_moved_is_still_the_one_that_was_shared() {
    let direct = after(1, &[&[(1000, 80, 400, 300, 1.0)]]).await;
    assert_eq!(direct.expect("a connection").gone_at(), None);
}

#[tokio::test]
async fn another_size_or_scale_ends_the_connection() {
    let turned: &[&[_]] = &[&[(1000, 0, 300, 400, 1.0)]];
    let scaled: &[&[_]] = &[&[(1000, 0, 400, 300, 2.0)]];
    for then in [turned, scaled] {
        let error = after(1, then).await.err().expect("an end");
        assert!(error.to_string().contains("has changed"), "{error}");
    }
}

#[tokio::test]
async fn a_missing_screen_may_come_back_for_a_moment() {
    let gone = after(1, &[&[]]).await.expect("a connection");
    assert!(gone.gone_at().is_some());
    let back = after(2, &[&[], &[RIGHT]]).await.expect("a connection");
    assert_eq!(back.gone_at(), None);
}

#[tokio::test]
async fn a_screen_in_the_place_of_a_missing_one_does_not_stand_for_it() {
    let (mut direct, _got) = connected(&[&[]]).await;
    // Where the left one is.
    let right = screen(Some("right"), Some((0, 0)));
    direct.keep([right.clone()].iter());
    replaced(&mut direct).await.expect("a connection");
    assert!(direct.gone_at().is_some());
    let only = Place {
        only: true,
        ..right
    };
    assert!(direct.place(&only).is_err());
}

#[tokio::test]
async fn a_screen_that_comes_later_is_watched_from_then_on() {
    let (mut direct, _got) = connected(&[&[], &[RIGHT], &[(1000, 0, 400, 300, 2.0)]]).await;
    replaced(&mut direct).await.expect("a connection");
    direct.keep([screen(Some("right"), None)].iter());
    replaced(&mut direct).await.expect("a connection");
    assert_eq!(direct.gone_at(), None);
    let error = replaced(&mut direct).await.expect_err("an end");
    assert!(error.to_string().contains("has changed"), "{error}");
}
