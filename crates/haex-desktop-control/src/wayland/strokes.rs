//! Which keys write a text, for a system that takes only keys. GNOME is one.

use std::collections::HashMap;
use std::ffi::OsString;

use xkbcommon::xkb::{self, compose};
use xkeysym::key;

use crate::error::Error;

/// Down or up, with the kernel's code of the key.
type Stroke = (u32, bool);

/// The kernel counts its keys from 0, X from 8.
const OFFSET: u32 = 8;
/// What X11 programs can receive. Tables have keys above it, for example one that writes a euro sign.
pub(super) const MOST: u32 = 255;
/// The keys that write on a real keyboard, and the right alt key.
const REAL: [std::ops::RangeInclusive<u32>; 5] = [9..=62, 65..=65, 94..=94, 97..=97, 108..=108];
/// The keys of the number pad. Whether they write digits depends on more than the modifiers.
const PAD: std::ops::RangeInclusive<u32> = key::KP_Space..=key::KP_Equal;
/// Accents that write nothing until the next key.
const DEAD: std::ops::RangeInclusive<u32> = key::dead_grave..=0xfe93;

/// What an accent and the key after it write.
#[derive(Default)]
struct Accents {
    /// The table of the user, or that of the system if they have none.
    own: Option<compose::Table>,
    /// That of the system. A table of the user can lack it. GNOME's input method then still puts an accent on a letter, but
    /// writes no accent alone, such as `^`.
    whole: Option<compose::Table>,
}

type Pair = Box<dyn Fn(xkb::Keysym, xkb::Keysym) -> Option<char>>;

impl Accents {
    /// In the order in which they count.
    fn pairs(&self) -> Vec<Pair> {
        let pair = |table: &compose::Table, letters_only: bool| -> Pair {
            let table = table.clone();
            Box::new(move |accent, letter| {
                let mut state = compose::State::new(&table, compose::STATE_NO_FLAGS);
                state.feed(accent);
                state.feed(letter);
                let composed = state.status() == compose::Status::Composed;
                let character = composed.then(|| state.utf8()).flatten();
                only(&character?).filter(|one| !letters_only || one.is_alphabetic())
            })
        };
        let own = self.own.iter().map(|table| pair(table, false));
        own.chain(self.whole.iter().map(|table| pair(table, true)))
            .collect()
    }
}

/// The keys for one character.
#[derive(Clone)]
struct Way {
    strokes: Vec<Stroke>,
    /// An accent comes first, and the system's input method makes one character of both.
    composed: bool,
}

/// Every character that the user's keyboard writes in one layout, also those that take an accent first.
pub(super) struct Strokes {
    of: HashMap<char, Way>,
}

