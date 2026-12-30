//! What becomes of the elements that a system tells of.

use super::*;

fn mark(number: &[i32], role: &'static str, name: &str, x: i32) -> Mark<(), Vec<i32>> {
    Mark {
        window: (),
        number: number.to_vec(),
        role,
        secret: false,
        name: name.into(),
        middle: Some((x, 0)),
    }
}

#[test]
fn a_text_that_is_not_taken_is_noticed() {
    let old = || Some("old".to_string());
    assert!(took(old(), "new", || Some("new".into())).is_ok());
    assert!(took(old(), "1", || Some("1,00".into())).is_ok());
    assert!(took(old(), "old", old).is_ok());
    assert!(took(None, "secret", || panic!("must not be read")).is_ok());
    let kept = took(old(), "new", old);
    assert!(matches!(kept, Err(Error::InvalidStep { .. })), "{kept:?}");
    let unknown = took(old(), "new", || None);
    assert!(matches!(unknown, Err(Error::System(_))), "{unknown:?}");
}

/// Every window takes a while to say that it is there.
#[derive(Default)]
struct Slow {
    front: Option<u32>,
}

impl Desk for Slow {
    type Window = u32;
    type Number = u32;
    type Reach = ();

    fn new() -> Result<Self, Error> {
        Ok(Self::default())
    }

    fn front(&self) -> Option<u32> {
        self.front
    }

    fn windows(&self) -> Result<Vec<u32>, Error> {
        Ok((0..100).collect())
    }

    fn title(&self, window: &u32) -> String {
        window.to_string()
    }

    fn is_there(&self, _: &u32) -> bool {
        std::thread::sleep(Duration::from_millis(100));
        true
    }

    fn reaches(&self, _: &u32) -> Result<(), Error> {
        Ok(())
    }

    fn list(&self, _: &u32, go: Go) -> Result<Vec<Found<Self>>, Error> {
        go().map(|()| Vec::new())
    }

    fn raise(&self, _: &u32, go: Go) -> Result<(), Error> {
        go()
    }

    fn press(&self, (): &(), go: Go) -> Result<(), Error> {
        go()
    }

    fn set_text(&self, (): &(), _: &str, go: Go) -> Result<(), Error> {
        go()
    }
}

#[test]
fn windows_that_answer_slowly_hold_up_no_list() {
    let mut known = Known::new(Slow::default());
    let begun = Instant::now();
    let listed = known.list(None, &|| Ok(())).expect("they are listed");
    assert!(begun.elapsed() < FORGETTING * 3, "{:?}", begun.elapsed());
    assert_eq!(known.items.len(), listed.len(), "none is forgotten");
}

#[test]
fn a_list_that_may_not_go_on_says_so() {
    let mut known = Known::new(Slow { front: Some(1) });
    let refused = known.list(None, &|| Err(Error::Paused));
    assert!(matches!(refused, Err(Error::Paused)));
    let other = known.list(None, &|| Err(Error::ElementGone));
    assert!(other.is_ok(), "the windows are worth something without it");
}

#[test]
fn long_texts_are_cut_between_characters() {
    assert_eq!(cut("ä"), "ä");
    let long = "ä".repeat(LONGEST + 1);
    assert_eq!(cut(&long), "ä".repeat(LONGEST) + "…");
}

#[test]
fn only_what_is_the_same_in_everything_is_left_out() {
    let found = [
        mark(&[1], "button", "Save", 0),
        mark(&[1], "button", "Delete", 0),
        mark(&[1], "button", "Delete", 9),
        mark(&[1], "link", "Delete", 9),
        mark(&[], "button", "Delete", 9),
    ];
    let twice = [&found[..], &found[..]].concat();
    let left = once(twice, Clone::clone);
    assert!(left.into_iter().map(|(mark, _)| mark).eq(found));
}
