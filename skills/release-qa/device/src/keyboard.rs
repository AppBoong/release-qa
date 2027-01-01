//! Keys of a hardware keyboard: named ones, and the ones that write a text.

use std::time::Duration;

use anyhow::{Result, bail};

const SHIFT: u16 = 0xe1;
const CONTROL: u16 = 0xe0;
const COMMAND: u16 = 0xe3;
const SPACE: u16 = 0x2c;
/// Chooses the Latin keyboard, whatever was chosen before.
const LATIN: u16 = 0x91;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub with: Option<u16>,
    pub key: u16,
    /// Not sooner than this after the last change of language: the phone shows a list of
    /// languages for a moment, and that list swallows some keys.
    pub after_change: Duration,
    pub changes: bool,
}

fn stroke(with: Option<u16>, key: u16) -> Stroke {
    Stroke { with, key, after_change: Duration::ZERO, changes: false }
}

pub fn named(name: &str) -> Result<Stroke> {
    let (with, key) = match name {
        "return" => (None, 0x28),
        "escape" => (None, 0x29),
        "delete" => (None, 0x2a),
        "tab" => (None, 0x2b),
        "space" => (None, SPACE),
        "right" => (None, 0x4f),
        "left" => (None, 0x50),
        "down" => (None, 0x51),
        "up" => (None, 0x52),
        "select-all" => (Some(COMMAND), 0x04),
        "undo" => (Some(COMMAND), 0x1d),
        _ => bail!("no key {name:?}: return, escape, delete, tab, space, left, right, up, down, select-all, undo"),
    };
    Ok(stroke(with, key))
}

/// The keys for Hangul on a Korean two-set keyboard, by the Latin letter on them.
const FIRST: [&str; 19] = ["r", "R", "s", "e", "E", "f", "a", "q", "Q", "t", "T", "d", "w", "W", "c", "z", "x", "v", "g"];
const VOWEL: [&str; 21] =
    ["k", "o", "i", "O", "j", "p", "u", "P", "h", "hk", "ho", "hl", "y", "n", "nj", "np", "nl", "b", "m", "ml", "l"];
const LAST: [&str; 28] = [
    "", "r", "R", "rt", "s", "sw", "sg", "e", "f", "fr", "fa", "fq", "ft", "fx", "fv", "fg", "a", "q", "qt", "t", "T", "d",
    "w", "c", "z", "x", "v", "g",
];
/// The single letters ㄱ to ㅎ, as in ㅋㅋ.
const LETTER: [&str; 30] = [
    "r", "R", "rt", "s", "sw", "sg", "e", "E", "f", "fr", "fa", "fq", "ft", "fx", "fv", "fg", "a", "q", "Q", "qt", "t", "T",
    "d", "w", "W", "c", "z", "x", "v", "g",
];

fn hangul(c: char) -> Option<String> {
    let n = c as usize;
    match c {
        '가'..='힣' => {
            let s = n - '가' as usize;
            Some([FIRST[s / 588], VOWEL[s % 588 / 28], LAST[s % 28]].concat())
        }
        'ㄱ'..='ㅎ' => Some(LETTER[n - 'ㄱ' as usize].into()),
        'ㅏ'..='ㅣ' => Some(VOWEL[n - 'ㅏ' as usize].into()),
        _ => None,
    }
}

/// The key of a character on a US keyboard.
fn latin(c: char) -> Option<Stroke> {
    const PLAIN: &str = "abcdefghijklmnopqrstuvwxyz1234567890\n\u{1b}\u{8}\t -=[]\\\u{0};'`,./";
    const SHIFTED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()\u{0}\u{0}\u{0}\u{0}\u{0}_+{}|\u{0}:\"~<>?";
    if c != '\n' && c.is_control() {
        return None;
    }
    let on = |keys: &str| keys.chars().position(|k| k == c).map(|i| 0x04 + i as u16);
    on(PLAIN).map(|k| stroke(None, k)).or_else(|| on(SHIFTED).map(|k| stroke(Some(SHIFT), k)))
}

