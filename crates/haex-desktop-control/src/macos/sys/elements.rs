//! What programs tell of their windows by the system's interface for assistive tools.
//!
//! The windows of the program this library runs in are left out: macOS answers for them on the thread that asks, and a program
//! may touch its windows only on its main thread.

use std::collections::HashSet;
use std::path::Path;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use objc2_application_services::*;
use objc2_core_foundation::*;
use objc2_core_graphics::*;

use super::Place;
use crate::elements::{self, Desk, Go, MOST, cut, invalid, soon, took, untold};
use crate::error::Error;

/// How long a program may take to answer one question, in seconds. One that hangs would hold up the thread for longer.
const PATIENCE: f32 = 3.0;
/// Some programs open a menu or a question within the press and answer it only when that is closed.
const PRESS: Duration = Duration::from_millis(500);
/// How long a whole list may take before the rest is left out.
const LONGEST_LIST: Duration = Duration::from_secs(5);
/// Windows lie on layers. Above this one are the Dock, the menu bar and what belongs to them.
const LAYERS: std::ops::Range<i64> = 0..20;
/// How long a page may take to list itself.
const PAGE: Duration = Duration::from_secs(2);
/// More menus inside of each other than any program has.
const MENUS: usize = 10;
/// So far down a row of a list is searched for a text that can stand for its name.
const DEEP: usize = 3;

/// The number of the error for a program that is not there.
const NO_PROCESS: i32 = 3;

unsafe extern "C" {
    /// With the signal 0 it only looks whether the program is there.
    fn kill(process: i32, signal: i32) -> i32;
    /// Writes the path of a program, and gives its length or nothing.
    fn proc_pidpath(process: i32, path: *mut u8, room: u32) -> i32;
}

/// Asked for with one question for each element: every question to a program costs time. The value is not among them, so that the
/// content of a password field never gets here.
const WANTED: [&str; 11] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXHelp",
    "AXEnabled",
    "AXSelected",
    "AXPosition",
    "AXSize",
    "AXChildren",
];

/// Two are equal if the system says that they are the same element.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::macos) struct Node(CFRetained<AXUIElement>);

/// Nothing is what the element does not have.
type Answer = Result<Option<CFRetained<CFType>>, AXError>;

fn answered(answer: AXError, value: Option<CFRetained<CFType>>) -> Answer {
    match answer {
        AXError::Success => Ok(value),
        AXError::NoValue | AXError::AttributeUnsupported => Ok(None),
        error => Err(error),
    }
}

fn text(value: &CFType) -> Option<String> {
    value.downcast_ref::<CFString>().map(ToString::to_string)
}

fn is(value: &CFType) -> Option<bool> {
    value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool)
}

impl Node {
    fn program(process: i32) -> Self {
        // SAFETY: only makes the name of a program, whether it runs or not.
        Self(unsafe { AXUIElement::new_application(process) })
    }

