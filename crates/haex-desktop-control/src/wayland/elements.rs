//! What programs tell of their windows by AT-SPI, the interface for assistive tools on Linux.
//!
//! On Wayland no program knows where its windows are, so nothing here has a place on the screen.

mod bus;
mod meaning;
mod walk;

use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Duration;

use futures_util::future::join_all;
use tokio::runtime::{Builder, Runtime};
use tokio::time::{Instant, timeout, timeout_at};

use crate::elements::{self, Desk, Go, cut, invalid, took};
use crate::error::Error;
use bus::*;
use meaning::{State, States};
use walk::{Program, content, description, role, shown_text, states};

/// How long a whole list may take before the rest is left out.
const LONGEST_LIST: Duration = Duration::from_secs(5);
/// How long the programs may take to begin once they are told that somebody listens.
const WAKING: Duration = Duration::from_millis(1500);
/// How long all programs together may take to name their windows.
const NAMING: Duration = Duration::from_secs(1);
/// Some programs open a question within the press and answer only when that is closed.
const PRESS: Duration = Duration::from_millis(500);
/// How often a list looks whether anybody still wants it.
const LOOKING: Duration = Duration::from_millis(50);

/// The desktop's own program. Its one window is behind all others and always says that it is the active one.
const SHELL: &str = "gnome-shell";
/// How long a page of Chromium may take to list itself after somebody asked for the first time.
const PAGE: Duration = Duration::from_secs(2);

type Found = elements::Found<Assistive>;

/// How an element is pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    /// By the action with this name and place.
    Action(String, i32),
    /// A field gets the focus, as from a click.
    Focus,
}

/// The way to one element.
pub(super) struct Reach {
    node: Node,
    /// As it was listed.
    name: String,
    role: u32,
    way: Option<Way>,
    /// Set if it has no name of its own.
    called: Option<Called>,
    /// The row it is in. Where a program uses its rows again, the button in one looks the same as in all others.
    row: Option<Called>,
    window: Node,
}

/// What an element shows as its name, and where it has that from.
#[derive(Debug, Clone)]
struct Called {
    node: Node,
    by: By,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// The text the node shows.
    Text,
    Description,
}

/// What a program tells of a window of its own.
struct Top {
    node: Node,
    title: String,
    states: States,
    is_shell: bool,
}

/// Asks the programs. It lives on a thread of its own, which waits for every answer.
pub(super) struct Assistive {
    runtime: Runtime,
    bus: Bus,
    is_awake: bool,
    /// The programs were told to begin, and nobody waited for them yet.
    is_waking: bool,
    /// The windows of Chromium that had their time to list a page. Some have none.
    begun: RefCell<HashSet<Node>>,
}

/// Whether this system has such a bus at all.
pub(super) async fn is_there() -> bool {
    Bus::open().await.is_ok()
}

impl Desk for Assistive {
    type Window = Node;
    /// With its role and what its row shows: a program may use the same name again for something else.
    type Number = (Node, u32, String);
    type Reach = Reach;

    fn new() -> Result<Self, Error> {
        let runtime = Builder::new_current_thread().enable_all().build();
        let runtime = runtime.map_err(Error::system)?;
        let bus = runtime.block_on(Bus::open())?;
        Ok(Self {
            runtime,
            bus,
            is_awake: false,
            is_waking: false,
            begun: RefCell::default(),
        })
    }

    fn wake(&mut self, go: Go) -> Result<(), Error> {
        if self.is_awake {
            return Ok(());
        }
        go()?;
        self.runtime.block_on(async {
            self.is_waking |= self.bus.wake().await?;
            if self.is_waking {
                let waking = async {
                    tokio::time::sleep(WAKING).await;
                    Ok(())
                };
                wanted(go, waking).await?;
            }
            Ok::<_, Error>(())
        })?;
        self.is_awake = true;
        self.is_waking = false;
        Ok(())
    }

    fn rest(&mut self) {
        self.is_awake = false;
        self.runtime.block_on(self.bus.sleep());
    }

