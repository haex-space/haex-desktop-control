use std::sync::Arc;

use super::*;
use crate::lock::DeviceLock;
use crate::stand_in::{Input, Kind, StandIn};
use crate::types::{ElementId, Picture, Region};

struct Desk {
    screen: StandIn,
    hands: Hands,
    control: Arc<Control>,
    field: ElementId,
    directory: tempfile::TempDir,
}

/// The middle of the field.
const FIELD: Point = Point { x: 200, y: 120 };
const BESIDE: Point = Point { x: 600, y: 500 };

fn desk() -> Desk {
    let screen = StandIn::new();
    let window = screen.add_window("Letter");
    let area = Region {
        x: 100,
        y: 100,
        width: 200,
        height: 40,
    };
    let field = screen.add_field(window, Kind::Text, "Text", area);
    let directory = tempfile::tempdir().expect("a directory");
    let lock = DeviceLock::take(directory.path()).expect("the device is free");
    let control = Arc::new(Control::new(lock));
    let hold = HoldCheck::new(directory.path()).expect("the file can be opened");
    let mut access = screen.screen();
    access.report_to(crate::Reports(control.clone()));
    Desk {
        hands: Hands::new(access, control.clone(), hold),
        screen,
        control,
        field,
        directory,
    }
}

impl Desk {
    async fn picture(&mut self) -> Picture {
        let look = Look {
            always: true,
            ..Look::default()
        };
        match self.hands.look(look).await {
            Ok(LookResult::Picture(picture)) => picture,
            other => panic!("no picture: {other:?}"),
        }
    }

    async fn run(&mut self, steps: &[Step]) -> Report {
        let picture = self.picture().await.id;
        self.hands.run(steps, Some(picture)).await
    }

    fn pressed(&self) -> bool {
        let inputs = self.screen.inputs();
        inputs
            .iter()
            .any(|input| matches!(input, Input::Button(..)))
    }
}

fn click(at: Point) -> Step {
    Step::Click {
        at,
        button: Button::Left,
        count: 1,
    }
}

fn typed(text: &str) -> Step {
    Step::Type { text: text.into() }
}

/// One key after the other.
fn letters(text: &str) -> Vec<Step> {
    text.chars()
        .map(|letter| Step::Keys {
            keys: vec![Key::Character(letter)],
        })
        .collect()
}

fn failure(report: &Report) -> Option<(usize, &'static str)> {
    let failed = report.failed.as_ref()?;
    assert_eq!(report.done, failed.step);
    Some((failed.step, failed.error.code()))
}

/// Texts are checked before anything is done.
fn refusal(report: &Report) -> Option<(usize, &'static str)> {
    let failed = report.failed.as_ref()?;
    assert_eq!(report.done, 0);
    Some((failed.step, failed.error.code()))
}

#[tokio::test]
async fn a_series_is_done_in_its_order() {
    let mut desk = desk();
    let steps = [
        click(FIELD),
        typed("Grüße\r\nŁódź я 😀"),
        Step::Keys {
            keys: vec![Key::Control, Key::Character('s')],
        },
    ];
    let report = desk.run(&steps).await;
    assert_eq!((report.done, failure(&report)), (3, None));
    assert_eq!(report.changed, Some(true));
    assert_eq!(desk.screen.text(desk.field), "Grüße\nŁódź я 😀");
    let inputs = desk.screen.inputs();
    let shortcut = [
        Input::Key(Key::Control, Press::Down),
        Input::Key(Key::Character('s'), Press::Down),
        Input::Key(Key::Character('s'), Press::Up),
        Input::Key(Key::Control, Press::Up),
    ];
    assert!(inputs.ends_with(&shortcut), "{inputs:?}");
    assert!(!desk.screen.holds_anything());
}

#[tokio::test]
async fn a_series_ends_at_the_first_step_that_fails() {
    let mut desk = desk();
    desk.screen.add_program("Editor");
    let open = |name: &str| Step::OpenProgram { name: name.into() };
    let steps = [open("Editor"), open("Nothing"), typed("never")];
    let report = desk.run(&steps).await;
    assert_eq!(failure(&report), Some((1, "program_not_found")));
    assert_eq!(desk.screen.windows(), ["Letter", "Editor"]);
    assert_eq!(desk.screen.inputs(), []);
}

