//! What the numbers and words of AT-SPI come to.

use super::*;

fn states(of: &[State]) -> States {
    let bits = of.iter().fold(0_u64, |all, one| all | 1 << *one as u8);
    States::of(&[bits as u32, (bits >> 32) as u32])
}

fn names(of: &[&str]) -> Vec<String> {
    of.iter().map(ToString::to_string).collect()
}

#[test]
fn states_come_in_two_halves() {
    let button = States::of(&[1_124_075_776, 0]);
    assert!(button.is_shown() && button.has(State::Sensitive));
    assert!(!button.has(State::Checkable));
    assert!(States::of(&[0, 1 << 9]).has(State::Checkable));
    assert!(!States::of(&[]).is_shown());
    assert!(!states(&[State::Showing, State::Defunct]).is_shown());
}

#[test]
fn a_field_that_can_only_be_read_takes_no_text() {
    assert!(states(&[State::Editable]).takes_text());
    assert!(!states(&[State::Editable, State::ReadOnly]).takes_text());
    assert!(!states(&[]).takes_text());
}

#[test]
fn a_switch_says_whether_it_is_on() {
    let (check_box, progress_bar, tab, button) = (7, 42, 37, 43);
    let value = |of: &[State], role| states(of).value(role);
    assert_eq!(value(&[], check_box).as_deref(), Some("off"));
    assert_eq!(value(&[State::Checked], check_box).as_deref(), Some("on"));
    let partly = value(&[State::Indeterminate], check_box);
    assert_eq!(partly.as_deref(), Some("partly on"));
    assert_eq!(value(&[State::Checkable], button).as_deref(), Some("off"));
    assert_eq!(value(&[State::Selected], tab).as_deref(), Some("selected"));
    assert_eq!(value(&[State::Indeterminate], progress_bar), None);
    assert_eq!(value(&[], button), None);
}

#[test]
fn only_what_a_click_does_is_a_press() {
    const BUTTON: u32 = 43;
    let click = |actions: &[&str], role| click(&names(actions), role);
    assert_eq!(click(&["Toggle", "Press", "Set Focus"], BUTTON), Some(1));
    assert_eq!(click(&["Show Menu", "Press"], BUTTON), Some(1));
    assert_eq!(click(&["Show Menu"], 35), Some(0));
    assert_eq!(click(&["Show Menu", "Set Focus"], MENU_BUTTON), Some(0));
    assert_eq!(click(&["Show Menu"], BUTTON), None);
    assert_eq!(click(&["Show Menu"], 32), None);
    assert_eq!(click(&["jump"], 88), Some(0));
    // The first would show a password, the others do something else than the element is for.
    let others = [
        "peek",
        "clear",
        "clickAncestor",
        "Set Focus",
        "showContextMenu",
        "menu.popup",
        "",
    ];
    for other in others {
        assert_eq!(click(&[other], BUTTON), None, "{other}");
    }
    assert_eq!(click(&[], BUTTON), None);
}

#[test]
fn what_everything_offers_counts_only_where_something_can_be_done() {
    let actions = names(&["doDefault", "showContextMenu"]);
    assert_eq!(click(&actions, 37), Some(0));
    let (group, document, text) = (39, 82, 116);
    for role in [group, document, text] {
        assert_eq!(click(&actions, role), None, "{role}");
    }
}

#[test]
fn a_text_of_hiding_signs_is_a_password() {
    for hidden in ["•", "••••••", "●●●", "****"] {
        assert!(is_hidden(hidden), "{hidden}");
    }
    for open in ["", "*", "*.txt", "• first", "•●", "geheim"] {
        assert!(!is_hidden(open), "{open}");
    }
}

#[test]
fn signs_for_elements_are_no_text() {
    assert_eq!(plain("See \u{fffc} for more\u{fffc}"), "See   for more");
    assert_eq!(plain("\u{fffc}"), "");
}

#[test]
fn roles_follow_the_numbers_of_the_system() {
    let known = [
        (7, "check box"),
        (11, "combo box"),
        (23, "window"),
        (29, "text"),
        (40, "custom"),
        (43, "button"),
        (61, "text field"),
        (79, "text field"),
        (88, "link"),
        (95, "document"),
        (130, "check box"),
        (0, "custom"),
        (u32::MAX, "custom"),
    ];
    for (number, name) in known {
        assert_eq!(role(number, false), name, "{number}");
        assert_eq!(role(number, true), "password field");
    }
}

#[test]
fn a_point_before_an_entry_is_no_text() {
    assert_eq!(plain("• \u{fffc} Row two "), "Row two");
    assert_eq!(plain("•\u{fffc}"), "");
    assert_eq!(plain("one • two"), "one • two");
}
