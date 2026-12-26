//! Which key of the user's keyboard stands for a named key or a character of a shortcut.

use super::sys::Layout;
use crate::error::Error;
use crate::types::Key;

/// The keys that carry the digits, from 0 to 9, on every keyboard.
const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
/// F1 to F20. There are no more on a Mac.
const FUNCTIONS: [u16; 20] = [
    122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
];

/// `held` are the keys that are down already.
pub(super) async fn find(key: Key, held: &[Key]) -> Result<u16, Error> {
    let Key::Character(character) = key else {
        return named(key);
    };
    let layout = Layout::now().await?;
    let key_for = |character, with_command| layout.key_for(character, with_command);
    written(character, held, key_for).ok_or_else(|| Error::InvalidStep {
        what: format!(
            "the user's keyboard has no key of its own for {key:?}: type it as text, or name the keys that write it"
        ),
    })
}

/// `key_for` finds the key that writes a character, alone or together with Command.
fn written(
    character: char,
    held: &[Key],
    key_for: impl Fn(char, bool) -> Option<u16>,
) -> Option<u16> {
    if character.is_control() {
        return None;
    }
    let with = [Key::Shift, Key::Control, Key::Alt, Key::Super];
    // Together with these, S is the key with the S on it. Alone it would write an s.
    let mut small = character.to_lowercase();
    let character = match (small.next(), small.next()) {
        (Some(small), None) if held.iter().any(|key| with.contains(key)) => small,
        _ => character,
    };
    let found = key_for(character, false);
    let shortcut = [Key::Control, Key::Alt, Key::Super];
    if !held.iter().any(|key| shortcut.contains(key)) {
        return found;
    }
    // Keyboards without Latin letters have them while Command is down.
    found.or_else(|| key_for(character, true)).or_else(|| {
        let digit = character.to_digit(10)?;
        DIGITS.get(digit as usize).copied()
    })
}

fn named(key: Key) -> Result<u16, Error> {
    let function = |number: u8| {
        let index = usize::from(number).checked_sub(1)?;
        FUNCTIONS.get(index).copied()
    };
    let code = match key {
        Key::Character(_) => None,
        Key::Function(number) => function(number),
        Key::Enter => Some(36),
        Key::Tab => Some(48),
        Key::Escape => Some(53),
        Key::Backspace => Some(51),
        Key::Delete => Some(117),
        // Where others have it, a Mac has Help.
        Key::Insert => Some(114),
        Key::Home => Some(115),
        Key::End => Some(119),
        Key::PageUp => Some(116),
        Key::PageDown => Some(121),
        Key::Up => Some(126),
        Key::Down => Some(125),
        Key::Left => Some(123),
        Key::Right => Some(124),
        Key::Shift => Some(56),
        Key::Control => Some(59),
        Key::Alt => Some(58),
        Key::Super => Some(55),
    };
    code.ok_or_else(|| Error::InvalidStep {
        what: format!("there is no key {key:?}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some keys of an American keyboard.
    fn latin(character: char, _: bool) -> Option<u16> {
        let keys = [('a', 0), ('s', 1), ('1', 18)];
        keys.iter().find(|one| one.0 == character).map(|one| one.1)
    }

    /// Of a Russian one, which has Latin letters only together with Command.
    fn russian(character: char, with_command: bool) -> Option<u16> {
        match (character, with_command) {
            ('ф', false) => Some(0),
            (_, true) => latin(character, true),
            _ => None,
        }
    }

    #[test]
    fn a_shortcut_finds_its_key() {
        let command = [Key::Super];
        assert_eq!(written('s', &command, latin), Some(1));
        assert_eq!(written('S', &command, latin), Some(1));
        assert_eq!(written('s', &[], latin), Some(1));
        assert_eq!(written('S', &[], latin), None, "it needs shift");
        assert_eq!(written('S', &[Key::Character('a')], latin), None);
        assert_eq!(written('S', &[Key::Shift], latin), Some(1));
        assert_eq!(written('я', &[], latin), None);
        assert_eq!(written('\n', &command, latin), None);
    }

    #[test]
    fn other_keyboards_find_latin_shortcuts_too() {
        let command = [Key::Super];
        assert_eq!(written('a', &command, russian), Some(0));
        assert_eq!(written('a', &[], russian), None);
        assert_eq!(written('ф', &[], russian), Some(0));
        // Where a digit needs shift, as on a French one, its key still is the one with the digit.
        assert_eq!(written('2', &command, |_, _| None), Some(19));
    }

    #[test]
    fn a_mac_has_twenty_function_keys() {
        assert_eq!(named(Key::Function(1)), Ok(122));
        assert_eq!(named(Key::Function(20)), Ok(90));
        for number in [0, 21, 24] {
            assert!(named(Key::Function(number)).is_err());
        }
    }
}
