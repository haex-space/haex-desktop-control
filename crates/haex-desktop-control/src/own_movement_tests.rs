use super::*;
use crate::types::ScreenId;

fn at(x: f64) -> Position {
    Position {
        screen: ScreenId(1),
        x,
        y: 100.0,
    }
}

fn after(start: Instant, millis: u64) -> Instant {
    start + Duration::from_millis(millis)
}

#[test]
fn a_pointer_that_rests_belongs_to_nobody() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    assert!(
        !own.is_users(start, at(10.0)),
        "the first report says where it was"
    );
    assert!(!own.is_users(after(start, 9000), at(10.0)));
    own.sent(after(start, 9100), at(500.0));
    let lost = own.is_users(after(start, 9200), at(10.0));
    assert!(!lost, "a lost movement leaves it where it was");
    assert!(!own.is_users(after(start, 9300), at(501.0)));
    assert!(
        !own.is_users(after(start, 60_000), at(500.0)),
        "it rests where it was sent"
    );
}

#[test]
fn quick_movements_come_back_late_and_with_gaps() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    for index in 0..100u64 {
        own.sent(after(start, index * 20), at(index as f64 * 10.0));
        if index >= 3 && index % 4 == 0 {
            let late = at((index - 3) as f64 * 10.0);
            assert!(!own.is_users(after(start, index * 20 + 5), late), "{index}");
        }
    }
}

#[test]
fn the_user_is_noticed_at_rest_and_against_the_agent() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    own.sent(start, at(500.0));
    assert!(!own.is_users(after(start, 20), at(500.0)));
    assert!(own.is_users(after(start, 30), at(504.0)));
    own.sent(after(start, 40), at(600.0));
    assert!(own.is_users(after(start, 60), at(560.0)));
}

#[test]
fn a_slow_hand_is_noticed_too() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    own.sent(start, at(500.0));
    let noticed =
        (1..10).any(|step| own.is_users(after(start, step * 100), at(500.0 + step as f64)));
    assert!(noticed);
}

#[test]
fn an_old_position_is_no_excuse() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    own.sent(start, at(100.0));
    own.sent(after(start, 10), at(500.0));
    assert!(own.is_users(after(start, 2000), at(100.0)));
}

#[test]
fn the_place_the_agent_left_is_no_excuse_either() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    assert!(!own.is_users(start, at(10.0)));
    own.sent(after(start, 100), at(500.0));
    assert!(!own.is_users(after(start, 120), at(500.0)));
    assert!(own.is_users(after(start, 5000), at(10.0)));
}

#[test]
fn a_lost_movement_leaves_it_where_the_agent_had_brought_it() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    own.sent(start, at(500.0));
    assert!(!own.is_users(after(start, 20), at(500.0)));
    own.sent(after(start, 5000), at(900.0));
    assert!(!own.is_users(after(start, 5100), at(500.0)));
}

#[test]
fn a_movement_that_did_not_go_out_does_not_count() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    assert!(!own.is_users(start, at(10.0)));
    own.sent(after(start, 100), at(500.0));
    own.withdrawn();
    assert!(own.is_users(after(start, 200), at(500.0)));
}

#[test]
fn a_place_where_it_never_arrived_is_an_excuse_only_for_a_moment() {
    let (mut own, start) = (OwnMovement::default(), Instant::now());
    assert!(!own.is_users(start, at(10.0)));
    own.sent(after(start, 100), at(500.0));
    assert!(own.is_users(after(start, 700), at(500.0)));
}
