//! Message texts: what visitors may send, and `clean_text` of `spam_data.py`.

use std::collections::HashSet;
use std::path::Path;

use crate::util::sha256_hex;

/// The model reads at most this many characters of a message.
pub const MODEL_MAX_CHARS: usize = 600;
const NAME_MAX_CHARS: usize = 20;

/// `clean_text()` of `spam_data.py`, the same for every input.
pub fn clean_text(text: &str) -> String {
    // `str.strip()` also removes U+001C to U+001F.
    let is_space = |c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c);
    let spaced = text.replace('\r', " ");
    let mut out = String::with_capacity(spaced.len());
    let (mut in_spaces, mut newlines) = (false, 0);
    for c in spaced.trim_matches(is_space).chars() {
        let blank = c == ' ' || c == '\t';
        newlines = if c == '\n' { newlines + 1 } else { 0 };
        if newlines <= 2 && !(blank && in_spaces) {
            out.push(if blank { ' ' } else { c });
        }
        in_spaces = blank;
    }
    match out.char_indices().nth(MODEL_MAX_CHARS) {
        Some((end, _)) => out[..end].to_string(),
        None => out,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadText {
    /// Control characters other than newline and tab.
    Control,
    Empty,
    TooLong,
}

/// Checks a visitor's text and returns it the way everyone will see it.
pub fn check_text(raw: &str, max_chars: usize) -> Result<String, BadText> {
    const ZERO_WIDTH: [char; 5] = ['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}'];
    let text = raw.replace(ZERO_WIDTH, "").replace("\r\n", "\n").replace('\r', "\n");
    if text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(BadText::Control);
    }
    let text = text.trim();
    if text.is_empty() {
        return Err(BadText::Empty);
    }
    if text.chars().count() > max_chars {
        return Err(BadText::TooLong);
    }
    Ok(text.to_string())
}

/// The name shown with a message: the given one when it is allowed, otherwise
/// `Pengunjung-XXXX`, which only depends on the (hashed) session.
pub fn display_name(given: Option<&str>, session_hash: &str, blocklist: &Blocklist) -> String {
    let allowed = |n: &&str| {
        (1..=NAME_MAX_CHARS).contains(&n.chars().count())
            && n.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
            && !blocklist.matches(n)
    };
    match given.map(str::trim).filter(allowed) {
        Some(name) => name.to_string(),
        None => format!("Pengunjung-{}", &session_hash[session_hash.len() - 4..]),
    }
}

/// Sessions are only kept and compared as a hash.
pub fn hash_session(session: &uuid::Uuid) -> String {
    sha256_hex(session.to_string().as_bytes())
}

/// Words, the way the game counts them (`split(/\s+/)`).
pub fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Words nobody may send (`POST_BLOCKLIST_PATH`).
#[derive(Clone, Debug, Default)]
pub struct Blocklist(HashSet<String>);

impl Blocklist {
    pub fn load(path: &Path) -> Result<Blocklist, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Blocklist::parse(&raw).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// One word per line. Anything else would never match, so it is an error.
    pub fn parse(raw: &str) -> Result<Blocklist, String> {
        let mut words = HashSet::new();
        for (i, line) in raw.lines().enumerate() {
            let word = line.trim().to_lowercase();
            if !word.chars().all(char::is_alphanumeric) {
                return Err(format!("line {} is not a single word", i + 1));
            }
            if !word.is_empty() {
                words.insert(word);
            }
        }
        Ok(Blocklist(words))
    }

    pub fn matches(&self, text: &str) -> bool {
        !self.0.is_empty() && text.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| self.0.contains(w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_of_visitors() {
        let check = |s: &str| check_text(s, 280);
        assert_eq!(check("  hi\r\nthere\rfriend\t! ").unwrap(), "hi\nthere\nfriend\t!");
        assert_eq!(check("\u{feff}a\u{200b}b\u{200c}c\u{200d}d\u{2060}").unwrap(), "abcd");
        for c in ['\0', '\u{7}', '\u{1b}', '\u{7f}', '\u{85}', '\u{9b}'] {
            assert_eq!(check(&format!("a{c}b")), Err(BadText::Control), "{c:?}");
        }
        for s in ["", "  \n\t ", "\u{200b}\u{feff}", "\u{a0}\u{3000}"] {
            assert_eq!(check(s), Err(BadText::Empty), "{s:?}");
        }
        assert!(check(&"😂".repeat(280)).is_ok());
        assert_eq!(check(&"😂".repeat(281)), Err(BadText::TooLong));
        assert!(check(&format!("  {}  ", "x".repeat(280))).is_ok(), "trimmed before counting");
    }

    #[test]
    fn names() {
        let hash = hash_session(&uuid::Uuid::nil());
        let blocked = Blocklist::parse("jelek").unwrap();
        let name = |n| display_name(n, &hash, &blocked);
        let fallback = format!("Pengunjung-{}", &hash[60..]);
        for ok in ["Dina", "a", "Budi_2-x y", "José", "12345678901234567890"] {
            assert_eq!(name(Some(ok)), ok);
        }
        assert_eq!(name(Some("  Dina ")), "Dina");
        for bad in ["", "   ", "<b>Dina</b>", "a\nb", "123456789012345678901", "a.b", "si-JELEK"] {
            assert_eq!(name(Some(bad)), fallback, "{bad:?}");
        }
        assert_eq!(name(None), fallback);
    }

    #[test]
    fn blocklist_matches_whole_words() {
        let list = Blocklist::parse("jelek\n\n Bodoh \n").unwrap();
        assert!(list.matches("Kamu JELEK!") && list.matches("dasar,bodoh"));
        assert!(!list.matches("kejelekan") && !list.matches(""));
        assert!(!Blocklist::default().matches("jelek"));
        assert_eq!(Blocklist::parse("satu\ndua kata").unwrap_err(), "line 2 is not a single word");
    }

    #[test]
    fn words() {
        assert_eq!(word_count("Your parcel is on hold, pay the fee at parcel-fee.site"), 10);
        assert_eq!(word_count(" a\n\nb\tc "), 3);
    }
}
