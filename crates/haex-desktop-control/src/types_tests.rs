use super::*;

/// What must not turn up in a log.
const SECRET: &str = "correct horse";

#[test]
fn debug_shows_the_length_of_a_text_and_not_the_text() {
    let element = ElementId(7);
    let text = SECRET.to_owned();
    let typed = format!("{:?}", Step::Type { text: text.clone() });
    assert_eq!(typed, "Type(13 characters)");
    let set = format!("{:?}", Step::SetElementText { element, text });
    assert_eq!(set, "SetElementText(7, 13 characters)");
    let keys = SECRET.chars().map(Key::Character).collect();
    assert_eq!(format!("{:?}", Step::Keys { keys }), "Keys(13 keys)");
}

#[test]
fn debug_shows_neither_the_value_of_an_element_nor_a_token() {
    let element = Element {
        id: ElementId(7),
        window: WindowId(1),
        role: "text field".into(),
        name: SECRET.into(),
        value: Some(SECRET.into()),
        secret: false,
        actions: Vec::new(),
        position: None,
    };
    let options = AccessOptions {
        restore_token: Some(SECRET.into()),
        screen_only: false,
    };
    let shown = format!("{element:?} {options:?}");
    assert!(!shown.contains(SECRET), "{shown}");
}