    fn front(&self) -> Option<Node> {
        let tops = self.runtime.block_on(tops(&self.bus)).ok()?;
        let mut active = tops.into_iter().filter(is_active);
        active.next().map(|top| top.node)
    }

    fn windows(&self) -> Result<Vec<Node>, Error> {
        let mut tops = self.runtime.block_on(tops(&self.bus))?;
        tops.retain(|top| !top.title.is_empty());
        tops.sort_by_key(|top| (!is_active(top), top.is_shell));
        Ok(tops.into_iter().map(|top| top.node).collect())
    }

    fn title(&self, window: &Node) -> String {
        let name = self.runtime.block_on(self.bus.name(window));
        name.unwrap_or_default()
    }

    fn is_there(&self, window: &Node) -> bool {
        self.runtime.block_on(self.bus.is_there(window))
    }

    fn reaches(&self, _: &Node) -> Result<(), Error> {
        Ok(())
    }

    fn raises(&self) -> bool {
        false
    }

    fn list(&self, window: &Node, go: Go) -> Result<Vec<Found>, Error> {
        self.runtime.block_on(wanted(go, async {
            let end = Instant::now() + LONGEST_LIST;
            let program = Program::of(&self.bus, window).await;
            if program.is_chromium {
                go()?;
                program.begin(window).await;
            }
            let asked = Instant::now();
            loop {
                let mut roots = self.bus.children(window).await?;
                roots.extend(menus(&self.bus, window).await);
                let all = program.within(roots, end).await;
                let is_whole = !program.is_chromium
                    || self.begun.borrow().contains(window)
                    || all.iter().any(|one| one.role == "document");
                if is_whole || asked.elapsed() >= PAGE {
                    if program.is_chromium {
                        self.begun.borrow_mut().insert(window.clone());
                    }
                    return Ok(all);
                }
                tokio::time::sleep(PAGE / 10).await;
            }
        }))
    }

    /// Wayland leaves this to the user.
    fn raise(&self, _: &Node, _: Go) -> Result<(), Error> {
        Err(invalid(
            "on Wayland no program can bring a window to the front. Click on it, or switch to it with the keys of the desktop",
        ))
    }

    fn press(&self, element: &Reach, go: Go) -> Result<(), Error> {
        let Some(way) = &element.way else {
            return Err(invalid("the element cannot be pressed"));
        };
        self.runtime.block_on(async {
            let bus = &self.bus;
            is_same(bus, element).await?;
            let node = &element.node;
            let done = match way {
                Way::Action(name, at) => {
                    let now: String = bus.ask(node, ACTION, "GetName", &at).await?;
                    if now != *name {
                        return Err(Error::ElementGone);
                    }
                    go()?;
                    let pressed = bus.ask::<_, bool>(node, ACTION, "DoAction", &at);
                    match timeout(PRESS, pressed).await {
                        // It answered right before, so it is busy with what was asked of it, and not hanging.
                        Err(_) => true,
                        // To end may be what was asked of it.
                        Ok(Err(Error::ElementGone)) if !bus.is_there(&node.program()).await => true,
                        Ok(answer) => answer?,
                    }
                }
                Way::Focus => {
                    // The keys would go to the window in front all the same.
                    if !has_keys(bus, &element.window).await? {
                        return Err(invalid(
                            "the window of this field is not in front, so what is typed would go elsewhere. Set its text, or bring the window to the front first",
                        ));
                    }
                    go()?;
                    bus.ask(node, COMPONENT, "GrabFocus", &()).await?
                }
            };
            if done {
                Ok(())
            } else {
                Err(invalid("the program did not take the press"))
            }
        })
    }

