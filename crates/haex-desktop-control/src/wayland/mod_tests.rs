//! What the user refused is not offered by another way.

use super::*;

fn left(pointer: bool, keyboard: bool) -> Vec<String> {
    let mut element = Element {
        id: ElementId(1),
        window: WindowId(1),
        role: "text field".into(),
        name: "Name".into(),
        value: None,
        secret: false,
        actions: vec!["press".into(), "set text".into()],
        position: None,
    };
    leave_allowed(&mut element, Devices { pointer, keyboard });
    element.actions
}

#[test]
fn an_element_offers_only_what_the_user_allowed() {
    assert_eq!(left(true, true), ["press", "set text"]);
    assert_eq!(left(true, false), ["press"]);
    assert_eq!(left(false, true), ["set text"]);
    assert!(left(false, false).is_empty());
}
