//! What a caller hands in and gets back.

use std::fmt;
use std::time::Duration;

use crate::error::Error;

/// What this device can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Abilities {
    /// Pictures of the screen.
    pub picture: bool,
    /// Lists of the elements in windows.
    pub elements: bool,
    /// The positions in those lists are true.
    pub element_positions: bool,
    /// Move the pointer, click, drag and scroll.
    pub pointer: bool,
    /// Type and press keys.
    pub keyboard: bool,
    /// Open a program by its name.
    pub open_program: bool,
    /// The user's own movement of the pointer is noticed.
    pub notices_user: bool,
}

/// How access to the screen is asked for.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct AccessOptions {
    /// A token from an earlier [`Screen::restore_token`](crate::Screen::restore_token), so that the system need not ask again.
    pub restore_token: Option<String>,
    /// Ask to see the screen only. Where the system gives the right to operate on its own, it is not asked for and no way
    /// for input is opened: pointer, keyboard and starting programs are refused. On Linux the system's dialog then asks for
    /// the screen alone. A token from such an access holds for such an access only.
    ///
    /// Windows asks for nothing either way, and macOS still wants both of its permissions; there the access itself refuses
    /// input.
    ///
    /// The user's own movement of the pointer pauses such a session as any other: then nothing is seen until the program
    /// lets it go on.
    pub screen_only: bool,
}

impl fmt::Debug for AccessOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessOptions")
            .field("restore_token", &self.restore_token.as_ref().map(|_| "…"))
            .field("screen_only", &self.screen_only)
            .finish()
    }
}

/// One screen of the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScreenId(pub u32);

/// A screen with its size in its own pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenInfo {
    /// Its number, as long as the access lasts.
    pub id: ScreenId,
    /// Its name, for people.
    pub name: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// A place on a screen, in the screen's own pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// The screen.
    pub screen: ScreenId,
    /// Pixels from the left.
    pub x: f64,
    /// Pixels from the top.
    pub y: f64,
}

/// A part of a screen, in the screen's own pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// Pixels from the left.
    pub x: u32,
    /// Pixels from the top.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// Names one picture. A position is worth something only together with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PictureId(pub u64);

/// What to look at.
#[derive(Debug, Clone, Default)]
pub struct Look {
    /// The screen; the first one if left out.
    pub screen: Option<ScreenId>,
    /// Only this part of it.
    pub region: Option<Region>,
    /// The picture is made smaller until it fits into this width and height.
    pub fit: Option<(u32, u32)>,
    /// Send the picture even if nothing changed.
    pub always: bool,
}

/// What a look brought.
#[derive(Debug, Clone)]
pub enum LookResult {
    /// The picture.
    Picture(Picture),
    /// Everything looks as in this picture, which is still the last one.
    Unchanged(PictureId),
}

/// A picture of a screen. It is never written anywhere by this library, and its `Debug` shows only the size.
#[derive(Clone)]
pub struct Picture {
    /// Names the picture in [`Session::run`](crate::Session::run).
    pub id: PictureId,
    /// Where it was taken.
    pub screen: ScreenId,
    /// The part of the screen it shows.
    pub region: Region,
    /// Width of the picture in pixels, which may be smaller than the region.
    pub width: u32,
    /// Height of the picture in pixels.
    pub height: u32,
    /// Red, green, blue and alpha, row by row from the top.
    pub rgba: Vec<u8>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Picture({} x {})", self.width, self.height)
    }
}

/// A place in a picture, in the picture's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    /// Pixels from the left.
    pub x: u32,
    /// Pixels from the top.
    pub y: u32,
}

/// Names a window as long as the access lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub u64);

/// Names an element as long as the access lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ElementId(pub u64);

/// Something in a window that can be operated or read.
#[derive(Clone, PartialEq)]
pub struct Element {
    /// Names it in a step.
    pub id: ElementId,
    /// Its window.
    pub window: WindowId,
    /// What it is, by the system's word: `button`, `text field`.
    pub role: String,
    /// How it is labelled.
    pub name: String,
    /// What it holds. Never set for a password field.
    pub value: Option<String>,
    /// A password field.
    pub secret: bool,
    /// What can be done with it, by the system's words.
    pub actions: Vec<String>,
    /// Its middle, only where [`Abilities::element_positions`] holds.
    pub position: Option<Position>,
}

