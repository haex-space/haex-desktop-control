//! What the numbers and words of AT-SPI mean here.

use crate::elements::TITLE_BAR;

pub(super) const PASSWORD: u32 = 40;
const MENU_BUTTON: u32 = 129;

/// The numbers of the states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum State {
    Active = 1,
    Checked = 4,
    Defunct = 6,
    Editable = 7,
    Pressed = 20,
    Selected = 23,
    Sensitive = 24,
    Showing = 25,
    Indeterminate = 32,
    Checkable = 41,
    ReadOnly = 43,
}

/// What a program tells of the state of an element.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct States(u64);

impl States {
    /// As they come: 32 of them in each number.
    pub(super) fn of(told: &[u32]) -> Self {
        let half = |index: usize| u64::from(told.get(index).copied().unwrap_or(0));
        Self(half(0) | half(1) << 32)
    }

    pub(super) fn has(self, state: State) -> bool {
        self.0 >> state as u8 & 1 == 1
    }

    /// Whether it is on the screen, as far as the program knows.
    pub(super) fn is_shown(self) -> bool {
        self.has(State::Showing) && !self.has(State::Defunct)
    }

    pub(super) fn takes_text(self) -> bool {
        self.has(State::Editable) && !self.has(State::ReadOnly)
    }

    /// The value of what can be on or off, or chosen among others.
    pub(super) fn value(self, role: u32) -> Option<String> {
        let switches = self.has(State::Checkable) || is_switch(role);
        // Also a progress bar can be indeterminate.
        let word = if switches && self.has(State::Indeterminate) {
            "partly on"
        } else if self.has(State::Checked) || self.has(State::Pressed) {
            "on"
        } else if switches {
            "off"
        } else if self.has(State::Selected) {
            "selected"
        } else {
            return None;
        };
        Some(word.into())
    }
}

/// Older programs do not say that something can be checked.
fn is_switch(role: u32) -> bool {
    matches!(role, 7 | 8 | 44 | 45 | 62 | 130)
}

/// In which place among its actions the one is that a click does. Others show a password, open the menu of the right button or
/// scroll, and some elements offer only what is done with the one around them.
pub(super) fn click(actions: &[String], number: u32) -> Option<usize> {
    const WAYS: [&str; 14] = [
        "click",
        "press",
        "toggle",
        "check",
        "uncheck",
        "switch",
        "select",
        "jump",
        "open",
        "activate",
        "expand",
        "collapse",
        "expand or contract",
        DEFAULT,
    ];
    /// Chromium gives it to everything, whether it does something or not.
    const DEFAULT: &str = "dodefault";
    let role = role(number, false);
    let at = |way: &&str| actions.iter().position(|one| one.eq_ignore_ascii_case(way));
    let mut ways = WAYS.iter().filter(|way| **way != DEFAULT || !holds(role));
    // A menu of Qt has only this one, and so has a button that is there for its menu. Elsewhere in Qt it opens the menu of the
    // right button.
    let has_menu = number == MENU_BUTTON || matches!(role, "menu" | "menu item" | "menu bar");
    let menu = || has_menu.then(|| at(&"show menu"));
    ways.find_map(at).or_else(|| menu()?)
}

/// Whether it holds others together or only shows something, so that it is no use without a name.
pub(super) fn holds(role: &str) -> bool {
    [
        "group", "custom", "pane", "toolbar", "tab list", "list", "document", "window", "text",
        "image",
    ]
    .contains(&role)
}

/// GTK gives these in place of the characters of a field that hides them, also where it does not call it a password field.
pub(super) fn is_hidden(text: &str) -> bool {
    const HIDING: [char; 4] = ['●', '•', '✱', '✺'];
    // A star is only taken where a font has none of the others, and alone it is a common search.
    let hides = |sign: char| HIDING.contains(&sign) || sign == '*' && text.len() > 1;
    let mut all = text.chars();
    all.next()
        .is_some_and(|first| hides(first) && all.all(|one| one == first))
}

/// The program's text without the signs that stand for the elements in it, and without the point before an entry of a list.
pub(super) fn plain(text: &str) -> String {
    let text = text.replace('\u{fffc}', " ");
    let point = |sign: char| sign.is_whitespace() || ['•', '◦', '▪'].contains(&sign);
    text.trim_start_matches(point).trim_end().into()
}

/// The same words as on Windows and macOS.
pub(super) fn role(role: u32, secret: bool) -> &'static str {
    if secret {
        return "password field";
    }
    match role {
        43 | 62 | MENU_BUTTON => "button",
        5 => "calendar",
        7 | 130 => "check box",
        11 => "combo box",
        60 | 61 | 77 | 79 => "text field",
        88 => "link",
        26 | 27 | 100 => "image",
        32 => "list item",
        31 | 98 => "list",
        33 | 41 => "menu",
        34 => "menu bar",
        8 | 35 | 45 | 59 => "menu item",
        42 | 103 => "progress bar",
        44 => "radio button",
        48 => "scroll bar",
        51 | 15 => "slider",
        52 => "spinner",
        54 => "status bar",
        38 => "tab list",
        37 => "tab",
        1 | 29 | 73 | 81 | 83 | 116 => "text",
        63 => "toolbar",
        64 => "tooltip",
        65 => "tree",
        91 => "tree item",
        20 | 39 | 85 | 87 | 99 => "group",
        82 | 92..=96 => "document",
        2 | 9 | 16 | 19 | 22 | 23 | 69 => "window",
        49 | 53 | 68 => "pane",
        10 | 47 | 57 | 58 => "header item",
        55 | 66 => "table",
        56 => "cell",
        90 => "row",
        104 => TITLE_BAR,
        50 => "separator",
        _ => "custom",
    }
}

#[cfg(test)]
#[path = "meaning_tests.rs"]
mod tests;