    fn get(&self, name: &str) -> Answer {
        let mut value: *const CFType = std::ptr::null();
        // SAFETY: the pointer is valid for the call, and what comes back belongs to the caller.
        unsafe {
            let answer = self
                .0
                .copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut value));
            let value = NonNull::new(value.cast_mut()).map(|value| CFRetained::from_raw(value));
            answered(answer, value)
        }
    }

    fn node(&self, name: &str) -> Option<Self> {
        let value = self.get(name).ok()??;
        value.downcast::<AXUIElement>().ok().map(Self)
    }

    fn nodes(&self, name: &str) -> Vec<Self> {
        self.get(name).ok().flatten().map(nodes).unwrap_or_default()
    }

    fn text(&self, name: &str) -> Option<String> {
        text(&*self.get(name).ok()??)
    }

    fn is(&self, name: &str) -> Option<bool> {
        is(&*self.get(name).ok()??)
    }

    fn can_set(&self, name: &str) -> bool {
        let mut can = 0;
        // SAFETY: the pointer is valid for the call.
        let answer = unsafe {
            self.0
                .is_attribute_settable(&CFString::from_str(name), NonNull::from(&mut can))
        };
        answer == AXError::Success && can != 0
    }

    fn set(&self, name: &str, value: &CFType) -> Result<(), Error> {
        // SAFETY: the value is of the kind that belongs to the name.
        let answer = unsafe { self.0.set_attribute_value(&CFString::from_str(name), value) };
        self.done(answer)
    }

    /// A program that has ended gives the same error as one that does not answer.
    fn done(&self, answer: AXError) -> Result<(), Error> {
        let mut process = 0;
        // SAFETY: the pointer is valid for the call. The process is part of the name, so the program is not asked.
        let known = unsafe { self.0.pid(NonNull::from(&mut process)) } == AXError::Success;
        // SAFETY: sends nothing.
        let ended = || {
            known
                && unsafe { kill(process, 0) } != 0
                && std::io::Error::last_os_error().raw_os_error() == Some(NO_PROCESS)
        };
        if answer == AXError::CannotComplete && ended() {
            return Err(Error::ElementGone);
        }
        done(answer)
    }

    fn actions(&self) -> Result<Vec<String>, Error> {
        let mut names: *const CFArray = std::ptr::null();
        // SAFETY: the pointer is valid for the call, and what comes back is an array of texts that belongs to the caller.
        unsafe {
            let answer = self.0.copy_action_names(NonNull::from(&mut names));
            let names = NonNull::new(names.cast_mut()).map(|names| CFRetained::from_raw(names));
            self.done(answer)?;
            let Some(names) = names else {
                return Ok(Vec::new());
            };
            let names = CFRetained::cast_unchecked::<CFArray<CFString>>(names);
            Ok(names.iter().map(|name| name.to_string()).collect())
        }
    }

    /// For the questions that follow. The time does not go to others with the same name.
    fn answers_within(&self, time: Duration) {
        // SAFETY: only for this element.
        unsafe { self.0.set_messaging_timeout(time.as_secs_f32()) };
    }

    /// As long as for all others.
    fn answers_as_usual(&self) {
        self.answers_within(Duration::ZERO);
    }

    /// What it holds may be told. In doubt it is a password field.
    fn is_open_to_read(&self) -> bool {
        matches!(self.get("AXSubrole"), Ok(one) if !is_secret(one.as_deref()))
    }

    /// The program has the order when this returns, but may still be at it.
    fn act(&self, action: &str) -> Result<(), Error> {
        self.answers_within(PRESS);
        let begun = Instant::now();
        // SAFETY: a plain call.
        let answer = unsafe { self.0.perform_action(&CFString::from_str(action)) };
        self.answers_as_usual();
        // It answered right before, so it is busy with what was asked of it, and not hanging.
        if answer == AXError::CannotComplete && begun.elapsed() >= PRESS * 9 / 10 {
            return Ok(());
        }
        self.done(answer)
    }
}

fn nodes(value: CFRetained<CFType>) -> Vec<Node> {
    let Ok(all) = value.downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: an array of the system holds only objects of the system.
    let all = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(all) };
    all.iter()
        .filter_map(|one| one.downcast::<AXUIElement>().ok().map(Node))
        .collect()
}

fn done(answer: AXError) -> Result<(), Error> {
    match answer {
        AXError::Success => Ok(()),
        AXError::InvalidUIElement => Err(Error::ElementGone),
        AXError::CannotComplete => Err(Error::system(
            "the program did not answer in time. What was asked of it may still happen: look before doing it again",
        )),
        AXError::ActionUnsupported | AXError::AttributeUnsupported => {
            Err(invalid("the element does not take this"))
        }
        error => Err(Error::system(format!(
            "the program answered with the error {}",
            error.0
        ))),
    }
}

/// From the top left of the main screen, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Area {
    fn within(self, other: Option<Self>) -> Self {
        let Some(other) = other else {
            return self;
        };
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    fn middle(self) -> (i32, i32) {
        let x = f64::midpoint(self.left, self.right);
        let y = f64::midpoint(self.top, self.bottom);
        Place { x, y }.units()
    }
}

/// What an element tells of itself with one question.
struct Told {
    role: String,
    subrole: String,
    secret: bool,
    /// The first of its names that says something.
    name: String,
    enabled: bool,
    selected: bool,
    area: Option<Area>,
    children: Vec<Node>,
}

fn pair(value: &CFType, kind: AXValueType) -> Option<(f64, f64)> {
    let value = value.downcast_ref::<AXValue>()?;
    let mut pair = [0.0_f64; 2];
    // SAFETY: a point and a size are both two of these numbers. For another kind the system writes nothing.
    let there = unsafe { value.value(kind, NonNull::from(&mut pair).cast()) };
    there.then_some((pair[0], pair[1]))
}

/// A window, and the program it belongs to.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::macos) struct Window {
    process: i32,
    program: String,
    node: Node,
}

/// The number of an element is the element itself.
type Found = elements::Found<Automation>;

