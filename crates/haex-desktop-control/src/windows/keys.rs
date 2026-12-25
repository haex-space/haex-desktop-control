//! Which key of the user's keyboard stands for a named key or a character of a shortcut.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::sys::{self, Layout, Stroke};
use crate::error::Error;
use crate::types::Key;

/// What is down already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum With {
    Nothing,
    Shift,
    /// Control, alt or super. The key may then come from another layout of the user: a keyboard with Cyrillic letters has no S,
    /// but programs take the key that carries it in the other layout.
    Shortcut,
}

pub(super) fn find(key: Key, with: With) -> Result<Stroke, Error> {
    let layout = sys::layout_in_front();
    let Key::Character(character) = key else {
        return named(key).map(|code| sys::stroke(code, layout));
    };
    written(character, with, layout, &sys::layouts()).ok_or_else(|| Error::InvalidStep {
        what: format!(
            "the user's keyboard has no key of its own for {key:?}: type it as text, or name the keys that write it"
        ),
    })
}

fn written(character: char, with: With, layout: Layout, all: &[Layout]) -> Option<Stroke> {
    // Together with others, S is the key with the S on it. Alone it would write an s.
    let mut small = character.to_lowercase();
    let character = match (small.next(), small.next()) {
        (Some(small), None) if with != With::Nothing => small,
        _ => character,
    };
    let found = in_layout(character, layout);
    if with != With::Shortcut {
        return found;
    }
    let others = || all.iter().find_map(|other| in_layout(character, *other));
    // A French keyboard writes digits with shift only, but programs take the key for them without it too.
    let digit = || {
        character
            .is_ascii_digit()
            .then(|| sys::digit(character, layout))
    };
    found.or_else(others).or_else(digit)
}

/// Only a key that writes the character without another one.
fn in_layout(character: char, layout: Layout) -> Option<Stroke> {
    let code = sys::key_for(character, layout).filter(|_| !character.is_control())?;
    Some(sys::stroke(code, layout))
}

fn named(key: Key) -> Result<VIRTUAL_KEY, Error> {
    Ok(match key {
        Key::Function(number @ 1..=24) => VIRTUAL_KEY(VK_F1.0 + u16::from(number) - 1),
        Key::Function(_) | Key::Character(_) => {
            return Err(Error::InvalidStep {
                what: format!("there is no key {key:?}"),
            });
        }
        Key::Enter => VK_RETURN,
        Key::Tab => VK_TAB,
        Key::Escape => VK_ESCAPE,
        Key::Backspace => VK_BACK,
        Key::Delete => VK_DELETE,
        Key::Insert => VK_INSERT,
        Key::Home => VK_HOME,
        Key::End => VK_END,
        Key::PageUp => VK_PRIOR,
        Key::PageDown => VK_NEXT,
        Key::Up => VK_UP,
        Key::Down => VK_DOWN,
        Key::Left => VK_LEFT,
        Key::Right => VK_RIGHT,
        Key::Shift => VK_LSHIFT,
        Key::Control => VK_LCONTROL,
        Key::Alt => VK_LMENU,
        Key::Super => VK_LWIN,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_finds_its_key_on_every_keyboard() {
        let [french, russian, german] = ["0000040C", "00000419", "00000407"].map(sys::load);
        let all = [russian, german];
        let digit = Some(sys::digit('1', french));
        assert_eq!(written('1', With::Shortcut, french, &[french]), digit);
        assert_eq!(written('1', With::Nothing, french, &[french]), None);
        assert!(written('s', With::Shortcut, russian, &all).is_some());
        assert_eq!(written('s', With::Nothing, russian, &all), None);
        // Needs the key AltGr.
        assert_eq!(written('@', With::Shortcut, german, &[german]), None);
        assert!(written('S', With::Shift, german, &[german]).is_some());
    }
}
