//! What is made of the elements when all have told of themselves.

use super::*;

fn found(role: &'static str, name: &str, press: bool) -> Found {
    let node = Node::desktop();
    Found {
        number: (node.clone(), 0, String::new()),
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
            row: None,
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

#[test]
fn a_row_is_called_after_the_label_beside_its_check_box() {
    let mut check = found("check box", "", true);
    check.value = Some("off".into());
    let all = vec![
        (vec![0], found("list item", "", true)),
        (vec![0, 0], check),
        (vec![0, 1], found("text", "Label", false)),
        // Here the text belongs to the button first, and the row has no other.
        (vec![1], found("list item", "", false)),
        (vec![1, 0], found("button", "", true)),
        (vec![1, 0, 0], found("text", "Open", false)),
    ];
    let expected = [
        "list item Label",
        "check box ",
        "list item Open",
        "button Open",
    ];
    assert_eq!(names(all), expected);
}

#[test]
fn a_button_knows_the_row_it_is_in() {
    let all = vec![
        (vec![0], found("row", "", false)),
        (vec![0, 0], found("text", "First", false)),
        (vec![0, 1], found("button", "Delete", true)),
        (vec![1], found("row", "Second", false)),
        (vec![1, 0], found("button", "Delete", true)),
        (vec![2], found("button", "Close", true)),
    ];
    let rows = named(all).into_iter().filter(|one| one.press);
    let rows: Vec<_> = rows.map(|one| one.reach.row.map(|row| row.text)).collect();
    assert_eq!(rows, [Some("First".into()), Some("Second".into()), None]);
}

#[test]
fn a_button_of_another_row_has_another_number() {
    let of = |row| {
        let all = vec![
            (vec![0], found("row", row, false)),
            (vec![0, 0], found("button", "Delete", true)),
        ];
        named(all).remove(1).number
    };
    assert_eq!(of("First"), of("First"));
    assert_ne!(of("First"), of("Second"));
}

#[test]
fn a_group_is_not_called_after_the_button_in_it() {
    let all = vec![
        (vec![0], found("group", "", true)),
        (vec![0, 0], found("button", "", true)),
        (vec![0, 0, 0], found("text", "Delete", false)),
    ];
    assert_eq!(names(all), ["group ", "button Delete"]);
}
