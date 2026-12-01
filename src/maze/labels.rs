//! The four "Around you" labels and the `guide` hint, all computed from the
//! gladiator's own memory (never from the real map).

use std::collections::VecDeque;

use super::{Dir, MazeGame, Point};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    Exit,
    Wall,
    OpenNew,
    OpenVisited,
    Explored,
}

impl Label {
    pub fn as_str(self) -> &'static str {
        match self {
            Label::Exit => "EXIT",
            Label::Wall => "wall",
            Label::OpenNew => "open (new)",
            Label::OpenVisited => "open (visited)",
            Label::Explored => "explored (nothing left)",
        }
    }
}

/// Label of the neighbour of the gladiator in `dir`.
pub fn label(game: &MazeGame, dir: Dir) -> Label {
    let p = game.pos;
    let n = p.step(dir);
    if n == game.map.exit && game.exit_known {
        Label::Exit
    } else if game.mem(n) == 1 {
        Label::Wall
    } else if !game.is_visited(n) {
        Label::OpenNew
    } else if branch_has_news(game, p, n) {
        Label::OpenVisited
    } else {
        Label::Explored
    }
}

/// Labels in the fixed order up, down, left, right.
pub fn labels(game: &MazeGame) -> [(Dir, Label); 4] {
    Dir::ALL.map(|d| (d, label(game, d)))
}

/// True when, starting at `from` over known path cells and never entering
/// `cut`, an unvisited cell or the exit can be reached.
fn branch_has_news(game: &MazeGame, cut: Point, from: Point) -> bool {
    let (w, h) = (game.map.width, game.map.height);
    let mut seen = vec![vec![false; w]; h];
    seen[cut.y as usize][cut.x as usize] = true;
    seen[from.y as usize][from.x as usize] = true;
    let mut queue = VecDeque::from([from]);
    while let Some(cur) = queue.pop_front() {
        if !game.is_visited(cur) || (game.exit_known && cur == game.map.exit) {
            return true;
        }
        for d in Dir::ALL {
            let n = cur.step(d);
            if game.mem(n) != 0 || seen[n.y as usize][n.x as usize] {
                continue;
            }
            seen[n.y as usize][n.x as usize] = true;
            queue.push_back(n);
        }
    }
    false
}

/// First direction of the shortest route from the gladiator, over known path
/// cells, to the nearest cell matching `goal` (the start cell never counts).
fn first_step(game: &MazeGame, goal: impl Fn(Point) -> bool) -> Option<Dir> {
    let start = game.pos;
    let (w, h) = (game.map.width, game.map.height);
    let mut first: Vec<Vec<Option<Dir>>> = vec![vec![None; w]; h];
    let mut seen = vec![vec![false; w]; h];
    seen[start.y as usize][start.x as usize] = true;
    let mut queue = VecDeque::new();
    for d in Dir::ALL {
        let n = start.step(d);
        if game.mem(n) == 0 && !seen[n.y as usize][n.x as usize] {
            seen[n.y as usize][n.x as usize] = true;
            first[n.y as usize][n.x as usize] = Some(d);
            queue.push_back(n);
        }
    }
    while let Some(cur) = queue.pop_front() {
        let via = first[cur.y as usize][cur.x as usize];
        if goal(cur) {
            return via;
        }
        for d in Dir::ALL {
            let n = cur.step(d);
            if game.mem(n) != 0 || seen[n.y as usize][n.x as usize] {
                continue;
            }
            seen[n.y as usize][n.x as usize] = true;
            first[n.y as usize][n.x as usize] = via;
            queue.push_back(n);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuideKind {
    /// The exit is known and reachable through known cells.
    ToExit,
    /// Nothing new around: toward the nearest unexplored cell.
    ToUnexplored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guide {
    pub kind: GuideKind,
    pub dir: Dir,
    pub text: String,
}

/// The hint added after a move and to every new round's prompt, if any.
pub fn guide(game: &MazeGame) -> Option<Guide> {
    if game.exit_known {
        let exit = game.map.exit;
        if let Some(dir) = first_step(game, |c| c == exit) {
            return Some(Guide {
                kind: GuideKind::ToExit,
                dir,
                text: format!("The exit is at ({},{}). Next: call {}.", exit.x, exit.y, dir.tool_name()),
            });
        }
    }
    let nothing_new = !labels(game).iter().any(|&(_, l)| l == Label::OpenNew);
    if nothing_new && let Some(dir) = first_step(game, |c| !game.is_visited(c)) {
        return Some(Guide {
            kind: GuideKind::ToUnexplored,
            dir,
            text: format!("Nothing new here. Next: call {} (toward the nearest unexplored way).", dir.tool_name()),
        });
    }
    None
}
