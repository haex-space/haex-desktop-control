//! Names the elements of windows and remembers them, on a thread of its own: a program that hangs holds up whoever asks it.
//! What a system tells of its windows and does with them comes from a [`Desk`].

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::error::Error;
use crate::types::{Element, ElementId, WindowId};

/// So many lists back, an element is still known. A program may make thousands of them.
const LISTS: u64 = 20;

/// A list has at most so many elements.
pub(crate) const MOST: usize = 3000;
/// Longer texts are cut.
pub(crate) const LONGEST: usize = 4000;
/// How long a program may take until something it was asked for shows.
const SOON: Duration = Duration::from_millis(500);

/// How long all windows together may take to say that they are still there. The next list asks the others.
const FORGETTING: Duration = Duration::from_secs(1);

/// Holds the title of the window again.
pub(crate) const TITLE_BAR: &str = "title bar";

/// How long a program may hold up a call. The thread may wait longer for it.
const PATIENCE: Duration = Duration::from_secs(10);

/// An element and where its middle is, in the units of the system for the whole desktop.
pub(crate) type Placed = (Element, Option<(i32, i32)>);

/// Asked right before something is done: getting there may take long.
pub(crate) type Go<'a> = &'a dyn Fn() -> Result<(), Error>;

/// The system's interface for assistive tools. It lives on the thread and never leaves it.
pub(crate) trait Desk: Sized + 'static {
    /// Must not name another window after this one is gone.
    type Window: Clone + Eq + Hash;
    /// Should differ from that of every other element, but not every program keeps to that.
    type Number: Clone + Eq + Hash;
    /// The way to one element.
    type Reach;

    fn new() -> Result<Self, Error>;

    /// The window the user works in.
    fn front(&self) -> Option<Self::Window>;

    /// The windows a user would name, the front one first.
    fn windows(&self) -> Result<Vec<Self::Window>, Error>;

    fn title(&self, window: &Self::Window) -> String;

    fn is_there(&self, window: &Self::Window) -> bool;

    /// Refused for a window that this program may not operate.
    fn reaches(&self, window: &Self::Window) -> Result<(), Error>;

    /// What is in a window, and in the menus and lists that hang on it. `go` is asked before a program is told to show them.
    fn list(&self, window: &Self::Window, go: Go) -> Result<Vec<Found<Self>>, Error>;

    /// Brings a window to the front.
    fn raise(&self, window: &Self::Window, go: Go) -> Result<(), Error>;

    fn press(&self, element: &Self::Reach, go: Go) -> Result<(), Error>;

    fn set_text(&self, element: &Self::Reach, text: &str, go: Go) -> Result<(), Error>;
}

/// What a program tells of one element.
pub(crate) struct Found<D: Desk> {
    pub(crate) reach: D::Reach,
    pub(crate) number: D::Number,
    pub(crate) role: &'static str,
    pub(crate) name: String,
    pub(crate) secret: bool,
    pub(crate) value: Option<String>,
    pub(crate) press: bool,
    pub(crate) set_text: bool,
    pub(crate) middle: Option<(i32, i32)>,
}

pub(crate) fn cut(text: &str) -> String {
    match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

/// Gives a program a moment.
pub(crate) fn soon(mut is: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + SOON;
    while !is() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(SOON / 20);
    }
    true
}

pub(crate) fn invalid(what: &str) -> Error {
    Error::InvalidStep { what: what.into() }
}

pub(crate) fn untold() -> Error {
    Error::system("the program does not tell whether it took the text. Look before you go on")
}

/// Whether a program took the text it was given: some say yes and do nothing. `before` is missing where it must not be read, and
/// `now` gives nothing if the program does not tell.
pub(crate) fn took(
    before: Option<String>,
    text: &str,
    now: impl Fn() -> Option<String>,
) -> Result<(), Error> {
    let Some(old) = before.filter(|old| old != text) else {
        return Ok(());
    };
    let mut unknown = false;
    let answered = soon(|| {
        let now = now();
        unknown = now.is_none();
        now.is_none_or(|now| now != old)
    });
    if unknown {
        Err(untold())
    } else if answered {
        Ok(())
    } else {
        Err(invalid(
            "the program did not take the text. Press the element and type or choose",
        ))
    }
}

type Job<D> = Box<dyn FnOnce(&mut Known<D>) + Send>;

/// Dropping it ends the thread, after what it does at the moment.
pub(crate) struct Elements<D: Desk> {
    jobs: mpsc::Sender<Job<D>>,
}

