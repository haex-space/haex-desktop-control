//! Names the elements of windows and operates them, on a thread of its own: a program that hangs holds up whoever asks it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tokio::sync::oneshot;

use super::sys;
use super::sys::elements::{Automation, Found, Reach, Window, front, windows};
use super::watch::Watcher;
use crate::backend::MayAct;
use crate::error::Error;
use crate::types::{Element, ElementId, WindowId};

/// So many lists back, an element is still known. A program may make thousands of them.
const LISTS: u64 = 20;

/// An element and where its middle is, in pixels of the whole desktop.
pub(super) type Placed = (Element, Option<(i32, i32)>);

/// Holds the title of the window again.
const TITLE_BAR: i32 = 50037;

/// How long a program may hold up a call. The thread may wait longer for it.
const PATIENCE: Duration = Duration::from_secs(10);

type Job = Box<dyn FnOnce(&mut Known) + Send>;

/// Dropping it ends the thread, after what it does at the moment.
pub(super) struct Elements {
    jobs: mpsc::Sender<Job>,
    watcher: Arc<Watcher>,
}

impl Elements {
    pub(super) fn start(watcher: Arc<Watcher>) -> Result<Self, Error> {
        let (jobs, work) = mpsc::channel::<Job>();
        let (tell, told) = mpsc::channel();
        std::thread::Builder::new()
            .name("haex-desktop-elements".into())
            .spawn(move || {
                let mut known = match Automation::new() {
                    Ok(automation) => Known::new(automation),
                    Err(error) => return drop(tell.send(Err(error))),
                };
                let _ = tell.send(Ok(()));
                while let Ok(job) = work.recv() {
                    job(&mut known);
                }
            })
            .map_err(Error::system)?;
        told.recv().map_err(|_| ended())??;
        Ok(Self { jobs, watcher })
    }

    /// `what` may ask whether somebody still waits. Given up before its turn, nothing is done.
    async fn ask<T: Send + 'static>(
        &self,
        what: impl FnOnce(&mut Known, &dyn Fn() -> bool) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let (answer, answered) = oneshot::channel();
        let job = move |known: &mut Known| {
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

    /// `what` gets a question to ask right before it does something, because all before that may take long.
    async fn operate(
        &self,
        may_act: MayAct,
        what: impl FnOnce(&Known, &dyn Fn() -> Result<(), Error>) -> Result<(), Error> + Send + 'static,
    ) -> Result<(), Error> {
        let watcher = self.watcher.clone();
        self.ask(move |known, waited_for| {
            let mouse = watcher.watch.operating();
            let go = || {
                if !waited_for() {
                    return Err(Error::Stopped);
                }
                // Windows would let this through. But as with input, nothing goes on behind a window with higher rights.
                sys::reaches_front()?;
                may_act()?;
                mouse.go();
                Ok(())
            };
            let done = what(known, &go);
            if mouse.wanted_mouse() {
                return Err(Error::InvalidStep {
                    what: "Windows wanted to click on this element, which was held back. It may have worked all the same: look \
                           first, and click at its position if it did not"
                        .into(),
                });
            }
            done
        })
        .await
    }

    pub(super) async fn list(&self, window: Option<WindowId>) -> Result<Vec<Placed>, Error> {
        self.ask(move |known, _| known.list(window)).await
    }

    pub(super) async fn press(&self, element: ElementId, may_act: MayAct) -> Result<(), Error> {
        self.operate(may_act, move |known, go| {
            match known.items.get(&element.0) {
                Some(Item::Window { window, title, .. }) => {
                    window.reaches()?;
                    // Another document may be in it by now.
                    let go = || {
                        if window.title() != *title {
                            return Err(Error::ElementGone);
                        }
                        go()
                    };
                    known.automation.raise(*window, &go)
                }
                Some(Item::Element { window, reach, .. }) => {
                    window.reaches()?;
                    reach.press(go)
                }
                None => Err(Error::ElementGone),
            }
        })
        .await
    }

    pub(super) async fn set_text(
        &self,
        element: ElementId,
        text: &str,
        may_act: MayAct,
    ) -> Result<(), Error> {
        let text = text.to_owned();
        self.operate(may_act, move |known, go| {
            match known.items.get(&element.0) {
                Some(Item::Element { window, reach, .. }) => {
                    window.reaches()?;
                    reach.set_text(&text, go)
                }
                Some(Item::Window { .. }) => Err(Error::InvalidStep {
                    what: "a window takes no text".into(),
                }),
                None => Err(Error::ElementGone),
            }
        })
        .await
    }
}

fn ended() -> Error {
    Error::system("the thread for the elements ended")
}

enum Item {
    Window {
        window: Window,
        title: String,
        /// The last list it was in.
        list: u64,
    },
    Element {
        window: Window,
        reach: Reach,
        /// The last list it was in.
        list: u64,
    },
}

/// What names a thing for the system.
#[derive(PartialEq, Eq, Hash)]
enum Number {
    /// With its title.
    Window(Window, String),
    Element(Mark),
}

/// Lives on the thread, together with everything of the system.
struct Known {
    /// Goes before the system's interface does.
    items: HashMap<u64, Item>,
    ids: HashMap<Number, u64>,
    last: u64,
    lists: u64,
    automation: Automation,
}

impl Known {
    fn new(automation: Automation) -> Self {
        Self {
            items: HashMap::new(),
            ids: HashMap::new(),
            last: 0,
            lists: 0,
            automation,
        }
    }