impl Strokes {
    /// `locked` are the modifiers that are locked now: with caps lock, another key writes a small letter.
    pub(super) fn new(keyboard: &str, layout: u32, locked: u32) -> Result<Self, Error> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        // The programs read the same table by the same names.
        let named = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter();
        let locale = named
            .filter_map(std::env::var_os)
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| OsString::from("en_US.UTF-8"));
        let own = compose::Table::new_from_locale(&context, &locale, 0).ok();
        let whole = "include \"%S/en_US.UTF-8/Compose\"\n";
        let whole = compose::Table::new_from_buffer(&context, whole, "en_US.UTF-8", 1, 0).ok();
        if own.is_none() && whole.is_none() {
            tracing::warn!("no table of accents: characters that need one are refused");
        }
        let accents = Accents { own, whole };
        Self::with(&context, keyboard, (layout, locked), &accents)
    }

    fn with(
        context: &xkb::Context,
        keyboard: &str,
        (layout, locked): (u32, u32),
        accents: &Accents,
    ) -> Result<Self, Error> {
        let (format, flags) = (xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(context, keyboard.to_owned(), format, flags);
        let keymap = keymap.ok_or_else(|| Error::system("the keyboard's table is not valid"))?;
        let (real, other): (Vec<u32>, Vec<u32>) = (keymap.min_keycode().raw()
            ..=keymap.max_keycode().raw().min(MOST))
            .partition(|code| REAL.iter().any(|keys| keys.contains(code)));
        let holder = |symbol: u32| {
            real.iter().chain(&other).copied().find(|code| {
                let symbols = keymap.key_get_syms_by_level((*code).into(), layout, 0);
                matches!(symbols, [one] if one.raw() == symbol)
            })
        };
        let shift = holder(key::Shift_L);
        let third = holder(key::ISO_Level3_Shift);
        let ways = [vec![], vec![shift], vec![third], vec![third, shift]];

        // The first way stays: that of a real key, and of those the simplest.
        let mut of = HashMap::new();
        let (mut plain, mut dead) = (Vec::new(), Vec::new());
        let tries = [&real, &other].into_iter();
        for (codes, way) in tries.flat_map(|codes| ways.iter().map(move |way| (codes, way))) {
            let Some(way) = way.iter().copied().collect::<Option<Vec<u32>>>() else {
                continue;
            };
            let mut state = xkb::State::new(&keymap);
            state.update_mask(0, 0, 0, 0, 0, layout);
            for code in &way {
                state.update_key((*code).into(), xkb::KeyDirection::Down);
            }
            // Some users change their layout or lock something with these keys.
            if state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE) != layout
                || state.serialize_mods(xkb::STATE_MODS_LOCKED) != 0
            {
                continue;
            }
            let down = state.serialize_mods(xkb::STATE_MODS_DEPRESSED);
            state.update_mask(down, 0, locked, 0, 0, layout);
            for &code in codes {
                let symbol = state.key_get_one_sym(code.into());
                if PAD.contains(&symbol.raw()) {
                    continue;
                }
                let strokes = strokes(&way, code);
                if DEAD.contains(&symbol.raw()) {
                    dead.push((symbol, strokes));
                } else if let Some(character) = char::from_u32(xkb::keysym_to_utf32(symbol))
                    && !character.is_control()
                {
                    of.entry(character).or_insert_with(|| Way {
                        strokes: strokes.clone(),
                        composed: false,
                    });
                    plain.push((symbol, strokes));
                }
            }
        }
        let accents = accents.pairs();
        for (accent, first) in &dead {
            for (letter, then) in &plain {
                if let Some(character) = accents.iter().find_map(|pair| pair(*accent, *letter)) {
                    of.entry(character).or_insert_with(|| Way {
                        strokes: [first.as_slice(), then].concat(),
                        composed: true,
                    });
                }
            }
        }
        Ok(Self { of })
    }

    /// The keys for this text. No key stays down after them.
    pub(super) fn write(&self, text: &str) -> Result<Vec<Stroke>, Error> {
        let mut all = Vec::new();
        for way in self.ways(text) {
            all.extend(way?.1.strokes.iter().copied());
        }
        Ok(all)
    }

    /// Cuts a text before and after each composed character. GNOME's input method writes such a character at once, but hands
    /// other keys back to the desktop first, so it overtakes those that came right before it.
    pub(super) fn split(&self, text: &str) -> Result<Vec<String>, Error> {
        let mut parts: Vec<String> = Vec::new();
        let mut alone = true;
        for way in self.ways(text) {
            let (character, way) = way?;
            match parts.last_mut() {
                Some(part) if !alone && !way.composed => part.push(character),
                _ => parts.push(character.into()),
            }
            alone = way.composed;
        }
        Ok(parts)
    }

    fn ways(&self, text: &str) -> impl Iterator<Item = Result<(char, &Way), Error>> {
        text.chars().enumerate().map(|(index, character)| {
            // The character itself is not named: the text may be a secret.
            let way = self.of.get(&character).ok_or_else(|| Error::InvalidStep {
                what: format!(
                    "character {} of the text cannot be written with the user's keyboard as it is now, with its layout \
                     and caps lock, and this desktop takes no other",
                    index + 1
                ),
            })?;
            Ok((character, way))
        })
    }
}

fn only(text: &str) -> Option<char> {
    let mut characters = text.chars();
    characters.next().filter(|_| characters.next().is_none())
}