/// The way to one element.
pub(in crate::macos) struct Reach {
    /// It was listed with this one.
    window: Window,
    node: Node,
    /// As it was listed.
    name: String,
}

pub(in crate::macos) struct Automation {
    wanted: CFRetained<CFArray<CFString>>,
}

/// The programs with windows on the screen, the front one first. AppKit keeps its own list of them only while a main thread runs
/// its event loop.
fn programs() -> Vec<(i32, String)> {
    let which = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(all) = CGWindowListCopyWindowInfo(which, 0) else {
        return Vec::new();
    };
    // SAFETY: the system gives an array of dictionaries with texts as keys.
    let all = unsafe { CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(all) };
    let own = i32::try_from(std::process::id()).unwrap_or(0);
    let mut seen = HashSet::new();
    all.iter()
        .filter_map(|window| {
            // SAFETY: the names are constants of the system.
            let (process, layer, name) = unsafe {
                (
                    window.get(kCGWindowOwnerPID)?,
                    window.get(kCGWindowLayer)?,
                    window.get(kCGWindowOwnerName),
                )
            };
            let process = process.downcast_ref::<CFNumber>()?.as_i32()?;
            let layer = layer.downcast_ref::<CFNumber>()?.as_i64()?;
            let name = name.and_then(|name| text(&name)).unwrap_or_default();
            (LAYERS.contains(&layer) && process != own).then_some((process, name))
        })
        .filter(|(process, _)| seen.insert(*process))
        .collect()
}

/// The program the user works in.
fn front_process() -> Option<i32> {
    // SAFETY: only makes a name for the whole desktop.
    let desktop = Node(unsafe { AXUIElement::new_system_wide() });
    let program = desktop.node("AXFocusedApplication")?;
    let mut process = 0;
    // SAFETY: the pointer is valid for the call.
    let answer = unsafe { program.0.pid(NonNull::from(&mut process)) };
    (answer == AXError::Success).then_some(process)
}

/// Whether it is made with Chromium, by the helper that lies in all of them.
fn is_chromium(process: i32) -> bool {
    let mut path = [0; 4096];
    // SAFETY: there is as much room as is said.
    let length = unsafe { proc_pidpath(process, path.as_mut_ptr(), path.len() as u32) };
    let path = path.get(..usize::try_from(length).unwrap_or(0));
    let path = path.and_then(|path| std::str::from_utf8(path).ok());
    // Something.app/Contents/MacOS/Something
    let contents = path.and_then(|path| Path::new(path).ancestors().nth(2));
    let parts = contents.and_then(|contents| contents.join("Frameworks").read_dir().ok());
    parts.into_iter().flatten().flatten().any(|part| {
        let helper = "Versions/Current/Helpers/chrome_crashpad_handler";
        part.path().join(helper).exists()
    })
}

impl Window {
    /// The one the menus of its program work on, while that program is in front.
    fn is_front(&self) -> bool {
        front_process() == Some(self.process)
            && front_window(self.process).as_ref() == Some(&self.node)
    }
}

fn front_window(process: i32) -> Option<Node> {
    let program = Node::program(process);
    program
        .node("AXFocusedWindow")
        .or_else(|| program.node("AXMainWindow"))
}

impl Desk for Automation {
    type Window = Window;
    type Number = Node;
    type Reach = Reach;

    fn new() -> Result<Self, Error> {
        // SAFETY: on the name for the whole desktop this holds for all questions of this program.
        unsafe { AXUIElement::new_system_wide().set_messaging_timeout(PATIENCE) };
        let wanted: Vec<_> = WANTED.map(CFString::from_str).into();
        Ok(Self {
            wanted: CFArray::from_retained_objects(&wanted),
        })
    }

    fn front(&self) -> Option<Window> {
        let programs = programs();
        let process = front_process().or_else(|| programs.first().map(|one| one.0))?;
        // Also none if it is this program itself.
        let (process, program) = programs.into_iter().find(|one| one.0 == process)?;
        Some(Window {
            node: front_window(process)?,
            process,
            program,
        })
    }

    fn windows(&self) -> Result<Vec<Window>, Error> {
        let end = Instant::now() + LONGEST_LIST;
        let front = self.front();
        let mut all: Vec<Window> = front.into_iter().collect();
        for (process, program) in programs() {
            if Instant::now() >= end {
                tracing::warn!("some programs take too long to name their windows");
                break;
            }
            for node in Node::program(process).nodes("AXWindows") {
                let window = Window {
                    process,
                    program: program.clone(),
                    node,
                };
                if !all.contains(&window) {
                    all.push(window);
                }
            }
        }
        Ok(all)
    }

