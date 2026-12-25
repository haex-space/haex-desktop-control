//! Keys as key symbols. So a text arrives whatever layout the keyboard has.

use xkeysym::{Keysym, key};

use crate::error::Error;
use crate::types::Key;

pub(super) fn symbol(what: Key) -> Result<i32, Error> {
    let symbol = match what {
        // Enter, tab and the like have names of their own.
        Key::Character(character) if character.is_control() => key::NoSymbol,
        Key::Character(character) => Keysym::from_char(character).raw(),
        Key::Function(number @ 1..=24) => key::F1 + u32::from(number) - 1,
        Key::Function(number) => {
            return Err(Error::InvalidStep {
                what: format!("there is no key F{number}"),
            });
        }
        Key::Enter => key::Return,
        Key::Tab => key::Tab,
        Key::Escape => key::Escape,
        Key::Backspace => key::BackSpace,
        Key::Delete => key::Delete,
        Key::Insert => key::Insert,
        Key::Home => key::Home,
        Key::End => key::End,
        Key::PageUp => key::Page_Up,
        Key::PageDown => key::Page_Down,
        Key::Up => key::Up,
        Key::Down => key::Down,
        Key::Left => key::Left,
        Key::Right => key::Right,
        Key::Shift => key::Shift_L,
        Key::Control => key::Control_L,
        Key::Alt => key::Alt_L,
        Key::Super => key::Super_L,
    };
    if symbol == key::NoSymbol {
        return Err(Error::InvalidStep {
            what: "a character that no key can write".into(),
        });
    }
    i32::try_from(symbol).map_err(Error::system)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As GTK names them, with which the text arrived complete on COSMIC (spec 126 of haex-vault, research R5).
    #[test]
    fn characters_have_the_symbols_that_arrived() {
        for (character, expected) in [
            ('a', 0x61),
            ('ß', 0xdf),
            ('€', 0x20ac),
            ('Ł', 0x1a3),
            ('ź', 0x1bc),
            ('я', 0x6d1),
            ('😀', 0x0101_f600),
        ] {
            let symbol = symbol(Key::Character(character));
            assert_eq!(symbol, Ok(expected), "{character}");
        }
        assert_eq!(symbol(Key::Function(12)), Ok(0xffc9));
    }

    #[test]
    fn what_no_key_writes_is_refused() {
        let nothing = symbol(Key::Character('\u{0}'));
        assert!(
            matches!(nothing, Err(Error::InvalidStep { .. })),
            "{nothing:?}"
        );
    }
}
