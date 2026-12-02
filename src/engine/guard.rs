//! Guard against sure-waste moves (a small model tends to repeat its last call).

use crate::maze::labels::{Label, guide, labels};
use crate::maze::{Dir, MazeGame};

pub const REASON_WALL_HIT: &str = "that is a wall you already hit";
pub const REASON_EXPLORED: &str = "that way is explored, nothing left there";
pub const REASON_NEW_HERE: &str = "there is a new way here";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wasted {
    pub reason: &'static str,
    /// Better moves: the EXIT, else the new ways, else the hint.
    pub choices: Vec<Dir>,
}

/// `Some` when moving `dir` is a sure waste:
/// - a wall already hit from this cell (the first bump still plays),
/// - an `explored (nothing left)` branch,
/// - `open (visited)` while an `open (new)` way is right here.
pub fn check(game: &MazeGame, dir: Dir) -> Option<Wasted> {
    let around = labels(game);
    let label = around.iter().find(|(d, _)| *d == dir).map(|&(_, l)| l)?;
    let has_new = around.iter().any(|(_, l)| *l == Label::OpenNew);
    let reason = match label {
        Label::Wall if game.has_bumped(game.pos, dir) => REASON_WALL_HIT,
        Label::Explored => REASON_EXPLORED,
        Label::OpenVisited if has_new => REASON_NEW_HERE,
        _ => return None,
    };
    Some(Wasted { reason, choices: choices(game) })
}

fn choices(game: &MazeGame) -> Vec<Dir> {
    let around = labels(game);
    let with = |want: Label| -> Vec<Dir> { around.iter().filter(|(_, l)| *l == want).map(|&(d, _)| d).collect() };
    let exit = with(Label::Exit);
    if !exit.is_empty() {
        return exit;
    }
    let fresh = with(Label::OpenNew);
    if !fresh.is_empty() {
        return fresh;
    }
    if let Some(g) = guide(game) {
        return vec![g.dir];
    }
    with(Label::OpenVisited)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maze::{Difficulty, Level, MazeMap, Point};

    /// The map of `maze-map-tools.md` (start (1,13), exit (19,13)).
    fn doc_game() -> MazeGame {
        let rows = [
            "#####################",
            "#.............#.....#",
            "###.###.#######.#.###",
            "#...#...#...#...#...#",
            "#.###.###.#.#.#####.#",
            "#.#...#...#.....#...#",
            "#.###.#.#######.#.#.#",
            "#...#.#...#...#.#.#.#",
            "###.#.###.###.###.###",
            "#...#...#.#.#...#...#",
            "#.#.#####.#.###.###.#",
            "#.#.#.....#...#.#...#",
            "#.###.#####.#.#.#.#.#",
            "#...........#.#...#.#",
            "#####################",
        ];
        let grid = rows.iter().map(|r| r.bytes().map(|b| (b == b'#') as u8).collect()).collect();
        MazeGame::new(MazeMap {
            level: Level::Forest,
            difficulty: Difficulty::Normal,
            width: 21,
            height: 15,
            start: Point::new(1, 13),
            exit: Point::new(19, 13),
            shortest_path: 54,
            dead_ends: 11,
            junctions: 0,
            grid,
        })
    }

    #[test]
    fn first_bump_plays_second_is_refused() {
        let mut g = doc_game();
        assert_eq!(check(&g, Dir::Down), None, "first bump into a wall is allowed");
        g.walk(Dir::Down);
        let w = check(&g, Dir::Down).unwrap();
        assert_eq!(w.reason, REASON_WALL_HIT);
        assert_eq!(w.choices, vec![Dir::Up, Dir::Right]);
    }

    #[test]
    fn explored_branch_is_refused() {
        let mut g = doc_game();
        for d in [Dir::Up, Dir::Up, Dir::Left, Dir::Right] {
            g.walk(d);
        }
        // At (3,1): left was a dead end already searched.
        let w = check(&g, Dir::Left).unwrap();
        assert_eq!(w.reason, REASON_EXPLORED);
        assert_eq!(w.choices, vec![Dir::Right]);
    }

    #[test]
    fn going_back_while_something_new_is_here_is_refused() {
        let mut g = doc_game();
        g.walk(Dir::Up); // (3,9): up new, down new, left visited
        let w = check(&g, Dir::Left).unwrap();
        assert_eq!(w.reason, REASON_NEW_HERE);
        assert_eq!(w.choices, vec![Dir::Up, Dir::Down]);
        assert_eq!(check(&g, Dir::Up), None);
    }

    #[test]
    fn following_the_hint_back_is_allowed() {
        let mut g = doc_game();
        for d in [Dir::Up, Dir::Up, Dir::Left] {
            g.walk(d);
        }
        // Dead end (1,1): going back right is open (visited) and nothing is new here.
        assert_eq!(check(&g, Dir::Right), None);
    }
}