    /// With the name of the program, which is not in the title on a Mac.
    fn title(&self, window: &Window) -> String {
        let title = window.node.text("AXTitle").unwrap_or_default();
        match (title.trim().is_empty(), window.program.is_empty()) {
            (true, _) => window.program.clone(),
            (false, true) => title,
            (false, false) => format!("{title} - {}", window.program),
        }
    }

    fn is_there(&self, window: &Window) -> bool {
        window.node.answers_within(PRESS);
        let role = window.node.get("AXRole");
        window.node.answers_as_usual();
        // One that does not answer is still there.
        !matches!(role, Err(AXError::InvalidUIElement))
    }

    fn reaches(&self, window: &Window) -> Result<(), Error> {
        window
            .node
            .get("AXRole")
            .map(|_| ())
            .or_else(|error| window.node.done(error))
    }

    fn list(&self, window: &Window, go: Go) -> Result<Vec<Found>, Error> {
        let program = Node::program(window.process);
        let end = Instant::now() + LONGEST_LIST;
        if !is_chromium(window.process) {
            return Ok(self.within(window, &program, end));
        }
        // Chromium, also inside of other programs, lists its page only for who says that it is such a tool. The first name is that
        // of Electron, and Chrome knows only the second.
        let yes = CFBoolean::new(true);
        go()?;
        if program.set("AXManualAccessibility", yes).is_err() {
            go()?;
            let _ = program.set("AXEnhancedUserInterface", yes);
        }
        let asked = Instant::now();
        let mut all = self.within(window, &program, end);
        let page = |all: &[Found]| all.iter().any(|one| one.role == "document");
        while !page(&all) && asked.elapsed() < PAGE && Instant::now() + PAGE / 10 < end {
            std::thread::sleep(PAGE / 10);
            let again = self.within(window, &program, end);
            // One that ran out of time holds less.
            if page(&again) || again.len() > all.len() {
                all = again;
            }
        }
        Ok(all)
    }

    fn raise(&self, window: &Window, go: Go) -> Result<(), Error> {
        let small = window.node.is("AXMinimized") == Some(true);
        go()?;
        if small {
            window.node.set("AXMinimized", CFBoolean::new(false))?;
            go()?;
        }
        Node::program(window.process).set("AXFrontmost", CFBoolean::new(true))?;
        go()?;
        window.node.act("AXRaise")?;
        let is_front = || {
            front_process() == Some(window.process)
                && (window.node.is("AXMain") == Some(true)
                    || front_window(window.process).as_ref() == Some(&window.node))
        };
        // Bringing a window back from the Dock is shown slowly.
        if soon(is_front) || soon(is_front) {
            Ok(())
        } else {
            Err(Error::system(
                "macOS did not let the window come to the front",
            ))
        }
    }

    fn press(&self, element: &Reach, go: Go) -> Result<(), Error> {
        let node = &element.node;
        let told = self.same(element)?;
        let way = way(node, &told)?.ok_or_else(|| invalid("the element cannot be pressed"))?;
        let menu = menu_of(node, &told)?;
        // An entry of a closed menu would work on whatever window is in front by now.
        match menu.as_ref().map(Menu::is_open) {
            Some(Some(false)) => return Err(Error::ElementGone),
            Some(None) => {
                return Err(Error::system(
                    "the program does not tell whether the menu is open. Look before you go on",
                ));
            }
            _ => {}
        }
        // What is typed next goes to the window in front, and a field takes the focus also in one behind.
        if matches!(way, Way::Set("AXFocused")) && !element.window.is_front() {
            self.raise(&element.window, go)?;
        }
        // Finding the way may have taken long.
        self.same(element)?;
        // The same menu may have been opened again meanwhile, for another window. One of a page stays with its page.
        let shared = menu.is_some() || told.role == "AXMenuBarItem";
        if shared && !element.window.is_front() {
            return Err(Error::ElementGone);
        }
        go()?;
        match way {
            Way::Act(action) => node.act(&action)?,
            Way::Set(name) => node.set(name, CFBoolean::new(true))?,
        }
        if let Some(menu) = menu {
            menu.closes(go)?;
        }
        Ok(())
    }