/// The question to the user may come while the program is still searched.
#[tokio::test]
async fn no_program_starts_into_a_question_to_the_user() {
    let mut desk = desk();
    desk.screen.add_program("Editor");
    let (hold, held) = std::sync::mpsc::channel();
    let path = desk.directory.path().to_owned();
    desk.screen.while_searching(move |_| {
        let taken = crate::DeviceHold::take_in(&path).expect("it can be held");
        hold.send(taken).expect("the test waits");
    });
    let open = [Step::OpenProgram {
        name: "Editor".into(),
    }];
    let report = desk.hands.run(&open, None).await;
    assert_eq!(failure(&report), Some((0, "paused")));
    assert_eq!(desk.screen.windows(), ["Letter"]);
    drop(held);
    let report = desk.hands.run(&open, None).await;
    assert_eq!(failure(&report), None);
}

/// It may also come while an element is reached, which takes long in a program that is slow.
#[tokio::test]
async fn no_element_is_operated_into_a_question_to_the_user() {
    let mut desk = desk();
    let element = desk.field;
    let steps = [
        Step::PressElement { element },
        Step::SetElementText {
            element,
            text: "never".into(),
        },
    ];
    for step in steps {
        let (hold, held) = std::sync::mpsc::channel();
        let path = desk.directory.path().to_owned();
        desk.screen.while_searching(move |_| {
            let taken = crate::DeviceHold::take_in(&path).expect("it can be held");
            hold.send(taken).expect("the test waits");
        });
        let report = desk.hands.run(std::slice::from_ref(&step), None).await;
        assert_eq!(failure(&report), Some((0, "paused")));
        drop(held);
    }
    assert_eq!(desk.screen.text(element), "");
}

#[tokio::test]
async fn with_shift_the_case_of_a_key_does_not_matter() {
    let mut desk = desk();
    let keys = |letter| Step::Keys {
        keys: vec![Key::Shift, Key::Character(letter)],
    };
    let report = desk.run(&[click(FIELD), keys('a'), keys('A')]).await;
    assert_eq!(failure(&report), None);
    assert_eq!(desk.screen.text(desk.field), "AA");
}

#[tokio::test]
async fn a_position_needs_the_last_picture() {
    let mut desk = desk();
    let first = desk.picture().await.id;
    let report = desk.hands.run(&[click(FIELD)], None).await;
    assert_eq!(failure(&report), Some((0, "picture_required")));
    let _second = desk.picture().await;
    let report = desk.hands.run(&[click(FIELD)], Some(first)).await;
    assert_eq!(failure(&report), Some((0, "picture_outdated")));
    assert_eq!(desk.screen.inputs(), []);
}

#[tokio::test]
async fn a_place_that_looks_different_is_not_clicked() {
    let mut desk = desk();
    let picture = desk.picture().await.id;
    desk.screen.repaint();
    for step in [
        click(BESIDE),
        Step::Move { to: BESIDE },
        Step::Drag {
            from: FIELD,
            to: BESIDE,
        },
        Step::Scroll {
            at: BESIDE,
            right: 0,
            down: 3,
        },
    ] {
        let report = desk
            .hands
            .run(std::slice::from_ref(&step), Some(picture))
            .await;
        assert_eq!(failure(&report), Some((0, "picture_outdated")), "{step:?}");
    }
    assert_eq!(desk.screen.inputs(), []);
}

/// The second click of a series meets the picture from before the first.
#[tokio::test]
async fn a_change_by_an_earlier_step_counts_too() {
    let mut desk = desk();
    let steps = [click(FIELD), typed("a long word here"), click(FIELD)];
    let report = desk.run(&steps).await;
    assert_eq!(failure(&report), Some((2, "picture_outdated")));
    assert_eq!(desk.screen.clicks(desk.field), 1);
}

#[tokio::test]
async fn a_lost_first_movement_is_repeated() {
    let mut desk = desk();
    desk.screen.lose_moves(1);
    let report = desk.run(&[click(FIELD)]).await;
    assert_eq!(failure(&report), None);
    assert_eq!(desk.screen.clicks(desk.field), 1);
}

