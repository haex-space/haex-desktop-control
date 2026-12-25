//! Names the elements of windows and operates them, on a thread of its own: a program that hangs holds up whoever asks it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tokio::sync::oneshot;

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
                Some(Item::Window(window)) => {
                    window.reaches()?;
                    known.automation.raise(*window, go)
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
                Some(Item::Window(_)) => Err(Error::InvalidStep {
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
    Window(Window),
    Element {
        window: Window,
        reach: Reach,
        /// The last list it was in.
        list: u64,
    },
}

/// The name of an element and where its middle is.
type Place = (String, Option<(i32, i32)>);

/// What names a thing for the system.
#[derive(PartialEq, Eq, Hash)]
enum Number {
    Window(Window),
    Element {
        window: Window,
        number: Vec<i32>,
        kind: i32,
        /// Name and place, only where several things have the same number: the wrong one must not be pressed.
        apart: Option<Place>,
    },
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

    /// The same thing always has the same name.
    fn name(&mut self, number: Number, item: Item) -> u64 {
        let last = &mut self.last;
        let id = *self.ids.entry(number).or_insert_with(|| {
            *last += 1;
            *last
        });
        self.items.insert(id, item);
        id
    }

    fn list(&mut self, window: Option<WindowId>) -> Result<Vec<Placed>, Error> {
        self.lists += 1;
        let mut all = Vec::new();
        let inside = match window {
            Some(id) => {
                let Some(Item::Window(window)) = self.items.get(&id.0) else {
                    return Err(Error::ElementGone);
                };
                let window = *window;
                window.reaches()?;
                Some((window, self.automation.list(window)?))
            }
            None => {
                let front = front();
                let mut windows = windows()?;
                // The desktop itself, for example, is none a user would name.
                windows.extend(front.filter(|front| !windows.contains(front)));
                for window in windows {
                    let id = self.name(Number::Window(window), Item::Window(window));
                    all.push((shown(id, window), None));
                }
                // The names of the windows are worth something without it too.
                front.and_then(|front| {
                    front.reaches().ok()?;
                    Some((front, self.automation.list(front).ok()?))
                })
            }
        };
        if let Some((window, found)) = inside {
            let of = WindowId(self.name(Number::Window(window), Item::Window(window)));
            let mark = |one: &Found| (one.number.clone(), one.kind, (one.name.clone(), one.middle));
            for (apart, one) in told_apart(found, mark) {
                all.extend(self.take(window, of, apart, one));
            }
        }
        self.forget();
        Ok(all)
    }

    /// `None` for what only holds other elements together.
    fn take(&mut self, window: Window, of: WindowId, apart: bool, found: Found) -> Option<Placed> {
        let empty = found.name.trim().is_empty() && found.value.as_deref().unwrap_or("").is_empty();
        if found.kind == TITLE_BAR || empty && !found.press && !found.set_text && !found.secret {
            return None;
        }
        let item = Item::Element {
            window,
            reach: found.element,
            list: self.lists,
        };
        let number = Number::Element {
            window,
            number: found.number,
            kind: found.kind,
            apart: apart.then(|| (found.name.clone(), found.middle)),
        };
        let ways = [(found.press, "press"), (found.set_text, "set text")];
        let element = Element {
            id: ElementId(self.name(number, item)),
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
            Item::Window(window) => window.is_there(),
            Item::Element { list, .. } => *list + LISTS > lists,
        });
        let items = &self.items;
        self.ids.retain(|_, id| items.contains_key(id));
    }
}

/// Number, kind and place of an element.
type Mark = (Vec<i32>, i32, Place);

/// Leaves out what is there twice, as a menu that is found with its window and by itself. True where its number does not name
/// it: some programs give several things the same one, or none.
fn told_apart<T>(found: Vec<T>, mark: impl Fn(&T) -> Mark) -> Vec<(bool, T)> {
    let mut places: HashMap<(Vec<i32>, i32), HashSet<Place>> = HashMap::new();
    let mut once = Vec::new();
    for one in found {
        let (number, kind, place) = mark(&one);
        if places.entry((number, kind)).or_default().insert(place) {
            once.push(one);
        }
    }
    let apart = |one: &T| {
        let (number, kind, _) = mark(one);
        number.is_empty() || places[&(number, kind)].len() > 1
    };
    once.into_iter().map(|one| (apart(&one), one)).collect()
}

fn shown(id: u64, window: Window) -> Element {
    Element {
        id: ElementId(id),
        window: WindowId(id),
        role: "window".into(),
        name: window.title(),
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

    #[test]
    fn things_with_the_same_number_are_told_apart() {
        let mark = |number: &[i32], kind, name: &str, x| -> Mark {
            (number.to_vec(), kind, (name.into(), Some((x, 0))))
        };
        let found = vec![
            mark(&[1], 0, "Save", 0),
            mark(&[2], 0, "Open", 0),
            mark(&[2], 0, "Delete", 9),
            mark(&[2], 1, "another kind", 0),
            mark(&[1], 0, "Save", 0),
            mark(&[], 0, "without a number", 0),
        ];
        let told = told_apart(found, Clone::clone);
        let told: Vec<_> = told
            .iter()
            .map(|(apart, (_, _, (name, _)))| (&**name, *apart))
            .collect();
        let expected = [
            ("Save", false),
            ("Open", true),
            ("Delete", true),
            ("another kind", false),
            ("without a number", true),
        ];
        assert_eq!(told, expected);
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