    fn set_text(&self, element: &Reach, text: &str, go: Go) -> Result<(), Error> {
        let node = &element.node;
        let told = self.same(element)?;
        if !takes_text(&told.role) || !node.can_set("AXValue") {
            return Err(invalid(
                "the element takes no text this way. Press it and type",
            ));
        }
        let value = || node.text("AXValue");
        let before = if told.secret { None } else { value() };
        let known = before.is_some() || told.secret;
        // A page drops a text for a field that nobody is in.
        if node.can_set("AXFocused") {
            self.same(element)?;
            go()?;
            if node.set("AXFocused", CFBoolean::new(true)).is_ok() {
                soon(|| node.is("AXFocused") == Some(true));
            }
        }
        // Something may have happened meanwhile.
        self.same(element)?;
        go()?;
        node.set("AXValue", &CFString::from_str(text))?;
        if known {
            took(before, text, value)
        } else {
            // It told nothing before, so only the text itself says something, and a page may take a moment to show it.
            let there = || value().unwrap_or_default() == text;
            if soon(there) { Ok(()) } else { Err(untold()) }
        }
    }
}

/// How an element is pressed.
#[derive(Debug, PartialEq)]
enum Way {
    Act(String),
    /// Sets this to true.
    Set(&'static str),
}

/// A menu, and its name in the menu bar if it hangs there.
struct Menu {
    menu: Node,
    bar: Option<Node>,
}

impl Menu {
    /// Nothing if the program does not tell.
    fn is_open(&self) -> Option<bool> {
        let (node, answer) = match &self.bar {
            Some(bar) => (bar, bar.get("AXSelected").map(|value| is(&*value?))),
            // The menu of a click with the right button is there only as long as it is open.
            None => (
                &self.menu,
                self.menu.get("AXRole").map(|role| Some(role.is_some())),
            ),
        };
        answer.unwrap_or_else(|error| {
            matches!(node.done(error), Err(Error::ElementGone)).then_some(false)
        })
    }

    /// Waits until it is closed. A program closes it by itself after an entry was pressed, but until then it drops every key.
    fn closes(&self, go: Go) -> Result<(), Error> {
        let closed = || {
            let node = self.bar.as_ref().unwrap_or(&self.menu);
            node.answers_within(PRESS);
            let closed = soon(|| self.is_open() == Some(false));
            node.answers_as_usual();
            closed
        };
        if closed() {
            return Ok(());
        }
        go()?;
        if self.menu.act("AXCancel").is_ok() && closed() {
            return Ok(());
        }
        Err(Error::system(
            "the entry was pressed, but its menu does not close or the program does not tell. Look before you go on",
        ))
    }
}

/// The menu of the system that closes when this entry is pressed. An entry with a menu of its own only opens that. If the program
/// does not tell, nothing may be pressed: a key could go into a menu that nobody waited for.
fn menu_of(node: &Node, told: &Told) -> Result<Option<Menu>, Error> {
    if told.role != "AXMenuItem" || !told.children.is_empty() {
        return Ok(None);
    }
    let above = |node: &Node| match node.get("AXParent") {
        Ok(parent) => Ok(parent
            .and_then(|parent| parent.downcast::<AXUIElement>().ok())
            .map(Node)),
        Err(error) => node.done(error).map(|()| None),
    };
    let Some(mut menu) = above(node)? else {
        return Ok(None);
    };
    // One of a page may stay for good. Only those of the system can be cancelled.
    if !menu.actions()?.iter().any(|action| action == "AXCancel") {
        return Ok(None);
    }
    // Menus and entries take turns up to the first menu.
    for _ in 0..MENUS {
        let from = above(&menu)?;
        let role = match &from {
            Some(from) => from
                .get("AXRole")
                .or_else(|error| from.done(error).map(|()| None))?,
            None => None,
        };
        match (from, role.and_then(|role| text(&role)).as_deref()) {
            (Some(entry), Some("AXMenuItem")) => match above(&entry)? {
                Some(next) => menu = next,
                None => return Ok(None),
            },
            (bar, role) => {
                let bar = bar.filter(|_| role == Some("AXMenuBarItem"));
                return Ok(Some(Menu { menu, bar }));
            }
        }
    }
    Err(invalid("the entry lies too deep in its menus"))
}

fn way(node: &Node, told: &Told) -> Result<Option<Way>, Error> {
    if takes_text(&told.role) && node.can_set("AXFocused") {
        return Ok(Some(Way::Set("AXFocused")));
    }
    if told.role == "AXRow" && node.can_set("AXSelected") {
        return Ok(Some(Way::Set("AXSelected")));
    }
    if only_shows(&told.role) {
        return Ok(None);
    }
    let mut actions = node.actions()?;
    let found = ["AXPress", "AXPick", "AXOpen"].into_iter().find_map(|way| {
        let at = actions.iter().position(|one| one == way)?;
        Some(Way::Act(actions.swap_remove(at)))
    });
    Ok(found)
}

impl Automation {
    /// What is in a window, and the menus if it is the one in front: they work on that.
    fn within(&self, window: &Window, program: &Node, end: Instant) -> Vec<Found> {
        let mut open = vec![(window.node.clone(), None)];
        if window.is_front() {
            // Menus that are open lie beside the windows.
            let beside = program.nodes("AXChildren").into_iter();
            let menus = beside.filter(|one| one.text("AXRole").as_deref() == Some("AXMenu"));
            let bar = program.node("AXMenuBar");
            let menus: Vec<_> = menus.chain(bar).map(|one| (one, None)).collect();
            // Else they may be those of a window that came to the front meanwhile.
            if window.is_front() {
                open.splice(0..0, menus);
            }
        }
        let mut all = Vec::new();
        let mut seen = HashSet::new();
        // The last one is the next, so that the list follows the order in the window.
        while let Some((node, clip)) = open.pop() {
            if Instant::now() >= end || all.len() == MOST {
                tracing::warn!("a window has more elements than can be listed");
                break;
            }
            if !seen.insert(node.clone()) {
                continue;
            }
            // One that goes away meanwhile is left out.
            let Ok(told) = self.ask(&node, Some(end)) else {
                continue;
            };
            let clip = if told.role == "AXMenu" { None } else { clip };
            let shown = told.area.map(|area| area.within(clip));
            // Scrolled away, with all that is in it. Some that only hold others together have no size.
            if shown.is_some_and(Area::is_empty) && !told.area.is_some_and(Area::is_empty) {
                continue;
            }
            // What is in a password field could be the password.
            if !told.secret {
                let inside = if told.role == "AXScrollArea" {
                    shown
                } else {
                    clip
                };
                let closed = has_menu(&told.role) && !told.selected;
                let children = told.children.iter().rev();
                let children = children
                    .filter(|one| !closed || one.text("AXRole").as_deref() != Some("AXMenu"));
                open.extend(children.map(|one| (one.clone(), inside)));
            }
            if node != window.node {
                all.push(self.found(window, node, told, shown, end));
            }
        }
        all
    }