#[tokio::test]
async fn nothing_is_pressed_when_the_pointer_does_not_arrive() {
    let mut desk = desk();
    desk.screen.lose_moves(3);
    let report = desk.run(&[click(FIELD)]).await;
    assert_eq!(failure(&report), Some((0, "pointer_not_there")));
    assert!(!desk.pressed(), "{:?}", desk.screen.inputs());
}

#[tokio::test]
async fn a_drag_holds_the_button_from_start_to_end() {
    let mut desk = desk();
    let report = desk
        .run(&[Step::Drag {
            from: FIELD,
            to: BESIDE,
        }])
        .await;
    assert_eq!(failure(&report), None);
    let inputs = desk.screen.inputs();
    let down = Input::Button(Button::Left, Press::Down);
    let up = Input::Button(Button::Left, Press::Up);
    let place = |what| inputs.iter().position(|input| *input == what);
    assert_eq!(inputs[0], Input::Moved(200.0, 120.0));
    assert_eq!(place(down), Some(1));
    assert_eq!(place(up), Some(inputs.len() - 1));
    assert_eq!(inputs[inputs.len() - 2], Input::Moved(600.0, 500.0));
}

#[tokio::test]
async fn nothing_follows_a_stop_between_two_keys() {
    let mut desk = desk();
    let control = desk.control.clone();
    // Three keys, each down and up, and the fourth down.
    desk.screen.after_inputs(7, move |_| control.stop());
    let report = desk.hands.run(&letters(&"x".repeat(5000)), None).await;
    assert_eq!(failure(&report), Some((3, "stopped")));
    let _ = desk.hands.release_all().await;
    let inputs = desk.screen.inputs();
    assert_eq!(inputs.len(), 8, "only the release follows");
    assert_eq!(inputs[7], Input::Key(Key::Character('x'), Press::Up));
    assert!(!desk.screen.holds_anything());
}

#[tokio::test]
async fn a_pause_before_a_series_is_not_put_down_to_its_text() {
    let mut desk = desk();
    let steps = [click(FIELD), Step::Type { text: "x".into() }];
    let picture = desk.picture().await.id;
    desk.control.user_moved();
    let failed = desk.hands.run(&steps, Some(picture)).await.failed;
    let failed = failed.expect("a failure");
    assert_eq!((failed.step, failed.error), (0, Error::Paused));
}

/// A step before the text switched the keyboard to another layout.
#[tokio::test(start_paused = true)]
async fn a_text_the_keyboard_no_longer_writes_is_not_begun() {
    let mut desk = desk();
    let text = format!("{}ü", "x".repeat(150));
    let steps = [
        Step::Keys {
            keys: vec![Key::Super],
        },
        typed(&text),
    ];
    let switch = |screen: &StandIn| screen.only_writes(Some("x"));
    desk.screen.after_inputs(1, switch);
    let report = desk.hands.run(&steps, None).await;
    assert_eq!(failure(&report), Some((1, "invalid_step")));
    let typed = |input: &Input| matches!(input, Input::Text(_));
    assert!(!desk.screen.inputs().iter().any(typed));
}

/// The user switched it.
#[tokio::test(start_paused = true)]
async fn a_text_that_ends_in_the_middle_says_so() {
    let mut desk = desk();
    let text = format!("{}ü", "x".repeat(150));
    desk.screen.after_inputs(1, |s| s.only_writes(Some("x")));
    let report = desk.hands.run(&[typed(&text)], None).await;
    assert_eq!(desk.screen.inputs().len(), 1);
    let error = report.failed.expect("a failure").error.to_string();
    assert!(error.contains("part of it is there already"), "{error}");
    assert!(error.ends_with("every character of the text"), "{error}");
}