impl<D: Desk> Elements<D> {
    pub(crate) fn start() -> Result<Self, Error> {
        let (jobs, work) = mpsc::channel::<Job<D>>();
        let (tell, told) = mpsc::channel();
        std::thread::Builder::new()
            .name("haex-desktop-elements".into())
            .spawn(move || {
                let mut known = match D::new() {
                    Ok(desk) => Known::new(desk),
                    Err(error) => return drop(tell.send(Err(error))),
                };
                let _ = tell.send(Ok(()));
                while let Ok(job) = work.recv() {
                    job(&mut known);
                }
            })
            .map_err(Error::system)?;
        told.recv().map_err(|_| ended())??;
        Ok(Self { jobs })
    }

    /// `what` may ask whether somebody still waits. Given up before its turn, nothing is done.
    pub(crate) async fn ask<T: Send + 'static>(
        &self,
        what: impl FnOnce(&mut Known<D>, &dyn Fn() -> bool) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let (answer, answered) = oneshot::channel();
        let job = move |known: &mut Known<D>| {
            if !answer.is_closed() {
                let done = what(known, &|| !answer.is_closed());
                let _ = answer.send(done);
            }
        };
        self.jobs.send(Box::new(job)).map_err(|_| ended())?;
        let answered = tokio::time::timeout(PATIENCE, answered).await;
        answered
            .map_err(|_| {
                Error::system("a program does not answer. A picture may show what became of it")
            })?
            .map_err(|_| ended())?
    }
}

fn ended() -> Error {
    Error::system("the thread for the elements ended")
}

enum Item<D: Desk> {
    Window {
        window: D::Window,
        title: String,
        /// The last list it was in.
        list: u64,
    },
    Element {
        window: D::Window,
        reach: D::Reach,
        /// The last list it was in.
        list: u64,
    },
}

/// What names a thing for the system.
#[derive(PartialEq, Eq, Hash)]
enum Number<W, N> {
    /// With its title.
    Window(W, String),
    Element(Mark<W, N>),
}

type NumberOf<D> = Number<<D as Desk>::Window, <D as Desk>::Number>;
type MarkOf<D> = Mark<<D as Desk>::Window, <D as Desk>::Number>;

/// Lives on the thread, together with everything of the system.
pub(crate) struct Known<D: Desk> {
    /// Goes before the system's interface does.
    items: HashMap<u64, Item<D>>,
    ids: HashMap<NumberOf<D>, u64>,
    last: u64,
    lists: u64,
    desk: D,
}

impl<D: Desk> Known<D> {
    fn new(desk: D) -> Self {
        Self {
            items: HashMap::new(),
            ids: HashMap::new(),
            last: 0,
            lists: 0,
            desk,
        }
    }

    pub(crate) fn press(&self, element: ElementId, go: Go) -> Result<(), Error> {
        let desk = &self.desk;
        match self.items.get(&element.0) {
            Some(Item::Window { window, title, .. }) => {
                desk.reaches(window)?;
                // Another document may be in it by now.
                let go = || {
                    if desk.title(window) != *title {
                        return Err(Error::ElementGone);
                    }
                    go()
                };
                desk.raise(window, &go)
            }
            Some(Item::Element { window, reach, .. }) => {
                desk.reaches(window)?;
                desk.press(reach, go)
            }
            None => Err(Error::ElementGone),
        }
    }

    pub(crate) fn set_text(&self, element: ElementId, text: &str, go: Go) -> Result<(), Error> {
        match self.items.get(&element.0) {
            Some(Item::Element { window, reach, .. }) => {
                self.desk.reaches(window)?;
                self.desk.set_text(reach, text, go)
            }
            Some(Item::Window { .. }) => Err(Error::InvalidStep {
                what: "a window takes no text".into(),
            }),
            None => Err(Error::ElementGone),
        }
    }

    fn name(&mut self, number: NumberOf<D>, item: Item<D>) -> u64 {
        let last = &mut self.last;
        let id = *self.ids.entry(number).or_insert_with(|| {
            *last += 1;
            *last
        });
        self.items.insert(id, item);
        id
    }

    fn window(&mut self, window: D::Window) -> Element {
        let title = self.desk.title(&window);
        let item = Item::Window {
            window: window.clone(),
            title: title.clone(),
            list: self.lists,
        };
        let id = self.name(Number::Window(window, title.clone()), item);
        shown(id, title)
    }