    /// After `end` no name is searched any more.
    fn ask(&self, node: &Node, end: Option<Instant>) -> Result<Told, AXError> {
        let mut values: *const CFArray = std::ptr::null();
        // SAFETY: an array of texts goes in, and an array of as many objects, which belongs to the caller, comes back.
        let values = unsafe {
            let options = AXCopyMultipleAttributeOptions(0);
            let answer = node.0.copy_multiple_attribute_values(
                self.wanted.as_opaque(),
                options,
                NonNull::from(&mut values),
            );
            let values = NonNull::new(values.cast_mut()).map(|one| CFRetained::from_raw(one));
            match (answer, values) {
                (AXError::Success, Some(values)) => {
                    CFRetained::cast_unchecked::<CFArray<CFType>>(values)
                }
                (AXError::Success, None) => return Err(AXError::Failure),
                (error, _) => return Err(error),
            }
        };
        // What an element does not have comes as an error in place of the value.
        let [
            role,
            subrole,
            title,
            description,
            placeholder,
            help,
            enabled,
            selected,
            place,
            size,
            children,
        ] = std::array::from_fn(|at| {
            let value = values.get(at);
            let error = value.as_ref().and_then(|value| error(value));
            answered(error.unwrap_or(AXError::Success), value)
        });
        // In doubt it is a password field.
        let secret = !matches!(&subrole, Ok(subrole) if !is_secret(subrole.as_deref()));
        let known = |answer: &Answer| answer.as_ref().ok().cloned().flatten();
        let words = |answer: &Answer| known(answer).and_then(|value| text(&value));
        let role = words(&role).ok_or(AXError::Failure)?;
        let subrole = words(&subrole).unwrap_or_default();
        let place = known(&place).and_then(|value| pair(&value, AXValueType::CGPoint));
        let size = known(&size).and_then(|value| pair(&value, AXValueType::CGSize));
        let mut told = Told {
            secret,
            name: String::new(),
            enabled: known(&enabled).and_then(|value| is(&value)) != Some(false),
            selected: known(&selected).and_then(|value| is(&value)) == Some(true),
            area: place.zip(size).map(|((left, top), (width, height))| Area {
                left,
                top,
                right: left + width,
                bottom: top + height,
            }),
            children: known(&children).map(nodes).unwrap_or_default(),
            role,
            subrole,
        };
        let mut names = [&title, &description].map(words).into_iter().flatten();
        let mut later = [&placeholder, &help].map(words).into_iter().flatten();
        told.name = names
            .find(|name| !name.trim().is_empty())
            .or_else(|| other_name(node, &told, end))
            .or_else(|| later.find(|name| !name.trim().is_empty()))
            .unwrap_or_default();
        Ok(told)
    }

