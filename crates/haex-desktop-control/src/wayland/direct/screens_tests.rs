use super::super::tests::{RIGHT, Screen, System, connect, screen};
use super::*;
use crate::wayland::direct::Input;

/// The connection after that many movements, each answered by a replaced pointer device with the right screen as given.
/// Both screens were shared.
async fn after(moves: usize, then: &'static [&'static [Screen]]) -> Result<Direct, Error> {
    let system = System {
        then,
        ..System::default()
    };
    let (mut direct, _got) = connect(system).await;
    let shared = ["left", "right"].map(|name| screen(Some(name), None));
    direct.keep(shared.iter());
    for _ in 0..moves {
        let to = shared[0].clone();
        let (x, y) = (0.5, 0.5);
        direct.input(Input::Move { to, x, y }).await??;
        // The new device comes after the answer.
        while let Ok(heard) = tokio::time::timeout(Duration::from_millis(100), direct.next()).await
        {
            heard?;
        }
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