impl fmt::Debug for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Element")
            .field("id", &self.id)
            .field("role", &self.role)
            .field("value", &self.value.as_deref().map(Length))
            .finish_non_exhaustive()
    }
}

/// A button of the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    /// The usual one.
    Left,
    /// The wheel.
    Middle,
    /// The one that opens menus.
    Right,
}

/// A key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Key {
    /// The key that writes this character without another one. With shift, control, alt or super before it, the case does
    /// not matter.
    Character(char),
    /// `Function(1)` to `Function(24)`.
    Function(u8),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Shift,
    Control,
    /// Option on a Mac.
    Alt,
    /// The Windows key, or Command on a Mac.
    Super,
}

/// One thing to do. `Debug` shows of a text only its length.
#[derive(Clone, PartialEq)]
pub enum Step {
    /// Move the pointer.
    Move {
        /// Where to.
        to: Point,
    },
    /// Click.
    Click {
        /// Where.
        at: Point,
        /// With which button.
        button: Button,
        /// How often, 1 to 3.
        count: u8,
    },
    /// Press the left button, move, release.
    Drag {
        /// Where it is pressed.
        from: Point,
        /// Where it is released.
        to: Point,
    },
    /// Turn the wheel. Positive numbers go right and down.
    Scroll {
        /// Where.
        at: Point,
        /// Notches to the right.
        right: i32,
        /// Notches down.
        down: i32,
    },
    /// Type a text into whatever has the focus.
    Type {
        /// The text.
        text: String,
    },
    /// Press keys together, in this order, and release them.
    Keys {
        /// The keys, for example control and `c`.
        keys: Vec<Key>,
    },
    /// Press an element by its own interface, without the pointer.
    PressElement {
        /// Which.
        element: ElementId,
    },
    /// Give an element a text by its own interface.
    SetElementText {
        /// Which.
        element: ElementId,
        /// The text.
        text: String,
    },
    /// Open a program.
    OpenProgram {
        /// Its name, as the system shows it.
        name: String,
    },
    /// Wait until the screen changes.
    Wait {
        /// Go on after this time even if it does not; 10 seconds at most.
        at_most: Duration,
    },
}

impl fmt::Debug for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Move { to } => write!(f, "Move({}, {})", to.x, to.y),
            Self::Click { at, button, count } => {
                write!(f, "Click({}, {}, {button:?}, {count})", at.x, at.y)
            }
            Self::Drag { from, to } => {
                write!(f, "Drag({}, {}, {}, {})", from.x, from.y, to.x, to.y)
            }
            Self::Scroll { at, right, down } => {
                write!(f, "Scroll({}, {}, {right}, {down})", at.x, at.y)
            }
            Self::Type { text } => write!(f, "Type({:?})", Length(text)),
            // A series of single keys can spell a password.
            Self::Keys { keys } => write!(f, "Keys({} keys)", keys.len()),
            Self::PressElement { element } => write!(f, "PressElement({})", element.0),
            Self::SetElementText { element, text } => {
                write!(f, "SetElementText({}, {:?})", element.0, Length(text))
            }
            Self::OpenProgram { name } => write!(f, "OpenProgram({name:?})"),
            Self::Wait { at_most } => write!(f, "Wait({at_most:?})"),
        }
    }
}

struct Length<'a>(&'a str);

impl fmt::Debug for Length<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} characters", self.0.chars().count())
    }
}

/// How a series of steps went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// How many steps were done completely.
    pub done: usize,
    /// The step that ended the series, if one did. Nothing after it was tried.
    pub failed: Option<Failure>,
    /// Whether the screen looks different from the last picture. `None` when there is none to compare with.
    pub changed: Option<bool>,
}

/// The step at which a series ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// Its place in the series, from 0.
    pub step: usize,
    /// Why.
    pub error: Error,
}

/// Something the caller did not ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The user moved the pointer. The session is paused already.
    UserMoved,
    /// The screen was locked. The session ends.
    ScreenLocked,
    /// The system or the user ended the sharing of the screen. The session ends.
    SharingEnded,
    /// The session has ended, for whatever reason. Nothing is held any more, unless the system did not take the release;
    /// [`DeviceState::Free`](crate::DeviceState::Free) then has no time.
    Stopped,
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