    pub(crate) fn list(&mut self, window: Option<WindowId>, go: Go) -> Result<Vec<Placed>, Error> {
        self.lists += 1;
        let mut all = Vec::new();
        let inside = match window {
            Some(id) => {
                // A new title makes no other window of it here.
                let Some(Item::Window { window, list, .. }) = self.items.get_mut(&id.0) else {
                    return Err(Error::ElementGone);
                };
                *list = self.lists;
                let window = window.clone();
                self.desk.reaches(&window)?;
                let found = self.desk.list(&window, go)?;
                Some((window, id, found))
            }
            None => {
                let front = self.desk.front();
                let mut windows = self.desk.windows()?;
                // The desktop itself, for example, is none a user would name.
                let other = front.clone().filter(|front| !windows.contains(front));
                windows.extend(other);
                let mut of = None;
                for window in windows {
                    let is_front = front.as_ref() == Some(&window);
                    let shown = self.window(window);
                    if is_front {
                        of = Some(shown.window);
                    }
                    all.push((shown, None));
                }
                // The names of the windows are worth something without it too.
                let reached = front.zip(of);
                match reached.filter(|(front, _)| self.desk.reaches(front).is_ok()) {
                    Some((front, of)) => match self.desk.list(&front, go) {
                        Ok(found) => Some((front, of, found)),
                        // Nobody may go on, so this is no list without the front window.
                        Err(error @ (Error::Paused | Error::Stopped)) => return Err(error),
                        Err(_) => None,
                    },
                    None => None,
                }
            }
        };
        if let Some((window, of, found)) = inside {
            let mark = |one: &Found<D>| Mark {
                window: window.clone(),
                number: one.number.clone(),
                role: one.role,
                secret: one.secret,
                name: one.name.clone(),
                middle: one.middle,
            };
            for (mark, one) in once(found, mark) {
                all.extend(self.take(mark, of, one));
            }
        }
        self.forget();
        Ok(all)
    }

    /// `None` for what only holds other elements together.
    fn take(&mut self, mark: MarkOf<D>, of: WindowId, found: Found<D>) -> Option<Placed> {
        let empty = found.name.trim().is_empty() && found.value.as_deref().unwrap_or("").is_empty();
        if found.role == TITLE_BAR || empty && !found.press && !found.set_text && !found.secret {
            return None;
        }
        let item = Item::Element {
            window: mark.window.clone(),
            reach: found.reach,
            list: self.lists,
        };
        let ways = [(found.press, "press"), (found.set_text, "set text")];
        let element = Element {
            id: ElementId(self.name(Number::Element(mark), item)),
            window: of,
            role: found.role.into(),
            name: found.name,
            value: found.value,
            secret: found.secret,
            actions: ways
                .into_iter()
                .filter(|(there, _)| *there)
                .map(|(_, way)| way.into())
                .collect(),
            position: None,
        };
        Some((element, found.middle))
    }

    fn forget(&mut self) {
        let (lists, desk) = (self.lists, &self.desk);
        let end = Instant::now() + FORGETTING;
        self.items.retain(|_, item| match item {
            Item::Window {
                window,
                title,
                list,
            } => {
                let recent = *list + LISTS > lists;
                // Without a question an old one could be another document by now.
                if Instant::now() >= end {
                    return recent;
                }
                desk.is_there(window) && (recent || desk.title(window) == *title)
            }
            Item::Element { list, .. } => *list + LISTS > lists,
        });
        let items = &self.items;
        self.ids.retain(|_, id| items.contains_key(id));
    }
}

/// What an element is known by: everything that is told of it. A name that was given once must never lead to another element,
/// because the wrong one would be pressed, and some programs give several things the same number. So an element that moved or is
/// called something else gets a new name, and the old one still leads to it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Mark<W, N> {
    window: W,
    number: N,
    role: &'static str,
    secret: bool,
    name: String,
    middle: Option<(i32, i32)>,
}

/// Leaves out what is there twice, as a menu that is found with its window and by itself.
fn once<T, W: Clone + Eq + Hash, N: Clone + Eq + Hash>(
    found: Vec<T>,
    mark: impl Fn(&T) -> Mark<W, N>,
) -> Vec<(Mark<W, N>, T)> {
    let mut seen = HashSet::new();
    let marked = found.into_iter().map(|one| (mark(&one), one));
    marked
        .filter(|(mark, _)| seen.insert(mark.clone()))
        .collect()
}

fn shown(id: u64, name: String) -> Element {
    Element {
        id: ElementId(id),
        window: WindowId(id),
        role: "window".into(),
        name,
        value: None,
        secret: false,
        actions: vec!["press".into()],
        position: None,
    }
}

#[cfg(test)]
mod tests {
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
}
