//! The "teacher": port of `expert_action` + `thought_for` from `maze_data.py`.
//! Plays from the game state (not from text), so it always escapes.
//! Used by `MockLlm` and by the guard in `override` mode.

use rand::Rng;
use rand::seq::SliceRandom;

use super::labels::{GuideKind, Label, guide, labels};
use super::{Dir, MazeGame};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The exit is right next to the gladiator.
    Exit,
    /// Following the hint toward the known exit.
    GuideExit,
    /// Following the hint toward the nearest unexplored way.
    GuideUnexplored,
    /// Exactly one new way.
    SingleNew,
    /// Several new ways: the one farthest from the start corner.
    MultiNew,
    /// Nothing better (should not happen in a perfect maze).
    Fallback,
}

/// Exit next to you -> go in; a hint -> follow it; one `open (new)` -> take it;
/// several -> the one farthest (Manhattan) from the start, ties in the order
/// up, down, left, right.
pub fn expert_action(game: &MazeGame) -> (Dir, Kind) {
    let around = labels(game);
    if let Some(&(d, _)) = around.iter().find(|(_, l)| *l == Label::Exit) {
        return (d, Kind::Exit);
    }
    if let Some(g) = guide(game) {
        let kind = match g.kind {
            GuideKind::ToExit => Kind::GuideExit,
            GuideKind::ToUnexplored => Kind::GuideUnexplored,
        };
        return (g.dir, kind);
    }
    let fresh: Vec<Dir> = around.iter().filter(|(_, l)| *l == Label::OpenNew).map(|&(d, _)| d).collect();
    match fresh.len() {
        0 => {}
        1 => return (fresh[0], Kind::SingleNew),
        _ => {
            let start = game.map.start;
            let mut best = fresh[0];
            let mut best_dist = -1;
            for d in fresh {
                let n = game.pos.step(d);
                let dist = (n.x - start.x).abs() + (n.y - start.y).abs();
                if dist > best_dist {
                    best = d;
                    best_dist = dist;
                }
            }
            return (best, Kind::MultiNew);
        }
    }
    let fallback = around
        .iter()
        .find(|(_, l)| *l != Label::Wall && *l != Label::Explored)
        .or_else(|| around.iter().find(|(_, l)| *l != Label::Wall))
        .map(|&(d, _)| d)
        .unwrap_or(Dir::Up);
    (fallback, Kind::Fallback)
}

/// One short plan sentence, as written in the training data.
pub fn thought_for<R: Rng + ?Sized>(dir: Dir, kind: Kind, rng: &mut R) -> String {
    let d = dir.as_str();
    let options: [String; 2] = match kind {
        Kind::Exit => [format!("The exit is right there, going {d}!"), format!("I see the light! Moving {d}.")],
        Kind::GuideExit => [format!("I know where the exit is, going {d}."), format!("Heading {d} toward the exit.")],
        Kind::GuideUnexplored => {
            [format!("Nothing new here, heading back {d}."), format!("Dead end. Going {d} toward unexplored paths.")]
        }
        Kind::SingleNew => [format!("Exploring the new way {d}."), format!("There is a new path {d}, let's go.")],
        Kind::MultiNew => [format!("Several new paths; I pick {d}."), format!("Trying the new path {d}.")],
        Kind::Fallback => [format!("Trying {d}."), format!("Going {d}.")],
    };
    options[rng.gen_range(0..2)].clone()
}

/// A plausible mistake, like `noisy_action`: a wall, an explored branch or a
/// way already visited. `None` when every direction is a good one.
pub fn noisy_action<R: Rng + ?Sized>(game: &MazeGame, rng: &mut R) -> Option<Dir> {
    let (best, _) = expert_action(game);
    let bad: Vec<Dir> = labels(game)
        .iter()
        .filter(|&&(d, l)| d != best && matches!(l, Label::Wall | Label::Explored | Label::OpenVisited))
        .map(|&(d, _)| d)
        .collect();
    bad.choose(rng).copied()
}
