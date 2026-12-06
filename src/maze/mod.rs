//! Maze rules: a port of `maze_env.py` from the training notebook.
//!
//! When in doubt the Python behaviour is the reference, and `tests/golden.rs`
//! proves it byte for byte against `fixtures/golden/`.

pub mod game;
pub mod generator;
pub mod labels;
pub mod teacher;
pub mod text;

use serde::{Deserialize, Serialize};

pub use game::{MazeGame, Trace, WalkMode, WalkOutcome, WalkResult};
pub use generator::{generate_maze, generate_maze_map};
pub use labels::Label;

/// The four directions, always in this order: it decides the order of the
/// labels and which route BFS picks when two are equally short.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    pub const ALL: [Dir; 4] = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];

    pub fn delta(self) -> (i32, i32) {
        match self {
            Dir::Up => (0, -1),
            Dir::Down => (0, 1),
            Dir::Left => (-1, 0),
            Dir::Right => (1, 0),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Dir::Up => "up",
            Dir::Down => "down",
            Dir::Left => "left",
            Dir::Right => "right",
        }
    }

    /// The tool the model calls for this direction.
    pub fn tool_name(self) -> &'static str {
        match self {
            Dir::Up => "move_up",
            Dir::Down => "move_down",
            Dir::Left => "move_left",
            Dir::Right => "move_right",
        }
    }

    pub fn parse(s: &str) -> Option<Dir> {
        Dir::ALL.into_iter().find(|d| d.as_str() == s)
    }

    pub fn from_tool_name(name: &str) -> Option<Dir> {
        Dir::ALL.into_iter().find(|d| d.tool_name() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Point { x, y }
    }

    pub fn step(self, dir: Dir) -> Point {
        let (dx, dy) = dir.delta();
        Point::new(self.x + dx, self.y + dy)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Forest,
    Cave,
}

/// Size and allowed shortest route start -> exit of a level.
pub struct LevelSpec {
    pub width: usize,
    pub height: usize,
    pub route: (u32, u32),
}

impl Level {
    pub fn spec(self) -> LevelSpec {
        match self {
            Level::Forest => LevelSpec { width: 21, height: 15, route: (45, 90) },
            Level::Cave => LevelSpec { width: 31, height: 21, route: (130, 260) },
        }
    }

    /// Allowed shortest route start -> exit for a difficulty. Hard maps have
    /// more branches, so the tree is shallower and the routes shorter.
    pub fn route(self, difficulty: Difficulty) -> (u32, u32) {
        match (difficulty, self) {
            (Difficulty::Normal, _) => self.spec().route,
            (Difficulty::Hard, Level::Forest) => (36, 90),
            (Difficulty::Hard, Level::Cave) => (60, 260),
        }
    }

    /// Hard maps only: at least this many junctions in the map, and on the
    /// shortest route (each one is a choice the robot can get wrong).
    pub fn hard_min_junctions(self) -> (u32, u32) {
        match self {
            Level::Forest => (12, 6),
            Level::Cave => (26, 10),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Forest => "forest",
            Level::Cave => "cave",
        }
    }

    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "forest" => Some(Level::Forest),
            "cave" => Some(Level::Cave),
            _ => None,
        }
    }
}

/// How the map is carved. The model sees the same kind of prompt either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    /// Recursive backtracker: long corridors, few junctions (the training maps).
    #[default]
    Normal,
    /// Growing tree: about twice the junctions and dead ends, exit among the
    /// farthest dead ends. Routes are shorter (a branchier tree is shallower).
    Hard,
}

impl Difficulty {
    pub fn as_str(self) -> &'static str {
        match self {
            Difficulty::Normal => "normal",
            Difficulty::Hard => "hard",
        }
    }

    pub fn parse(s: &str) -> Option<Difficulty> {
        match s {
            "normal" => Some(Difficulty::Normal),
            "hard" => Some(Difficulty::Hard),
            _ => None,
        }
    }
}

/// The real map. Only the backend holds it; the model never sees it.
/// `grid[y][x]`: 0 path, 1 wall.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MazeMap {
    pub level: Level,
    #[serde(default)]
    pub difficulty: Difficulty,
    pub width: usize,
    pub height: usize,
    pub start: Point,
    pub exit: Point,
    pub shortest_path: u32,
    pub dead_ends: u32,
    /// Cells with 3 or 4 open neighbours.
    #[serde(default)]
    pub junctions: u32,
    pub grid: Vec<Vec<u8>>,
}

impl MazeMap {
    pub fn in_bounds(&self, p: Point) -> bool {
        p.x >= 0 && p.y >= 0 && (p.x as usize) < self.width && (p.y as usize) < self.height
    }

    /// Out of bounds counts as wall.
    pub fn is_wall(&self, p: Point) -> bool {
        !self.in_bounds(p) || self.grid[p.y as usize][p.x as usize] == 1
    }

    pub fn is_open(&self, p: Point) -> bool {
        !self.is_wall(p)
    }
}
