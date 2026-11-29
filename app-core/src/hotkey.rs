//! The Replay's global hotkey as the config and the host page write it (issue #50): `Ctrl+Alt+R`,
//! modifiers in that order (`Ctrl`, `Alt`, `Shift`, `Meta`: Win or Cmd), the key last. Each OS's
//! `Platform::register_hotkey` turns a `Combo` into its own key codes.

/// `Ctrl+Alt+R` on Windows, `⌃⌥R` on the Mac: Ctrl and Alt are the same words on both.
pub const DEFAULT: &str = "Ctrl+Alt+R";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// `A`-`Z`.
    Letter(char),
    /// `0`-`9`.
    Digit(char),
    /// F1-F12.
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: Key,
}

/// A combination in its one written form; `None` otherwise, or with no Ctrl, Alt or Meta (a bare
/// key or Shift alone would take a key away from every game and text box).
pub fn parse(text: &str) -> Option<Combo> {
    let mut rest = text;
    let mut modifier = |name: &str| match rest.strip_prefix(name) {
        Some(after) => {
            rest = after;
            true
        }
        None => false,
    };
    let (ctrl, alt, shift, meta) = (modifier("Ctrl+"), modifier("Alt+"), modifier("Shift+"), modifier("Meta+"));
    if !(ctrl || alt || meta) {
        return None;
    }
    Some(Combo { ctrl, alt, shift, meta, key: key(rest)? })
}

fn key(text: &str) -> Option<Key> {
    let mut chars = text.chars();
    match (chars.next()?, chars.next()) {
        (c @ 'A'..='Z', None) => Some(Key::Letter(c)),
        (c @ '0'..='9', None) => Some(Key::Digit(c)),
        ('F', Some(_)) => {
            let n: u8 = text[1..].parse().ok()?;
            ((1..=12).contains(&n) && n.to_string() == text[1..]).then_some(Key::F(n))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// The table `server/test/form.test.js` reads too: the page and the core agree on what a combination is.
    fn cases() -> Value {
        serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/hotkey-cases.json")).unwrap()).unwrap()
    }

    #[test]
    fn the_shared_table_says_what_a_combination_is() {
        let cases = cases();
        for case in cases["valid"].as_array().unwrap() {
            assert!(parse(case["combo"].as_str().unwrap()).is_some(), "{case}");
        }
        for text in cases["invalid"].as_array().unwrap() {
            assert_eq!(parse(text.as_str().unwrap()), None, "{text}");
        }
    }

    #[test]
    fn a_combination_reads_as_its_modifiers_and_key() {
        assert_eq!(parse(DEFAULT), Some(Combo { ctrl: true, alt: true, shift: false, meta: false, key: Key::Letter('R') }));
        assert_eq!(parse("Ctrl+Shift+5"), Some(Combo { ctrl: true, alt: false, shift: true, meta: false, key: Key::Digit('5') }));
        assert_eq!(parse("Meta+F12"), Some(Combo { ctrl: false, alt: false, shift: false, meta: true, key: Key::F(12) }));
    }
}