fn strokes(with: &[u32], code: u32) -> Vec<Stroke> {
    let down = with.iter().chain([&code]).map(|code| (*code, true));
    let up = [&code].into_iter().chain(with.iter().rev());
    down.chain(up.map(|code| (*code, false)))
        .map(|(code, down)| (code.saturating_sub(OFFSET), down))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCENTS: &str = r#"
<dead_circumflex> <space> : "^" asciicircum
<dead_acute> <e> : "é" eacute
"#;

    /// A German and an American keyboard, as the system has them.
    fn keyboard() -> (xkb::Context, xkb::Keymap, Accents) {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&context, "", "", "de,us", "", None, 0);
        let accents = compose::Table::new_from_buffer(&context, ACCENTS, "C", 1, 0);
        let accents = Accents {
            own: accents.ok(),
            whole: None,
        };
        (context, keymap.unwrap(), accents)
    }

    /// What a program writes when these keys come.
    fn written(layout: u32, locked: u32, text: &str) -> Result<String, Error> {
        let (context, keymap, accents) = keyboard();
        let table = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let strokes = Strokes::with(&context, &table, (layout, locked), &accents)?;
        let mut keys = xkb::State::new(&keymap);
        keys.update_mask(0, 0, locked, 0, 0, layout);
        let mut composed = compose::State::new(&accents.own.unwrap(), compose::STATE_NO_FLAGS);
        let mut got = String::new();
        for (code, down) in strokes.write(text)? {
            let code = (code + OFFSET).into();
            if down {
                composed.feed(keys.key_get_one_sym(code));
                match composed.status() {
                    compose::Status::Composing => {}
                    compose::Status::Composed => {
                        got.push_str(&composed.utf8().unwrap());
                        composed.reset();
                    }
                    _ => got.push_str(&keys.key_get_utf8(code)),
                }
            }
            let direction = if down {
                xkb::KeyDirection::Down
            } else {
                xkb::KeyDirection::Up
            };
            keys.update_key(code, direction);
        }
        assert_eq!(keys.serialize_mods(xkb::STATE_MODS_DEPRESSED), 0);
        Ok(got)
    }

    #[test]
    fn the_keys_write_the_text_also_with_caps_lock() {
        let (_, keymap, _) = keyboard();
        let caps = 1 << keymap.mod_get_index(xkb::MOD_NAME_CAPS);
        for (locked, sharp) in [(0, "ß"), (caps, "ẞ")] {
            let text = format!("Grü{sharp}e, ÄÖÜ € {{[()]}} @~|\\ 1/2 x^2 é");
            assert_eq!(written(0, locked, &text), Ok(text), "{locked}");
            let text = "zY {[()]} `~^'\" @|\\";
            assert_eq!(written(1, locked, text).as_deref(), Ok(text), "{locked}");
        }
    }

    #[test]
    fn a_character_goes_by_the_keys_of_a_real_keyboard() {
        let (context, keymap, _) = keyboard();
        let table = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let (shift, right_alt) = (42, 100);
        for (layout, character, with, code) in [
            (0, "$", shift, 5),
            (0, "(", shift, 9),
            (0, "€", right_alt, 18),
            (1, "$", shift, 5),
        ] {
            let strokes =
                Strokes::with(&context, &table, (layout, 0), &Accents::default()).unwrap();
            let expected = [(with, true), (code, true), (code, false), (with, false)];
            assert_eq!(strokes.write(character).unwrap(), expected, "{character}");
        }
    }

    #[test]
    fn a_table_of_the_user_without_accents_leaves_those_on_letters() {
        let (context, keymap, system) = keyboard();
        let table = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let own = "<Multi_key> <a> <a> : \"x\"\n";
        let accents = Accents {
            own: compose::Table::new_from_buffer(&context, own, "C", 1, 0).ok(),
            whole: system.own,
        };
        assert!(accents.own.is_some());
        let strokes = Strokes::with(&context, &table, (0, 0), &accents).unwrap();
        assert!(strokes.write("é").is_ok());
        assert!(strokes.write("^").is_err(), "it would be lost");
    }

    #[test]
    fn a_composed_character_is_a_part_of_its_own() {
        let (context, keymap, accents) = keyboard();
        let table = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let split = |layout, text| {
            let strokes = Strokes::with(&context, &table, (layout, 0), &accents);
            strokes.unwrap().split(text).unwrap()
        };
        assert_eq!(split(0, "ab^^c dé"), ["ab", "^", "^", "c d", "é"]);
        assert_eq!(split(1, "ab^^c"), ["ab^^c"]);
        assert!(split(0, "").is_empty());
    }

    #[test]
    fn what_the_layout_does_not_have_is_refused_without_naming_it() {
        let refused = written(1, 0, "abcü").unwrap_err().to_string();
        assert!(refused.contains("character 4") && !refused.contains('ü'));
        assert!(written(0, 0, "😀").is_err());
        // This key writes a capital one then.
        let (_, keymap, _) = keyboard();
        let caps = 1 << keymap.mod_get_index(xkb::MOD_NAME_CAPS);
        assert!(written(0, caps, "ß").is_err());
    }
}
