//! The messages that fill the belt while nobody sends one.

use std::collections::HashSet;
use std::path::Path;

use rand::Rng;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use serde::Deserialize;

use super::parse::{CATEGORIES, Label};

const MAX_CHARS: usize = 280;

/// `truth` and `category` are the answer key for the statistics; the model
/// never sees them.
#[derive(Clone, Debug, Deserialize)]
pub struct RandomMessage {
    pub id: String,
    pub text: String,
    pub truth: Label,
    pub category: String,
}

pub fn load(path: &Path) -> Result<Vec<RandomMessage>, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&raw).map_err(|e| format!("{}: {e}", path.display()))
}

fn parse(raw: &str) -> Result<Vec<RandomMessage>, String> {
    #[derive(Deserialize)]
    struct File {
        messages: Vec<RandomMessage>,
    }
    let File { messages } = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if messages.is_empty() {
        return Err("no messages".into());
    }
    let mut ids = HashSet::new();
    for m in &messages {
        let chars = m.text.chars().count();
        if !ids.insert(m.id.as_str()) {
            return Err(format!("{}: this id is used twice", m.id));
        }
        if m.text.trim().is_empty() || chars > MAX_CHARS {
            return Err(format!("{}: the text must have 1 to {MAX_CHARS} characters, it has {chars}", m.id));
        }
        if !CATEGORIES.contains(&m.category.as_str()) {
            return Err(format!("{}: unknown category {:?}", m.id, m.category));
        }
    }
    Ok(messages)
}

/// Draws every message once, in random order, before any comes again.
pub struct ShuffleBag {
    messages: Vec<RandomMessage>,
    /// Still in the bag; drawn from the end.
    left: Vec<usize>,
    last: Option<usize>,
    rng: StdRng,
}

impl ShuffleBag {
    /// `messages` must not be empty (`load` checks it).
    pub fn new(messages: Vec<RandomMessage>, rng: StdRng) -> ShuffleBag {
        ShuffleBag { messages, left: Vec::new(), last: None, rng }
    }

    pub fn draw(&mut self) -> RandomMessage {
        if self.left.is_empty() {
            self.left = (0..self.messages.len()).collect();
            self.left.shuffle(&mut self.rng);
            let end = self.left.len() - 1;
            // Never the same message twice in a row.
            if end > 0 && self.left.last() == self.last.as_ref() {
                self.left.swap(end, self.rng.gen_range(0..end));
            }
        }
        self.last = self.left.pop();
        self.messages[self.last.unwrap_or(0)].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    fn messages(n: usize) -> Vec<RandomMessage> {
        let message =
            |i| RandomMessage { id: format!("r{i}"), text: "hi".into(), truth: Label::Ham, category: "none".into() };
        (0..n).map(message).collect()
    }

    #[test]
    fn everything_once_and_never_twice_in_a_row() {
        for seed in 0..200 {
            let mut bag = ShuffleBag::new(messages(3), StdRng::seed_from_u64(seed));
            let drawn: Vec<String> = (0..30).map(|_| bag.draw().id).collect();
            assert!(drawn.chunks(3).all(|c| c.iter().collect::<HashSet<_>>().len() == 3), "{drawn:?}");
            assert!(drawn.windows(2).all(|w| w[0] != w[1]), "{drawn:?}");
        }
        let mut one = ShuffleBag::new(messages(1), StdRng::seed_from_u64(0));
        assert_eq!((one.draw().id, one.draw().id), ("r0".into(), "r0".into()));
    }

    #[test]
    fn the_shipped_file() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/post/random_messages_en.json");
        let all = load(&path).unwrap();
        assert_eq!(all.len(), 157);
        assert_eq!(all.iter().filter(|m| m.truth == Label::Spam).count(), 70);
        let mut bag = ShuffleBag::new(all, StdRng::from_entropy());
        let ids: HashSet<String> = (0..157).map(|_| bag.draw().id).collect();
        assert_eq!(ids.len(), 157);
    }

    #[test]
    fn broken_files_are_refused() {
        let one = |id: &str, text: &str, truth: &str, category: &str| {
            format!(r#"{{"id":"{id}","text":"{text}","truth":"{truth}","category":"{category}"}}"#)
        };
        let file = |items: &[String]| parse(&format!(r#"{{"messages":[{}]}}"#, items.join(",")));
        let good = one("a", "hi", "ham", "none");
        assert!(file(std::slice::from_ref(&good)).is_ok());
        assert!(file(&[]).is_err());
        assert!(file(&[good.clone(), good]).unwrap_err().contains("twice"));
        assert!(file(&[one("a", "", "ham", "none")]).unwrap_err().contains("1 to 280"));
        assert!(file(&[one("a", &"x".repeat(281), "ham", "none")]).unwrap_err().contains("281"));
        assert!(file(&[one("a", "hi", "maybe", "none")]).is_err());
        assert!(file(&[one("a", "hi", "spam", "toxic")]).unwrap_err().contains("toxic"));
    }
}