/// The strokes that write `text`, changing between the Latin and the Korean keyboard as needed.
/// Korean works when the phone showed its Korean keyboard last.
pub fn text(text: &str) -> Result<Vec<Stroke>> {
    const LIST: Duration = Duration::from_millis(1700);
    let change = |with, key, after_change| Stroke { with, key, after_change, changes: true };
    let chars: Vec<char> = text.chars().collect();
    // Whether the character needs one keyboard. Digits, spaces and most signs are on both.
    let needs_korean = |c: char| match c {
        _ if hangul(c).is_some() => Some(true),
        'a'..='z' | 'A'..='Z' | '\\' | '|' | '`' | '~' => Some(false),
        _ => None,
    };
    let mut strokes = vec![change(None, LATIN, Duration::ZERO)];
    let mut korean = false;
    for (i, c) in chars.iter().enumerate() {
        // Away from Korean right after its last letter: a space typed first would be lost.
        let wanted = needs_korean(*c).or_else(|| {
            let next = chars[i..].iter().find_map(|c| needs_korean(*c));
            (korean && next == Some(false)).then_some(false)
        });
        if wanted.is_some_and(|w| w != korean) {
            korean = !korean;
            strokes.push(if korean { change(Some(CONTROL), SPACE, LIST) } else { change(None, LATIN, LIST) });
        }
        if let Some(keys) = hangul(*c) {
            strokes.extend(keys.chars().filter_map(latin));
        } else if let Some(s) = latin(*c) {
            strokes.push(Stroke { after_change: if matches!(c, ' ' | '\n') { LIST } else { Duration::ZERO }, ..s });
        } else {
            bail!("character {} can't be typed: only Hangul, Latin letters, digits and common signs. Ask the person to type it", i + 1);
        }
    }
    Ok(strokes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strokes as letters, with `<` and `>` for the change to Latin and to Korean.
    fn typed(s: &str) -> String {
        const KEYS: &str = "abcdefghijklmnopqrstuvwxyz1234567890\n???_-=[]\\?;'`,./";
        text(s)
            .unwrap()
            .iter()
            .map(|k| match (k.changes, k.with) {
                (true, None) => '<',
                (true, Some(_)) => '>',
                (false, with) => {
                    let c = KEYS.chars().nth(k.key as usize - 4).unwrap();
                    if with.is_some() { c.to_ascii_uppercase() } else { c }
                }
            })
            .collect()
    }

    #[test]
    fn writes_latin_and_korean() {
        assert_eq!(typed("Hi a-1"), "<Hi_a-1");
        assert_eq!(typed("안녕 하세요"), "<>dkssud_gktpdy");
        assert_eq!(typed("값 까닭 ㅋㅋ"), "<>rkqt_Rkekfr_zz");
        assert_eq!(typed("왜 Seoul 1호"), "<>dho<_Seoul_1>gh");
        assert_eq!(typed("좋아 2"), "<>whgdk_2");
        assert!(text("👍").is_err() && text("a\tb").is_err() && text("é").is_err());
    }

    #[test]
    fn signs_are_where_a_us_keyboard_has_them() {
        let at = |c| latin(c).map(|s| (s.with.is_some(), s.key));
        assert_eq!(at('1'), Some((false, 0x1e)));
        assert_eq!(at('0'), Some((false, 0x27)));
        assert_eq!(at('@'), Some((true, 0x1f)));
        assert_eq!(at('-'), Some((false, 0x2d)));
        assert_eq!(at('_'), Some((true, 0x2d)));
        assert_eq!(at('|'), Some((true, 0x31)));
        assert_eq!(at(';'), Some((false, 0x33)));
        assert_eq!(at(':'), Some((true, 0x33)));
        assert_eq!(at('/'), Some((false, 0x38)));
        assert_eq!(at('?'), Some((true, 0x38)));
        assert_eq!(at('\n'), Some((false, 0x28)));
    }

    #[test]
    fn every_key_is_one_the_phone_knows() {
        use idevice::core_device::hid::KeyboardUsage;
        for s in text("aZ 값!").unwrap() {
            assert!(KeyboardUsage::new(s.key).is_ok() && s.with.is_none_or(|w| KeyboardUsage::new(w).is_ok()), "{s:?}");
        }
        assert!(named("undo").is_ok() && named("f99").is_err());
    }
}
