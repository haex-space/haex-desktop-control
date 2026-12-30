use super::*;

fn at(x: f64) -> Position {
    Position {
        screen: ScreenId(0),
        x,
        y: 5.0,
    }
}

#[test]
fn an_old_report_does_not_prove_that_a_movement_arrived() {
    let (watch, now) = (Watch::default(), Instant::now());
    watch.pointer_at(now, at(100.0));
    // Nothing is told when it stays where it is, for example for a second click.
    watch.sent(now, at(100.0));
    assert_eq!(watch.pointer(), Some(at(100.0)));
    // Away and back, and the system tells of neither.
    watch.sent(now, at(500.0));
    watch.sent(now, at(100.0));
    assert_eq!(watch.pointer(), None);
    watch.pointer_at(now, at(100.0));
    assert_eq!(watch.pointer(), Some(at(100.0)));
}

fn on_the_next(x: f64) -> Position {
    Position {
        screen: ScreenId(1),
        ..at(x)
    }
}

#[test]
fn a_screen_the_pointer_has_left_says_nothing_new() {
    let (watch, now) = (Watch::default(), Instant::now());
    assert!(!watch.is_users(now, at(100.0)));
    watch.sent(now, on_the_next(500.0));
    assert!(!watch.is_users(now, at(100.0)));
    assert_eq!(watch.pointer(), None, "it has not arrived");
    assert_eq!(watch.screen(), Some(ScreenId(0)), "that may be lost");
    assert!(!watch.is_users(now, on_the_next(500.0)));
    assert_eq!(watch.screen(), Some(ScreenId(1)));
    assert!(!watch.is_users(now, at(100.0)));
    assert_eq!(watch.pointer(), Some(on_the_next(500.0)));
    // Back to the same place, by the agent.
    watch.sent(now, at(100.0));
    assert!(!watch.is_users(now, at(100.0)));
    assert_eq!(watch.pointer(), Some(at(100.0)));
    assert!(watch.is_users(now, on_the_next(300.0)), "the user did it");
    assert!(watch.is_users(now, at(90.0)), "and came back");
}

#[test]
fn a_movement_that_did_not_go_out_changes_nothing() {
    let (watch, now) = (Watch::default(), Instant::now());
    watch.pointer_at(now, at(100.0));
    watch.sent(now, at(500.0));
    watch.withdrawn();
    assert_eq!(watch.pointer(), Some(at(100.0)));
}