    fn set_text(&self, element: &Reach, text: &str, go: Go) -> Result<(), Error> {
        let bus = &self.bus;
        let before = self.runtime.block_on(async {
            let states = is_same(bus, element).await?;
            if !states.takes_text() {
                return Err(invalid(
                    "the element takes no text this way. Press it and type",
                ));
            }
            // What is in a password field must not be read, and what stands in its place says nothing.
            let before = if element.role == meaning::PASSWORD {
                None
            } else {
                let content = content(bus, &element.node).await?;
                Some(content).filter(|content| !meaning::is_hidden(content))
            };
            go()?;
            let taken: bool = bus
                .ask(&element.node, EDITABLE, "SetTextContents", &text)
                .await?;
            if taken {
                Ok(before)
            } else {
                Err(invalid(
                    "the program did not take the text. Press the element and type",
                ))
            }
        })?;
        took(before, &cut(text), || {
            self.runtime.block_on(content(bus, &element.node)).ok()
        })
    }
}

/// Gives up `work` as soon as nobody may go on. The end of an access waits for it.
async fn wanted<T>(go: Go<'_>, work: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let ended = async {
        loop {
            tokio::time::sleep(LOOKING).await;
            if let Err(error) = go() {
                return error;
            }
        }
    };
    tokio::select! {
        done = work => done,
        error = ended => Err(error),
    }
}

/// Whether what is typed goes to this window. The desktop's own one always says so, but has them only if no other one does.
async fn has_keys(bus: &Bus, window: &Node) -> Result<bool, Error> {
    let tops = tops(bus).await?;
    let is_shell = tops.iter().any(|top| top.is_shell && top.node == *window);
    let mut active = tops.iter().filter(|top| is_active(top));
    Ok(match active.next() {
        Some(top) => top.node == *window || active.any(|top| top.node == *window),
        None => is_shell,
    })
}

fn is_active(top: &Top) -> bool {
    top.states.has(State::Active) && !top.is_shell
}

/// The windows of all programs that answer, also those without a title.
async fn tops(bus: &Bus) -> Result<Vec<Top>, Error> {
    let end = Instant::now() + NAMING;
    let programs = bus.children(&Node::desktop()).await?;
    let of_one = async |program: Node| {
        let (name, windows) = tokio::join!(bus.name(&program), bus.children(&program));
        let is_shell = name.is_ok_and(|name| name == SHELL);
        let windows = windows.unwrap_or_default().into_iter().map(async |node| {
            let (states, title) = tokio::join!(states(bus, &node), bus.name(&node));
            let states = states.ok().filter(|states| states.is_shown())?;
            Some(Top {
                title: title.ok()?,
                node,
                states,
                is_shell,
            })
        });
        join_all(windows).await
    };
    let programs = programs.into_iter().map(async |program| {
        // A program that hangs only leaves out its own.
        timeout_at(end, of_one(program)).await.unwrap_or_default()
    });
    let all = join_all(programs).await;
    Ok(all.into_iter().flatten().flatten().collect())
}

/// Menus and lists that a program opened as windows of their own. They have no title, and nothing says where they belong. So
/// they count for the window the user works in, or for the only one there is.
async fn menus(bus: &Bus, window: &Node) -> Vec<Node> {
    let all = tops(bus).await.unwrap_or_default();
    let of_program = || all.iter().filter(|top| top.node.is_of(window));
    let mut others = of_program().filter(|top| !top.title.is_empty() && top.node != *window);
    let is_active = of_program().any(|top| top.node == *window && is_active(top));
    if !is_active && others.next().is_some() {
        return Vec::new();
    }
    let menus = of_program().filter(|top| top.title.is_empty() && top.node != *window);
    menus.map(|top| top.node.clone()).collect()
}

/// Programs use an element again for something else, for example for another row of a list that was scrolled.
async fn is_same(bus: &Bus, element: &Reach) -> Result<States, Error> {
    let node = &element.node;
    let (states, role, name) =
        tokio::try_join!(states(bus, node), role(bus, node), bus.name(node))?;
    let mut text = true;
    for called in element.called.iter().chain(&element.row) {
        let now = match called.by {
            By::Text => shown_text(bus, &called.node).await?,
            By::Description => description(bus, &called.node).await?,
        };
        text &= now == called.text;
    }
    if !states.is_shown() || role != element.role || name != element.name || !text {
        Err(Error::ElementGone)
    } else if !states.has(State::Sensitive) {
        Err(invalid("the element is disabled"))
    } else {
        Ok(states)
    }
}
