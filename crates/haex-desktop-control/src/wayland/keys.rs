//! Which key of the user's keyboard stands for a named key or a character of a shortcut.

use std::collections::HashMap;
use std::fs::File;
use std::os::unix::fs::FileExt;

use reis::event::Device;
use xkbcommon::xkb;
use xkeysym::{Keysym, key};

use super::strokes::MOST;
use crate::error::Error;
use crate::types::Key;

/// The kernel counts its keys from 0, X from 8.
const OFFSET: u32 = 8;

/// The keys that write something without another key, in every layout the user has.
pub(super) struct KeyTable {
    /// By layout and symbol.
    keys: HashMap<(u32, u32), u32>,
    layouts: u32,
    /// The same keyboard, to find what writes a text.
    text: String,
}

/// What is down already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum With {
    Nothing,
    Shift,
    /// Control, alt or super. The key may then come from another layout, the first that has it: a keyboard with Cyrillic
    /// letters has no S, but programs take the key that carries it in the user's other layout.
    Shortcut,
}

impl KeyTable {
    /// Reads a keyboard as the system describes it, with a zero at the end.
    pub(super) fn parse(text: &[u8]) -> Result<Self, Error> {
        let text = text.split(|byte| *byte == 0).next().unwrap_or_default();
        let text = std::str::from_utf8(text).map_err(Error::system)?;
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let (format, flags) = (xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(&context, text.to_owned(), format, flags);
        let keymap = keymap.ok_or_else(|| Error::system("the keyboard's table is not valid"))?;
        let mut keys = HashMap::new();
        for code in keymap.min_keycode().raw()..=keymap.max_keycode().raw().min(MOST) {
            if keymap.num_layouts_for_key(code.into()) == 0 {
                continue;
            }
            // A key with fewer layouts than the keyboard answers for the others with the one that counts there.
            for layout in 0..keymap.num_layouts() {
                if let [symbol] = keymap.key_get_syms_by_level(code.into(), layout, 0) {
                    let code = code.saturating_sub(OFFSET);
                    keys.entry((layout, symbol.raw())).or_insert(code);
                }
            }
        }
        Ok(Self {
            keys,
            layouts: keymap.num_layouts(),
            text: text.to_owned(),
        })
    }

    /// The keyboard as the system describes it.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// The key in this layout.
    pub(super) fn find(&self, what: Key, layout: u32, with: With) -> Result<u32, Error> {
        // Together with others, S is the key with the S on it. Alone it would write an s.
        let what = match what {
            Key::Character(character) if with != With::Nothing => {
                let mut small = character.to_lowercase();
                Key::Character(
                    small
                        .next()
                        .filter(|_| small.next().is_none())
                        .unwrap_or(character),
                )
            }
            what => what,
        };
        let symbol = symbol(what)?;
        let find = |layout| self.keys.get(&(layout, symbol)).copied();
        let other = || {
            (0..self.layouts)
                .filter(|_| with == With::Shortcut)
                .find_map(find)
        };
        find(layout).or_else(other).ok_or_else(|| Error::InvalidStep {
            what: format!(
                "the user's keyboard has no key of its own for {what:?}: type it as text, or name the keys that write it"
            ),
        })
    }
}

fn symbol(what: Key) -> Result<u32, Error> {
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
    Ok(symbol)
}

pub(super) fn read_keys(device: &Device) -> Result<Option<KeyTable>, Error> {
    let Some(keymap) = device.keymap() else {
        return Ok(None);
    };
    let table = File::from(keymap.fd.try_clone().map_err(Error::system)?);
    let mut text = vec![0; keymap.size as usize];
    table.read_exact_at(&mut text, 0).map_err(Error::system)?;
    KeyTable::parse(&text).map(Some)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A keyboard with two layouts. In the second, y and z are swapped and я is where q was.
    pub(in crate::wayland) const KEYBOARD: &str = r#"
xkb_keymap {
  xkb_keycodes { minimum = 8; maximum = 255;
    <ESC> = 9; <AE01> = 10; <AD01> = 24; <AD06> = 29; <LCTL> = 37; <AC02> = 39; <AB01> = 52; };
  xkb_types {
    type "ONE_LEVEL" { modifiers = none; level_name[1] = "Any"; };
    type "TWO_LEVEL" { modifiers = Shift; map[Shift] = 2; level_name[1] = "Base"; level_name[2] = "Shift"; };
    type "ALPHABETIC" { modifiers = Shift; map[Shift] = 2; level_name[1] = "Base"; level_name[2] = "Caps"; };
  };
  xkb_compatibility { };
  xkb_symbols {
    key <ESC> { [ Escape ] };
    key <LCTL> { [ Control_L ] };
    key <AE01> { [ 1, exclam ] };
    key <AC02> { [ s, S ] };
    key <AD01> { symbols[1] = [ q, Q ], symbols[2] = [ Cyrillic_ya, Cyrillic_YA ] };
    key <AD06> { symbols[1] = [ y, Y ], symbols[2] = [ z, Z ] };
    key <AB01> { symbols[1] = [ z, Z ], symbols[2] = [ y, Y ] };
  };
};
"#;

    #[test]
    fn a_key_is_found_in_the_layout_in_use() {
        let keys = KeyTable::parse(KEYBOARD.as_bytes()).unwrap();
        for (key, layout, expected) in [
            (Key::Character('y'), 0, 21),
            (Key::Character('y'), 1, 44),
            (Key::Character('s'), 0, 31),
            (Key::Escape, 1, 1),
            (Key::Control, 0, 29),
        ] {
            let found = keys.find(key, layout, With::Nothing);
            assert_eq!(found, Ok(expected), "{key:?} {layout}");
        }
    }

    #[test]
    fn only_a_shortcut_takes_a_key_from_another_layout() {
        let keys = KeyTable::parse(KEYBOARD.as_bytes()).unwrap();
        let q = Key::Character('q');
        for with in [With::Nothing, With::Shift] {
            assert!(keys.find(q, 1, with).is_err(), "it would write я");
        }
        assert_eq!(keys.find(q, 1, With::Shortcut), Ok(16));
    }

    #[test]
    fn a_capital_letter_needs_another_key() {
        let keys = KeyTable::parse(KEYBOARD.as_bytes()).unwrap();
        let capital = Key::Character('S');
        assert!(
            keys.find(capital, 0, With::Nothing).is_err(),
            "it would write s"
        );
        for with in [With::Shift, With::Shortcut] {
            assert_eq!(keys.find(capital, 0, with), Ok(31));
        }
    }

    #[test]
    fn what_no_key_writes_is_refused() {
        let keys = KeyTable::parse(KEYBOARD.as_bytes()).unwrap();
        for key in [
            Key::Character('!'),
            Key::Character('😀'),
            Key::Character('\u{0}'),
            Key::Function(12),
        ] {
            let found = keys.find(key, 0, With::Shortcut);
            assert!(
                matches!(found, Err(Error::InvalidStep { .. })),
                "{key:?}: {found:?}"
            );
        }
    }

    #[test]
    fn a_broken_table_is_refused() {
        assert!(KeyTable::parse(b"nonsense").is_err());
    }
}
