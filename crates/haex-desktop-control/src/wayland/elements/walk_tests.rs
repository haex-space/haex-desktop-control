//! What is made of the elements when all have told of themselves.

use super::*;

fn found(role: &'static str, name: &str, press: bool) -> Found {
    let node = Node::desktop();
    Found {
        number: (node.clone(), 0),
        role,
        name: name.into(),
        secret: false,
        value: None,
        press,
        set_text: false,
        middle: None,
        reach: Reach {
            node,
            name: name.into(),
            role: 0,
            way: None,
            called: None,
            window: Node::desktop(),
        },
    }
}

fn names(all: Vec<(Vec<usize>, Found)>) -> Vec<String> {
    let named = named(all).into_iter();
    named
        .map(|one| format!("{} {}", one.role, one.name))
        .collect()
}

#[test]
fn a_row_is_called_after_the_first_text_in_it() {
    let all = vec![
        (vec![0], found("list item", "", true)),
        (vec![0, 0], found("image", "", false)),
        (vec![0, 1, 0], found("text", "First", false)),
        (vec![0, 1, 1], found("text", "more", false)),
        (vec![1], found("list item", "", true)),
        (vec![1, 0], found("text", "Second", false)),
    ];
    let expected = ["list item First", "image ", "text more", "list item Second"];
    assert_eq!(names(all), expected);
}

#[test]
fn a_text_beside_an_element_is_not_its_name() {
    let all = vec![
        (vec![0], found("button", "", true)),
        (vec![1], found("text", "Other", false)),
        (vec![2], found("button", "Save", true)),
        (vec![2, 0], found("text", "Now", false)),
    ];
    let expected = ["button ", "text Other", "button Save", "text Now"];
    assert_eq!(names(all), expected);
}

#[test]
fn what_the_name_came_from_is_known_for_the_press() {
    let all = vec![
        (vec![0], found("list item", "", true)),
        (vec![0, 0], found("text", "First", false)),
    ];
    let row = named(all).remove(0);
    assert_eq!(row.reach.name, "", "it still has none of its own");
    let text = row.reach.called.map(|called| called.text);
    assert_eq!(text.as_deref(), Some("First"));
}

#[test]
fn a_chosen_row_has_a_name_too_and_a_field_keeps_its_text() {
    let mut row = found("list item", "", false);
    row.value = Some("selected".into());
    let mut field = found("text field", "", true);
    field.value = Some("written".into());
    let all = vec![
        (vec![0], row),
        (vec![0, 0], found("text", "First", false)),
        (vec![1], field),
        (vec![1, 0], found("text", "written", false)),
    ];
    let expected = ["list item First", "text field ", "text written"];
    assert_eq!(names(all), expected);
}

#[test]
fn what_holds_others_can_be_pressed_only_with_a_name() {
    let all = vec![
        (vec![0], found("group", "", true)),
        (vec![0, 0], found("text", "Card", false)),
        (vec![1], found("group", "", true)),
        (vec![1, 0], found("image", "", false)),
    ];
    let pressed: Vec<_> = named(all).into_iter().filter(|one| one.press).collect();
    assert_eq!(pressed.len(), 1);
    assert_eq!(pressed[0].name, "Card");
}