    /// Programs use an element again for something else, for example for another row of a list that was scrolled.
    fn same(&self, element: &Reach) -> Result<Told, Error> {
        let told = self.ask(&element.node, None).or_else(|error| {
            element.node.done(error)?;
            Err(Error::ElementGone)
        })?;
        if told.name != element.name {
            Err(Error::ElementGone)
        } else if !told.enabled {
            Err(invalid("the element is disabled"))
        } else {
            Ok(told)
        }
    }

    /// After `end` the program is asked nothing more, so that only what is known already is told.
    fn found(
        &self,
        window: &Window,
        node: Node,
        told: Told,
        shown: Option<Area>,
        end: Instant,
    ) -> Found {
        let in_time = Instant::now() < end;
        let press = told.enabled && in_time && matches!(way(&node, &told), Ok(Some(_)));
        let set_text = told.enabled && in_time && takes_text(&told.role) && node.can_set("AXValue");
        let value = if in_time { value(&node, &told) } else { None };
        Found {
            role: role(&told.role, &told.subrole, told.secret),
            name: told.name.clone(),
            secret: told.secret,
            value,
            press,
            set_text,
            middle: shown.filter(|area| !area.is_empty()).map(Area::middle),
            reach: Reach {
                window: window.clone(),
                node: node.clone(),
                name: told.name,
            },
            number: node,
        }
    }
}

fn is_secret(subrole: Option<&CFType>) -> bool {
    subrole.and_then(text).as_deref() == Some("AXSecureTextField")
}

/// The error that stands in place of a value.
fn error(value: &CFType) -> Option<AXError> {
    let value = value.downcast_ref::<AXValue>()?;
    let mut error = AXError::Success;
    // SAFETY: the pointer is valid for the call. For another kind the system writes nothing.
    let there = unsafe { value.value(AXValueType::AXError, NonNull::from(&mut error).cast()) };
    there.then_some(error)
}

/// For elements without a name of their own.
fn other_name(node: &Node, told: &Told, end: Option<Instant>) -> Option<String> {
    let said = |name: Option<String>| name.filter(|name| !name.trim().is_empty());
    let button = match told.subrole.as_str() {
        "AXCloseButton" => Some("close"),
        "AXMinimizeButton" => Some("minimize"),
        "AXZoomButton" => Some("zoom"),
        "AXFullScreenButton" => Some("full screen"),
        _ => None,
    };
    if let Some(button) = button {
        return Some(button.into());
    }
    match told.role.as_str() {
        // Its text is what a user would call it.
        "AXStaticText" => said(node.text("AXValue")).map(|name| cut(&name)),
        "AXRow" | "AXCell" | "AXButton" | "AXLink" => text_inside(&told.children, DEEP, end),
        "AXTextField" | "AXTextArea" | "AXComboBox" | "AXCheckBox" | "AXRadioButton"
        | "AXPopUpButton" | "AXSlider" => {
            let label = node.node("AXTitleUIElement")?;
            let value = label.is_open_to_read().then(|| label.text("AXValue"));
            said(value.flatten()).or_else(|| said(label.text("AXTitle")))
        }
        _ => None,
    }
}

/// The first text in the first few elements.
fn text_inside(children: &[Node], deep: usize, end: Option<Instant>) -> Option<String> {
    let late = || end.is_some_and(|end| Instant::now() >= end);
    children.iter().take(4).find_map(|child| {
        if late() {
            return None;
        }
        let role = child.text("AXRole")?;
        if takes_text(&role) && !child.is_open_to_read() {
            return None;
        }
        let own = match role.as_str() {
            "AXStaticText" | "AXTextField" => child.text("AXValue"),
            "AXImage" => child.text("AXDescription"),
            _ => None,
        };
        own.filter(|own| !own.trim().is_empty())
            .map(|own| cut(&own))
            .or_else(|| {
                let deeper = deep.checked_sub(1).filter(|_| !late())?;
                text_inside(&child.nodes("AXChildren"), deeper, end)
            })
    })
}

fn value(node: &Node, told: &Told) -> Option<String> {
    if told.secret {
        return None;
    }
    let on_or_off = ["AXCheckBox", "AXRadioButton"].contains(&told.role.as_str());
    let has_one = on_or_off
        || takes_text(&told.role)
        || [
            "AXPopUpButton",
            "AXSlider",
            "AXProgressIndicator",
            "AXIncrementor",
            "AXLevelIndicator",
        ]
        .contains(&told.role.as_str());
    if !has_one {
        return told.selected.then(|| "selected".into());
    }
    // It may have become a password field since it was asked.
    if takes_text(&told.role) && !node.is_open_to_read() {
        return None;
    }
    let value = node.get("AXValue").ok()??;
    if let Some(text) = text(&value) {
        return Some(cut(&text));
    }
    let number = value.downcast_ref::<CFNumber>()?;
    if on_or_off {
        let word = match number.as_i64()? {
            0 => "off",
            1 => "on",
            _ => "partly on",
        };
        return Some(word.into());
    }
    number.as_f64().map(|number| number.to_string())
}

fn takes_text(role: &str) -> bool {
    ["AXTextField", "AXTextArea", "AXComboBox"].contains(&role)
}

/// Its menu is listed also while it is closed.
fn has_menu(role: &str) -> bool {
    ["AXMenuBarItem", "AXMenuItem"].contains(&role)
}

/// In a page every text and every part can be pressed by its word, and then does nothing.
fn only_shows(role: &str) -> bool {
    [
        "AXStaticText",
        "AXScrollArea",
        "AXSplitGroup",
        "AXWebArea",
        "AXWindow",
        "AXHeading",
        "AXMenu",
        "AXMenuBar",
    ]
    .contains(&role)
}

/// By the names the system gives in every language, in the same words as on Windows.
fn role(role: &str, subrole: &str, secret: bool) -> &'static str {
    if secret {
        return "password field";
    }
    match subrole {
        "AXTabButton" => return "tab",
        "AXSearchField" => return "text field",
        _ => {}
    }
    match role {
        "AXButton" | "AXPopUpButton" | "AXMenuButton" | "AXDisclosureTriangle" => "button",
        "AXCheckBox" => "check box",
        "AXRadioButton" => "radio button",
        "AXComboBox" => "combo box",
        "AXTextField" | "AXTextArea" => "text field",
        "AXLink" => "link",
        "AXImage" => "image",
        "AXList" => "list",
        "AXMenu" => "menu",
        "AXMenuBar" => "menu bar",
        "AXMenuItem" | "AXMenuBarItem" => "menu item",
        "AXProgressIndicator" | "AXBusyIndicator" | "AXLevelIndicator" => "progress bar",
        "AXScrollBar" => "scroll bar",
        "AXSlider" => "slider",
        "AXIncrementor" => "spinner",
        "AXTabGroup" => "tab list",
        "AXStaticText" | "AXHeading" => "text",
        "AXToolbar" => "toolbar",
        "AXHelpTag" => "tooltip",
        "AXOutline" => "tree",
        "AXGroup" | "AXRadioGroup" => "group",
        "AXRow" => "row",
        "AXTable" | "AXGrid" | "AXBrowser" => "table",
        "AXWebArea" => "document",
        "AXWindow" | "AXSheet" | "AXDrawer" => "window",
        "AXScrollArea" | "AXSplitGroup" => "pane",
        "AXSplitter" => "separator",
        _ => "custom",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Area = Area {
        left: 0.0,
        top: 0.0,
        right: 100.0,
        bottom: 50.0,
    };

    #[test]
    fn what_is_scrolled_away_is_empty() {
        let row = |top| Area {
            top,
            bottom: top + 20.0,
            ..ALL
        };
        assert_eq!(row(10.0).within(None), row(10.0));
        let at = |x, y| Place { x, y }.units();
        assert_eq!(row(10.0).within(Some(ALL)).middle(), at(50.0, 20.0));
        // The half that is shown.
        assert_eq!(row(40.0).within(Some(ALL)).middle(), at(50.0, 45.0));
        assert!(row(50.0).within(Some(ALL)).is_empty());
        assert!(row(-20.0).within(Some(ALL)).is_empty());
    }

    #[test]
    fn a_password_field_is_called_so() {
        assert_eq!(
            role("AXTextField", "AXSecureTextField", true),
            "password field"
        );
        assert_eq!(role("AXTextField", "", false), "text field");
        assert_eq!(role("AXTextField", "AXSearchField", false), "text field");
        assert_eq!(role("AXSomethingNew", "", false), "custom");
    }
}