    fn name(&mut self, number: Number, item: Item) -> u64 {
        let last = &mut self.last;
        let id = *self.ids.entry(number).or_insert_with(|| {
            *last += 1;
            *last
        });
        self.items.insert(id, item);
        id
    }

    fn window(&mut self, window: Window) -> Element {
        let title = window.title();
        let item = Item::Window {
            window,
            title: title.clone(),
            list: self.lists,
        };
        let id = self.name(Number::Window(window, title.clone()), item);
        shown(id, title)
    }

    fn list(&mut self, window: Option<WindowId>) -> Result<Vec<Placed>, Error> {
        self.lists += 1;
        let mut all = Vec::new();
        let inside = match window {
            Some(id) => {
                // A new title makes no other window of it here.
                let Some(Item::Window { window, list, .. }) = self.items.get_mut(&id.0) else {
                    return Err(Error::ElementGone);
                };
                *list = self.lists;
                let window = *window;
                window.reaches()?;
                Some((window, id, self.automation.list(window)?))
            }
            None => {
                let front = front();
                let mut windows = windows()?;
                // The desktop itself, for example, is none a user would name.
                windows.extend(front.filter(|front| !windows.contains(front)));
                let mut of = None;
                for window in windows {
                    let shown = self.window(window);
                    if Some(window) == front {
                        of = Some(shown.window);
                    }
                    all.push((shown, None));
                }
                // The names of the windows are worth something without it too.
                front.zip(of).and_then(|(front, of)| {
                    front.reaches().ok()?;
                    Some((front, of, self.automation.list(front).ok()?))
                })
            }
        };
        if let Some((window, of, found)) = inside {
            let mark = |one: &Found| Mark {
                window,
                number: one.number.clone(),
                kind: one.kind,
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
    fn take(&mut self, mark: Mark, of: WindowId, found: Found) -> Option<Placed> {
        let empty = found.name.trim().is_empty() && found.value.as_deref().unwrap_or("").is_empty();
        if found.kind == TITLE_BAR || empty && !found.press && !found.set_text && !found.secret {
            return None;
        }
        let item = Item::Element {
            window: mark.window,
            reach: found.element,
            list: self.lists,
        };
        let ways = [(found.press, "press"), (found.set_text, "set text")];
        let element = Element {
            id: ElementId(self.name(Number::Element(mark), item)),
            window: of,
            role: role(found.kind, found.secret).into(),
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
        let lists = self.lists;
        self.items.retain(|_, item| match item {
            Item::Window {
                window,
                title,
                list,
            } => window.is_there() && (*list + LISTS > lists || window.title() == *title),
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
struct Mark {
    window: Window,
    number: Vec<i32>,
    kind: i32,
    name: String,
    middle: Option<(i32, i32)>,
}

/// Leaves out what is there twice, as a menu that is found with its window and by itself.
fn once<T>(found: Vec<T>, mark: impl Fn(&T) -> Mark) -> Vec<(Mark, T)> {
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

/// By the numbers of the control types, which Windows never changes: its own words are in the language of the user.
fn role(kind: i32, secret: bool) -> &'static str {
    const ROLES: [&str; 41] = [
        "button",
        "calendar",
        "check box",
        "combo box",
        "text field",
        "link",
        "image",
        "list item",
        "list",
        "menu",
        "menu bar",
        "menu item",
        "progress bar",
        "radio button",
        "scroll bar",
        "slider",
        "spinner",
        "status bar",
        "tab list",
        "tab",
        "text",
        "toolbar",
        "tooltip",
        "tree",
        "tree item",
        "custom",
        "group",
        "thumb",
        "grid",
        "row",
        "document",
        "split button",
        "window",
        "pane",
        "header",
        "header item",
        "table",
        "title bar",
        "separator",
        "zoom",
        "app bar",
    ];
    if secret {
        return "password field";
    }
    let index = usize::try_from(kind - 50000).ok();
    index
        .and_then(|index| ROLES.get(index))
        .unwrap_or(&"custom")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(number: &[i32], kind: i32, name: &str, x: i32) -> Mark {
        Mark {
            window: Window::default(),
            number: number.to_vec(),
            kind,
            name: name.into(),
            middle: Some((x, 0)),
        }
    }

    #[test]
    fn only_what_is_the_same_in_everything_is_left_out() {
        let found = [
            mark(&[1], 0, "Save", 0),
            mark(&[1], 0, "Delete", 0),
            mark(&[1], 0, "Delete", 9),
            mark(&[1], 1, "Delete", 9),
            mark(&[], 0, "Delete", 9),
        ];
        let twice = [&found[..], &found[..]].concat();
        let left = once(twice, Clone::clone);
        assert!(left.into_iter().map(|(mark, _)| mark).eq(found));
    }

    #[test]
    fn roles_follow_the_numbers_of_the_system() {
        let known = [
            (50000, "button"),
            (50004, "text field"),
            (50011, "menu item"),
            (50020, "text"),
            (50030, "document"),
            (50032, "window"),
            (50040, "app bar"),
            (50041, "custom"),
            (0, "custom"),
        ];
        for (kind, name) in known {
            assert_eq!(role(kind, false), name);
        }
        assert_eq!(role(50004, true), "password field");
    }
}
