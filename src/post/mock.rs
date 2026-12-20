//! Classification by words, without a model: `mock_classify` of
//! `export_golden_spam.py`. For `POST_LLM_MODE=mock`, and whenever the model
//! is late, down or unreadable.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use super::parse::{Label, NONE, SCAM, Verdict};
use super::text::clean_text;

pub const SPAM_WORDS: [&str; 40] = [
    "account",
    "admin",
    "bank",
    "bonus",
    "cash",
    "casino",
    "claim",
    "click",
    "code",
    "diblokir",
    "fee",
    "free",
    "gacor",
    "gift",
    "gratis",
    "hadiah",
    "klik",
    "kode",
    "link",
    "loan",
    "locked",
    "menang",
    "otp",
    "password",
    "pinjaman",
    "prize",
    "pulsa",
    "rekening",
    "reward",
    "segera",
    "selected",
    "slot",
    "suspended",
    "transfer",
    "undian",
    "urgent",
    "verify",
    "win",
    "winner",
    "won",
];
/// The first rule with a word of the message names the category.
pub const CATEGORY_RULES: [(&str, &[&str]); 4] = [
    (
        "phishing",
        &["account", "akun", "code", "diblokir", "kode", "locked", "login", "otp", "password", "suspended", "verify"],
    ),
    ("gambling", &["bet", "casino", "gacor", "jackpot", "judi", "slot", "spins", "togel"]),
    ("loan", &["cair", "credit", "loan", "loans", "pinjaman", "pinjol"]),
    ("promo", &["discount", "diskon", "followers", "off", "promo", "sale", "subscribe"]),
];
pub const DOMAIN_REGEX: &str = r"(https?://|\b[\w-]+\.(com|net|org|info|site|top|xyz|ly|id|apk|link|live|online)\b)";

static DOMAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(DOMAIN_REGEX).expect("valid pattern"));

pub fn mock_classify(text: &str) -> Verdict {
    let text = clean_text(text).to_lowercase();
    let is_word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let words: HashSet<&str> = text.split(|c| !is_word(c)).filter(|w| !w.is_empty()).collect();
    let hits = SPAM_WORDS.iter().filter(|w| words.contains(*w)).count() + usize::from(DOMAIN.is_match(&text));
    let score = hits as f64;
    let (label, p, category) = if hits < 2 {
        (Label::Ham, (0.05 + 0.2 * score).min(0.45), NONE)
    } else {
        let rule = CATEGORY_RULES.iter().find(|(_, any)| any.iter().any(|w| words.contains(w)));
        (Label::Spam, (0.15 + 0.2 * score).min(0.95), rule.map_or(SCAM, |(category, _)| category))
    };
    Verdict { label, p_spam: Some(p), category: Some(category), p_missing: false }
}