/// One key after the other once brought down the desktop of a user.
#[tokio::test(start_paused = true)]
async fn a_text_goes_in_pieces_with_pauses() {
    let mut desk = desk();
    let line = "ä".repeat(220);
    let begun = tokio::time::Instant::now();
    let report = desk
        .hands
        .run(&[typed(&format!("{line}\r\nb\tc"))], None)
        .await;
    assert_eq!(failure(&report), None);
    let key = |key| [Input::Key(key, Press::Down), Input::Key(key, Press::Up)];
    let text = |text: &str| Input::Text(text.into());
    let mut expected = vec![text(&line[..200]), text(&line[..200]), text(&line[..40])];
    expected.extend(key(Key::Enter));
    expected.push(text("b"));
    expected.extend(key(Key::Tab));
    expected.push(text("c"));
    assert_eq!(desk.screen.inputs(), expected);
    assert!(
        begun.elapsed() >= 5 * AFTER_TEXT + 2 * BETWEEN,
        "{:?}",
        begun.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn at_most_one_piece_of_a_text_follows_a_stop() {
    let mut desk = desk();
    let control = desk.control.clone();
    desk.screen.after_inputs(2, move |_| control.stop());
    let report = desk.hands.run(&[typed(&"x".repeat(5000))], None).await;
    assert_eq!(failure(&report), Some((0, "stopped")));
    assert_eq!(desk.screen.inputs().len(), 2);
}

/// Else many series, each given up at once, would type without any pause.
#[tokio::test(start_paused = true)]
async fn the_pause_after_a_text_outlives_its_series() {
    let mut desk = desk();
    let text = [typed("x")];
    for _ in 0..10 {
        let series = desk.hands.run(&text, None);
        let given_up = tokio::time::timeout(Duration::from_millis(1), series).await;
        assert!(given_up.is_err());
    }
    assert_eq!(desk.screen.inputs().len(), 1);
    let report = desk.hands.run(&text, None).await;
    assert_eq!(failure(&report), None);
    assert_eq!(desk.screen.inputs().len(), 2);
}

/// Which key writes a character is asked of the system, which may take a while.
#[tokio::test]
async fn no_key_goes_down_into_a_question_to_the_user() {
    let mut desk = desk();
    let (hold, held) = std::sync::mpsc::channel();
    let path = desk.directory.path().to_owned();
    desk.screen.while_searching(move |_| {
        let taken = crate::DeviceHold::take_in(&path).expect("it can be held");
        hold.send(taken).expect("the test waits");
    });
    let keys = [Step::Keys {
        keys: vec![Key::Character('x')],
    }];
    let report = desk.hands.run(&keys, None).await;
    assert_eq!(failure(&report), Some((0, "paused")));
    assert_eq!(desk.screen.inputs(), []);
    drop(held);
    let report = desk.hands.run(&keys, None).await;
    assert_eq!(failure(&report), None);
}

/// Else others would be told that nothing comes any more, and then the text would come.
#[tokio::test(start_paused = true)]
async fn an_access_with_something_still_on_its_way_is_given_up() {
    let mut desk = desk();
    assert_eq!(desk.hands.release_all().await, Ok(()));
    assert!(desk.control.has_screen());
    desk.screen.hang(true);
    let text = [typed("x")];
    let series = desk.hands.run(&text, None);
    let given_up = tokio::time::timeout(Duration::from_millis(1), series).await;
    assert!(given_up.is_err());
    assert!(desk.hands.release_all().await.is_err());
    assert!(!desk.control.has_screen());
}

/// Many short texts are as bad as a long one.
#[tokio::test(start_paused = true)]
async fn too_much_text_is_refused_before_anything_is_written() {
    let mut desk = desk();
    let long = "x".repeat(PIECE * MOST_PIECES + 1);
    let lines = "x\n".repeat(MOST_PIECES / 2 + 1);
    let many = vec![typed("x"); MOST_PIECES + 1];
    let last = MOST_PIECES;
    for (steps, at) in [
        (vec![typed(&long)], 0),
        (vec![typed(&lines)], 0),
        (many, last),
    ] {
        let report = desk.hands.run(&steps, None).await;
        assert_eq!(refusal(&report), Some((at, "invalid_step")));
    }
    let report = desk.hands.run(&[typed("a"), typed("b\u{7}")], None).await;
    assert_eq!(refusal(&report), Some((1, "invalid_step")));
    assert_eq!(desk.screen.inputs(), []);
    let most = "x".repeat(PIECE * MOST_PIECES);
    let report = desk.hands.run(&[typed(&most)], None).await;
    assert_eq!(failure(&report), None);
}

#[tokio::test]
async fn the_user_who_moves_the_pointer_pauses_a_drag() {
    let mut desk = desk();
    desk.screen
        .after_inputs(4, |screen| screen.user_moves(5.0, 5.0));
    let report = desk
        .run(&[Step::Drag {
            from: FIELD,
            to: BESIDE,
        }])
        .await;
    assert_eq!(failure(&report), Some((0, "paused")));
    let _ = desk.hands.release_all().await;
    assert!(!desk.screen.holds_anything());
}

/// A question is open somewhere: the agent waits, and goes on without a resume when it is answered.
#[tokio::test]
async fn nothing_goes_through_while_somebody_holds_the_device() {
    let mut desk = desk();
    let (sender, holds) = std::sync::mpsc::channel();
    let directory = desk.directory.path().to_owned();
    desk.screen.after_inputs(3, move |_| {
        let _ = sender.send(crate::DeviceHold::take_in(&directory));
    });
    let report = desk.hands.run(&letters("abcdef"), None).await;
    let hold = holds.recv().expect("it was taken").expect("it is held");
    assert_eq!(failure(&report), Some((2, "paused")));
    let _ = desk.hands.release_all().await;
    assert_eq!(desk.screen.inputs().len(), 4, "only the release followed");
    assert_eq!(
        desk.hands.look(Look::default()).await.err(),
        Some(Error::Paused)
    );
    drop(hold);
    let report = desk.hands.run(&[typed("a")], None).await;
    assert_eq!(failure(&report), None);
}

#[tokio::test]
async fn an_access_that_cannot_release_a_key_is_given_up() {
    let mut desk = desk();
    let control = desk.control.clone();
    desk.screen.after_inputs(1, move |screen| {
        screen.hang(true);
        control.pause();
    });
    let report = desk.hands.run(&letters("abc"), None).await;
    assert_eq!(failure(&report), Some((0, "paused")));
    assert!(desk.hands.release_all().await.is_err());
    assert_eq!(
        desk.control.may_act(desk.control.turn()),
        Err(Error::Stopped)
    );
    assert!(!desk.control.has_screen());
}

#[tokio::test]
async fn steps_that_make_no_sense_are_refused() {
    let mut desk = desk();
    let clicks = |count| Step::Click {
        at: FIELD,
        button: Button::Left,
        count,
    };
    let keys = |keys: &[Key]| Step::Keys {
        keys: keys.to_vec(),
    };
    for step in [
        clicks(0),
        clicks(4),
        click(Point { x: 800, y: 0 }),
        keys(&[]),
        keys(&[Key::Function(25)]),
        keys(&[Key::Shift, Key::Shift]),
    ] {
        let report = desk.run(std::slice::from_ref(&step)).await;
        assert_eq!(failure(&report), Some((0, "invalid_step")), "{step:?}");
    }
    assert!(!desk.pressed());
}

#[tokio::test]
async fn elements_are_operated_without_the_pointer() {
    let mut desk = desk();
    let element = desk.field;
    let set = Step::SetElementText {
        element,
        text: "Hello".into(),
    };
    let report = desk
        .hands
        .run(&[Step::PressElement { element }, set.clone()], None)
        .await;
    assert_eq!(report.done, 2);
    assert_eq!(report.changed, None, "there is no picture to compare with");
    assert_eq!(desk.screen.text(element), "Hello");
    desk.screen.remove_field(element);
    let report = desk.hands.run(&[set], None).await;
    assert_eq!(failure(&report), Some((0, "element_gone")));
}

#[tokio::test]
async fn a_password_has_no_value() {
    let mut desk = desk();
    let window = desk.screen.add_window("Sign in");
    let area = Region {
        x: 400,
        y: 100,
        width: 100,
        height: 40,
    };
    let password = desk
        .screen
        .add_field(window, Kind::Password, "Password", area);
    let text = "correct horse".to_owned();
    let set = Step::SetElementText {
        element: password,
        text,
    };
    desk.hands.run(&[set], None).await;
    let elements = desk.hands.elements(Some(window)).await.expect("a list");
    let values: Vec<_> = elements
        .iter()
        .map(|element| (element.id, element.secret, element.value.as_deref()))
        .collect();
    assert_eq!(values, [(password, true, None)]);
}

#[tokio::test]
async fn an_unchanged_screen_brings_no_new_picture() {
    let mut desk = desk();
    let picture = desk.picture().await.id;
    let again = desk.hands.look(Look::default()).await;
    assert!(
        matches!(again, Ok(LookResult::Unchanged(id)) if id == picture),
        "{again:?}"
    );
    let smaller = Look {
        fit: Some((400, 400)),
        ..Look::default()
    };
    let smaller = desk.hands.look(smaller).await;
    assert!(matches!(smaller, Ok(LookResult::Picture(_))), "{smaller:?}");
    desk.screen.repaint();
    let changed = desk.hands.look(Look::default()).await;
    assert!(matches!(changed, Ok(LookResult::Picture(_))), "{changed:?}");
}

#[tokio::test]
async fn waiting_ends_with_a_change_or_with_the_time() {
    let mut desk = desk();
    let screen = desk.screen.clone();
    let painter = tokio::spawn(async move {
        sleep(Duration::from_millis(150)).await;
        screen.repaint();
    });
    let wait = |millis| Step::Wait {
        at_most: Duration::from_millis(millis),
    };
    let begun = Instant::now();
    let report = desk.run(&[wait(8000)]).await;
    painter.await.expect("the painter ends");
    assert_eq!((report.done, report.changed), (1, Some(true)));
    assert!(
        begun.elapsed() < Duration::from_secs(4),
        "{:?}",
        begun.elapsed()
    );
    let report = desk.run(&[wait(150)]).await;
    assert_eq!((report.done, report.changed), (1, Some(false)));
}

/// Whoever paused wants the old series gone, however soon it goes on.
#[tokio::test]
async fn a_series_does_not_survive_a_short_pause() {
    let mut desk = desk();
    let control = desk.control.clone();
    desk.screen.after_inputs(3, move |_| {
        control.pause();
        control.resume().expect("it goes on");
    });
    let report = desk.hands.run(&letters("abcdef"), None).await;
    assert_eq!(failure(&report), Some((1, "paused")));
    let _ = desk.hands.release_all().await;
    let report = desk.hands.run(&[typed("a")], None).await;
    assert_eq!(failure(&report), None);
}

#[tokio::test]
async fn waiting_ends_in_time_when_the_system_shows_nothing() {
    let mut desk = desk();
    let picture = desk.picture().await.id;
    desk.screen.hang(true);
    let wait = [Step::Wait {
        at_most: Duration::from_millis(50),
    }];
    let run = desk.hands.run(&wait, Some(picture));
    let report = tokio::time::timeout(Duration::from_secs(5), run).await;
    let report = report.expect("the wait has an end");
    assert_eq!((report.done, report.changed), (1, None));
}

#[tokio::test]
async fn the_windows_are_listed_with_what_is_in_the_front_one() {
    let mut desk = desk();
    let sheet = desk.screen.add_window("Sheet");
    let area = Region {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    };
    let gone = desk.screen.add_field(sheet, Kind::Button, "Old", area);
    desk.screen.remove_field(gone);
    let cell = desk.screen.add_field(sheet, Kind::Text, "Cell", area);
    assert_ne!(gone, cell, "a number is never given twice");
    let elements = desk.hands.elements(None).await.expect("a list");
    let names = |elements: &[Element]| -> Vec<String> {
        elements
            .iter()
            .map(|element| element.name.clone())
            .collect()
    };
    assert_eq!(names(&elements), ["Letter", "Sheet", "Cell"]);
    let element = elements[0].id;
    desk.hands
        .run(&[Step::PressElement { element }], None)
        .await;
    let elements = desk.hands.elements(None).await.expect("a list");
    assert_eq!(names(&elements), ["Sheet", "Letter", "Text"]);
}

#[tokio::test]
async fn a_click_hits_the_front_window() {
    let mut desk = desk();
    let sheet = desk.screen.add_window("Sheet");
    let area = Region {
        x: 100,
        y: 100,
        width: 200,
        height: 40,
    };
    let cell = desk.screen.add_field(sheet, Kind::Text, "Cell", area);
    desk.run(&[click(FIELD)]).await;
    let clicks = |desk: &Desk| (desk.screen.clicks(desk.field), desk.screen.clicks(cell));
    assert_eq!(clicks(&desk), (0, 1));
    let elements = desk.hands.elements(None).await.expect("a list");
    let letter = elements.iter().find(|element| element.name == "Letter");
    let element = letter.expect("the window is listed").id;
    desk.run(&[Step::PressElement { element }]).await;
    let report = desk.run(&[click(FIELD), typed("a")]).await;
    assert_eq!(failure(&report), None);
    assert_eq!(clicks(&desk), (1, 1));
    assert_eq!(desk.screen.text(desk.field), "a");
}
