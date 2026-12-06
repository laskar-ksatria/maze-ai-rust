//! `MazeGame`: the gladiator's position, its notebook (`memory`), `walk()` and stats.

use std::collections::HashSet;

use serde::Serialize;

use super::labels::guide;
use super::text;
use super::{Dir, MazeMap, Point};

/// Most cells one move may follow along a corridor.
pub const CORRIDOR_MAX_CELLS: u32 = 40;
/// Animation time of one cell.
pub const MOVE_MS: u64 = 300;
/// Animation time of a bump.
pub const BUMP_MS: u64 = 380;

/// How far one tool call walks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WalkMode {
    /// Follow the corridor to the next junction, dead end or exit (as in training).
    #[default]
    Corridor,
    /// Exactly one cell per call: the model decides every step.
    Cell,
}

impl WalkMode {
    /// Most cells one call may move.
    pub fn max_cells(self) -> u32 {
        match self {
            WalkMode::Corridor => CORRIDOR_MAX_CELLS,
            WalkMode::Cell => 1,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WalkMode::Corridor => "corridor",
            WalkMode::Cell => "cell",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WalkResult {
    Moved,
    Wall,
    Exit,
    Stopped,
}

impl WalkResult {
    pub fn as_str(self) -> &'static str {
        match self {
            WalkResult::Moved => "moved",
            WalkResult::Wall => "wall",
            WalkResult::Exit => "exit",
            WalkResult::Stopped => "stopped",
        }
    }
}

/// What happened cell by cell during one walk, for the live stream.
#[derive(Clone, Debug, PartialEq)]
pub enum Trace {
    /// Stepped on a cell. `revealed` = cells newly known there, `[x, y, value]`.
    Step { pos: Point, t_ms: u64, revealed: Vec<[i32; 3]> },
    /// Walked into a wall; the position did not change.
    Bump { pos: Point, dir: Dir, t_ms: u64 },
}

#[derive(Clone, Debug)]
pub struct WalkOutcome {
    pub result: WalkResult,
    pub message: String,
    /// Cells moved in this walk.
    pub cells: u32,
    pub trace: Vec<Trace>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Stats {
    pub steps: u32,
    pub wall_hits: u32,
    pub mapped_pct: u32,
    pub game_ms: u64,
    pub shortest_path: u32,
}

#[derive(Clone, Debug)]
pub struct MazeGame {
    pub map: MazeMap,
    pub pos: Point,
    /// -1 unknown, 0 path, 1 wall: what the gladiator knows.
    pub memory: Vec<Vec<i8>>,
    visited: Vec<Vec<bool>>,
    /// True once the exit was felt (right next to the gladiator).
    pub exit_known: bool,
    pub steps: u32,
    pub wall_hits: u32,
    pub cells_moved: u32,
    pub done: bool,
    /// Walls already bumped into, as (cell, direction). Used by the guard.
    bumps: HashSet<(Point, Dir)>,
    total_open: u32,
}

impl MazeGame {
    pub fn new(map: MazeMap) -> Self {
        let total_open = map.grid.iter().flatten().filter(|&&v| v == 0).count() as u32;
        let mut game = MazeGame {
            pos: map.start,
            memory: vec![vec![-1; map.width]; map.height],
            visited: vec![vec![false; map.width]; map.height],
            exit_known: false,
            steps: 0,
            wall_hits: 0,
            cells_moved: 0,
            done: false,
            bumps: HashSet::new(),
            total_open,
            map,
        };
        game.sense();
        game
    }

    pub fn mem(&self, p: Point) -> i8 {
        if self.map.in_bounds(p) { self.memory[p.y as usize][p.x as usize] } else { 1 }
    }

    pub fn is_visited(&self, p: Point) -> bool {
        self.map.in_bounds(p) && self.visited[p.y as usize][p.x as usize]
    }

    pub fn has_bumped(&self, pos: Point, dir: Dir) -> bool {
        self.bumps.contains(&(pos, dir))
    }

    /// Stand on the current cell: mark it visited and feel the four cells
    /// around it. Returns the cells that were unknown before, `[x, y, value]`.
    fn sense(&mut self) -> Vec<[i32; 3]> {
        let mut revealed = Vec::new();
        let pos = self.pos;
        let (px, py) = (pos.x as usize, pos.y as usize);
        if self.memory[py][px] == -1 {
            revealed.push([pos.x, pos.y, 0]);
        }
        self.memory[py][px] = 0;
        self.visited[py][px] = true;
        for dir in Dir::ALL {
            let n = pos.step(dir);
            if !self.map.in_bounds(n) {
                continue;
            }
            let v = self.map.grid[n.y as usize][n.x as usize] as i8;
            let cell = &mut self.memory[n.y as usize][n.x as usize];
            if *cell == -1 {
                revealed.push([n.x, n.y, v as i32]);
            }
            *cell = v;
            if n == self.map.exit {
                self.exit_known = true;
            }
        }
        revealed
    }

    pub fn game_ms(&self) -> u64 {
        self.cells_moved as u64 * MOVE_MS + self.wall_hits as u64 * BUMP_MS
    }

    /// Percent of the map's path cells the gladiator knows, rounded half to
    /// even like Python's `round()` (28.5 -> 28).
    pub fn mapped_pct(&self) -> u32 {
        let known = self.memory.iter().flatten().filter(|&&v| v == 0).count() as u64;
        round_half_even(100 * known, self.total_open.max(1) as u64) as u32
    }

    pub fn stats(&self) -> Stats {
        Stats {
            steps: self.steps,
            wall_hits: self.wall_hits,
            mapped_pct: self.mapped_pct(),
            game_ms: self.game_ms(),
            shortest_path: self.map.shortest_path,
        }
    }

    /// One tool call: walk `dir` and follow the corridor until a junction, a
    /// dead end, the exit, or `CORRIDOR_MAX_CELLS`.
    pub fn walk(&mut self, dir: Dir) -> WalkOutcome {
        self.walk_up_to(dir, CORRIDOR_MAX_CELLS)
    }

    /// Like `walk`, but stops after `max_cells` cells (1 = a single step).
    /// The message keeps the training template: `Followed the corridor 1 cell(s) …`.
    pub fn walk_up_to(&mut self, dir: Dir, max_cells: u32) -> WalkOutcome {
        if self.done {
            return WalkOutcome {
                result: WalkResult::Stopped,
                message: text::STOPPED.to_string(),
                cells: 0,
                trace: Vec::new(),
            };
        }

        let mut trace = Vec::new();
        if self.map.is_wall(self.pos.step(dir)) {
            self.steps += 1;
            self.wall_hits += 1;
            self.bumps.insert((self.pos, dir));
            trace.push(Trace::Bump { pos: self.pos, dir, t_ms: self.game_ms() });
            let message = text::with_guide(text::wall_message(self), guide(self));
            return WalkOutcome { result: WalkResult::Wall, message, cells: 0, trace };
        }

        let mut n = 0;
        let mut heading = dir;
        loop {
            let from = self.pos;
            self.pos = from.step(heading);
            n += 1;
            self.steps += 1;
            self.cells_moved += 1;

            if self.pos == self.map.exit {
                self.done = true;
                trace.push(Trace::Step { pos: self.pos, t_ms: self.game_ms(), revealed: Vec::new() });
                return WalkOutcome {
                    result: WalkResult::Exit,
                    message: text::exit_message(self.pos),
                    cells: n,
                    trace,
                };
            }

            let revealed = self.sense();
            trace.push(Trace::Step { pos: self.pos, t_ms: self.game_ms(), revealed });
            if n >= max_cells.max(1) {
                break;
            }

            // Keep going only while exactly one way leads on (not back where we
            // came from), and that way is not the exit.
            let ways: Vec<Dir> = Dir::ALL
                .into_iter()
                .filter(|&d| {
                    let c = self.pos.step(d);
                    c != from && self.map.is_open(c)
                })
                .collect();
            match ways.as_slice() {
                [only] if self.pos.step(*only) != self.map.exit => heading = *only,
                _ => break,
            }
        }

        let message = text::with_guide(text::moved_message(self, n), guide(self));
        WalkOutcome { result: WalkResult::Moved, message, cells: n, trace }
    }
}

/// `round(num / den)` with ties to even, in integers (no float error).
pub fn round_half_even(num: u64, den: u64) -> u64 {
    let (q, r) = (num / den, num % den);
    match (2 * r).cmp(&den) {
        std::cmp::Ordering::Greater => q + 1,
        std::cmp::Ordering::Equal => q + (q % 2),
        std::cmp::Ordering::Less => q,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maze::{Difficulty, Level, MazeMap, Point};

    /// `#.....#`: a straight corridor, start (1,1), exit (5,1).
    fn corridor_game() -> MazeGame {
        let rows = ["#######", "#.....#", "#######"];
        let grid = rows.iter().map(|r| r.bytes().map(|b| (b == b'#') as u8).collect()).collect();
        MazeGame::new(MazeMap {
            level: Level::Forest,
            difficulty: Difficulty::Normal,
            width: 7,
            height: 3,
            start: Point::new(1, 1),
            exit: Point::new(5, 1),
            shortest_path: 4,
            dead_ends: 1,
            junctions: 0,
            grid,
        })
    }

    #[test]
    fn corridor_mode_follows_the_corridor() {
        let mut g = corridor_game();
        let out = g.walk(Dir::Right);
        // Stops next to the exit, so the model gets to call the last move.
        assert_eq!((out.result, out.cells, g.pos), (WalkResult::Moved, 3, Point::new(4, 1)));
    }

    #[test]
    fn cell_mode_takes_one_cell_per_call() {
        let mut g = corridor_game();
        let max = WalkMode::Cell.max_cells();
        for x in 2..=4 {
            let out = g.walk_up_to(Dir::Right, max);
            assert_eq!((out.result, out.cells, g.pos), (WalkResult::Moved, 1, Point::new(x, 1)));
            assert_eq!(out.trace.len(), 1);
            assert!(out.message.starts_with(&format!("Followed the corridor 1 cell(s) to ({x},1). Around you: ")));
        }
        let out = g.walk_up_to(Dir::Right, max);
        assert_eq!((out.result, out.cells), (WalkResult::Exit, 1));
        assert_eq!(g.stats().steps, 4);
    }

    #[test]
    fn rounds_like_python() {
        assert_eq!(round_half_even(285, 10), 28); // 28.5 -> 28
        assert_eq!(round_half_even(295, 10), 30); // 29.5 -> 30
        assert_eq!(round_half_even(2849, 100), 28);
        assert_eq!(round_half_even(2851, 100), 29);
        assert_eq!(round_half_even(0, 7), 0);
    }
}
