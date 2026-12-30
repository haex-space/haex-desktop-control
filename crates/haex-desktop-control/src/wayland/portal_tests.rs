use super::super::direct::tests::{Got, System, connect, modifiers_told, screen};
use super::*;
use crate::backend::Press;
use crate::types::Key;

#[tokio::test]
async fn a_property_that_stays_the_same_says_nothing() {
    let told = futures_util::stream::iter([false, true, true, false]);
    let changes: Vec<bool> = only_changes(false, told).collect().await;
    assert_eq!(changes, [true, false]);
}

#[tokio::test]
async fn what_nobody_waits_for_is_not_sent_but_a_release_is() {
    let (mut direct, got) = connect(System::default()).await;
    let (inputs, received) = mpsc::unbounded_channel();
    let order = |input: Option<Input>| {
        let (taken, answer) = oneshot::channel();
        let sent = inputs.send(Order {
            input,
            to: None,
            taken,
        });
        assert!(sent.is_ok());
        answer
    };
    let pressed = order(Some(Input::Key(Key::Control, Press::Down)));
    drop(order(Some(Input::Text("given up".into()))));
    drop(order(Some(Input::Key(Key::Control, Press::Up))));
    // This press never went out, so there is nothing to release either.
    drop(order(Some(Input::Key(Key::Escape, Press::Down))));
    let released = order(Some(Input::Key(Key::Escape, Press::Up)));
    let last = order(Some(Input::Text("last".into())));
    drop(inputs);
    let (watch, method) = (Watch::default(), Method::default());
    let served = serve(&mut direct, &method, received, &watch);
    let served = tokio::time::timeout(Duration::from_secs(5), served).await;
    served.expect("an end").expect("a connection");
    for answer in [pressed, released, last] {
        assert_eq!(answer.await, Ok(Ok(())));
    }
    let got: Vec<Got> = got.try_iter().collect();
    let expected = [
        Got::Key(29, true),
        Got::Key(29, false),
        Got::Text("last".into()),
    ];
    assert_eq!(got, expected);
}

#[tokio::test]
async fn a_text_that_waits_for_the_users_control_does_not_follow_a_stop() {
    let system = System {
        text: false,
        control_held: true,
        ..System::default()
    };
    let (mut direct, got) = connect(system).await;
    modifiers_told(&mut direct).await;
    let (inputs, received) = mpsc::unbounded_channel();
    let order = |text: &str| {
        let (taken, answer) = oneshot::channel();
        let input = Some(Input::Text(text.into()));
        let to = None;
        assert!(inputs.send(Order { input, to, taken }).is_ok());
        answer
    };
    let stopped = order("s");
    let held = order("y");
    drop(inputs);
    let (watch, method) = (Watch::default(), Method::default());
    let begun = Instant::now();
    let stop = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(stopped);
    };
    let (served, ()) = tokio::join!(serve(&mut direct, &method, received, &watch), stop);
    served.expect("a connection");
    // The first one gave way at once, the second one waited as long as a text may.
    assert!(begun.elapsed() < Duration::from_millis(1900));
    let refused = held.await.expect("an answer");
    assert!(matches!(refused, Err(Error::InvalidStep { .. })));
    assert_eq!(got.try_iter().count(), 0);
}

#[tokio::test]
async fn settled_comes_after_an_input_nobody_waits_for() {
    let (mut direct, got) = connect(System::default()).await;
    let (inputs, received) = mpsc::unbounded_channel();
    let (portal, _gone) = {
        let (alive, gone) = oneshot::channel();
        let portal = Portal {
            inputs,
            _alive: alive,
        };
        (portal, gone)
    };
    let (watch, method) = (Watch::default(), Method::default());
    let caller = async {
        let mut input = std::pin::pin!(portal.send(Input::Text("on its way".into())));
        // It is given up when the other side has begun with it, but not answered.
        let begun = futures_util::poll!(input.as_mut());
        assert!(begun.is_pending());
        tokio::task::yield_now().await;
        portal.settled().await.expect("the connection");
        got.try_recv().expect("the text is there");
    };
    let served = serve(&mut direct, &method, received, &watch);
    let both = async {
        tokio::select! {
            biased;
            () = caller => {}
            ended = served => panic!("{ended:?}"),
        }
    };
    let both = tokio::time::timeout(Duration::from_secs(5), both).await;
    both.expect("an end");
}

#[tokio::test]
async fn the_sharing_ends_when_a_shared_screen_stays_away() {
    let system = System {
        then: &[&[]],
        ..System::default()
    };
    let (mut direct, _got) = connect(system).await;
    let shared = ["left", "right"].map(|name| screen(Some(name), None));
    direct.keep(shared.iter());
    let (inputs, received) = mpsc::unbounded_channel();
    let (taken, _answer) = oneshot::channel();
    let [to, _] = shared;
    let (x, y) = (0.5, 0.5);
    let input = Some(Input::Move { to, x, y });
    let to = None;
    assert!(inputs.send(Order { input, to, taken }).is_ok());
    let (watch, method) = (Watch::default(), Method::default());
    let served = serve(&mut direct, &method, received, &watch);
    let served = tokio::time::timeout(Duration::from_secs(5), served).await;
    let error = served.expect("an end").expect_err("a missing screen");
    assert!(error.to_string().contains("is gone"), "{error}");
}
