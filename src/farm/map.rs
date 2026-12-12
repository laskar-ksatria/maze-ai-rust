//! The fixed 24x15 map (`build_map()` in `farm_env.py`). The model only knows
//! this one map, so it never changes.

use std::collections::VecDeque;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

pub const W: i32 = 24;
pub const H: i32 = 15;
pub const CELLS: usize = (W * H) as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cell {
    pub x: i32,
    pub y: i32,
}

impl Cell {
    pub const fn new(x: i32, y: i32) -> Cell {
        Cell { x, y }
    }

    pub fn step(self, dir: Dir) -> Cell {
        let (dx, dy) = dir.delta();
        Cell::new(self.x + dx, self.y + dy)
    }

    /// Position in row-major arrays; only for cells on the map.
    pub fn index(self) -> usize {
        (self.y * W + self.x) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    /// `DIR_ORDER`: also decides ties between equally good routes.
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

    pub fn parse(s: &str) -> Option<Dir> {
        Dir::ALL.into_iter().find(|d| d.as_str() == s)
    }
}

pub const START: Cell = Cell::new(3, 4);
pub const WELL: Cell = Cell::new(6, 2);
pub const BARN_DOOR: Cell = Cell::new(2, 3);
pub const HOUSE_DOOR: Cell = Cell::new(9, 3);
pub const CHICKEN_TROUGH: Cell = Cell::new(14, 5);
pub const COW_TROUGH: Cell = Cell::new(20, 5);
pub const FISH_POND: Cell = Cell::new(17, 11);

pub const CORN_ROWS: [i32; 2] = [5, 6];
pub const WHEAT_ROWS: [i32; 2] = [8, 9];
pub const BED_COLUMNS: std::ops::RangeInclusive<i32> = 2..=9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tile {
    Grass,
    Path,
    Fence,
    Water,
    Well,
    Barn,
    BarnDoor,
    Trough,
    Soil,
    Tree,
    House,
    HouseDoor,
    Lamp,
    Hay,
    Scarecrow,
}

impl Tile {
    /// The numbers of the "Peta angka" panel in the farm HTML kit. Soil and
    /// troughs get their resting value; crops and hunger come as live state.
    pub fn code(self) -> i32 {
        match self {
            Tile::Grass => 0,
            Tile::Path => 1,
            Tile::Fence => 2,
            Tile::Water => 3,
            Tile::Well => 4,
            Tile::Barn => 5,
            Tile::BarnDoor => 6,
            Tile::Trough => 8,
            Tile::Soil => 10,
            Tile::Tree => 12,
            Tile::House => 13,
            Tile::HouseDoor => 14,
            Tile::Lamp => 15,
            Tile::Hay | Tile::Scarecrow => 16,
        }
    }
}

struct Map {
    tiles: [Tile; CELLS],
    reachable: [bool; CELLS],
}

static MAP: LazyLock<Map> = LazyLock::new(|| {
    let tiles = build_tiles();
    let mut reachable = [false; CELLS];
    for (i, d) in distances(&[START], |c| walkable_tile(tiles[c.index()])).iter().enumerate() {
        reachable[i] = d.is_some();
    }
    Map { tiles, reachable }
});

fn build_tiles() -> [Tile; CELLS] {
    let mut b = [Tile::Grass; CELLS];
    let mut fill = |x0: i32, y0: i32, x1: i32, y1: i32, t: Tile| {
        for y in y0..=y1 {
            for x in x0..=x1 {
                b[Cell::new(x, y).index()] = t;
            }
        }
    };
    let fence = |fill: &mut dyn FnMut(i32, i32, i32, i32, Tile), x0, y0, x1, y1| {
        fill(x0, y0, x1, y0, Tile::Fence);
        fill(x0, y1, x1, y1, Tile::Fence);
        fill(x0, y0, x0, y1, Tile::Fence);
        fill(x1, y0, x1, y1, Tile::Fence);
    };

    fill(1, 4, 22, 4, Tile::Path);
    fill(1, 7, 10, 7, Tile::Path);
    fill(1, 10, 22, 10, Tile::Path);
    fill(1, 4, 1, 10, Tile::Path);
    fill(10, 4, 10, 10, Tile::Path);
    fill(1, 1, 4, 3, Tile::Barn);
    fill(8, 1, 11, 3, Tile::House);
    fence(&mut fill, 12, 5, 16, 9);
    fence(&mut fill, 18, 5, 22, 9);
    fill(12, 11, 22, 13, Tile::Water);

    let mut put = |t: Tile, cells: &[(i32, i32)]| {
        for &(x, y) in cells {
            fill(x, y, x, y, t);
        }
    };
    put(Tile::BarnDoor, &[(BARN_DOOR.x, BARN_DOOR.y)]);
    put(Tile::Well, &[(WELL.x, WELL.y)]);
    put(Tile::HouseDoor, &[(HOUSE_DOOR.x, HOUSE_DOOR.y)]);
    put(Tile::Trough, &[(CHICKEN_TROUGH.x, CHICKEN_TROUGH.y), (COW_TROUGH.x, COW_TROUGH.y)]);
    put(Tile::Lamp, &[(7, 3), (12, 3), (11, 11), (23, 10)]);
    put(Tile::Hay, &[(5, 1), (6, 1)]);
    put(Tile::Scarecrow, &[(0, 6)]);
    put(Tile::Grass, &[(12, 11), (22, 11), (12, 13), (22, 13)]);
    put(
        Tile::Tree,
        &[
            (13, 1),
            (15, 2),
            (17, 1),
            (19, 2),
            (21, 1),
            (23, 2),
            (23, 6),
            (23, 13),
            (0, 12),
            (3, 13),
            (6, 12),
            (9, 13),
            (14, 14),
            (20, 14),
        ],
    );
    for y in CORN_ROWS.into_iter().chain(WHEAT_ROWS) {
        fill(*BED_COLUMNS.start(), y, *BED_COLUMNS.end(), y, Tile::Soil);
    }
    b
}

fn walkable_tile(t: Tile) -> bool {
    matches!(t, Tile::Grass | Tile::Path)
}

/// Breadth-first distance from the nearest of `starts`, over `open` cells.
fn distances(starts: &[Cell], open: impl Fn(Cell) -> bool) -> [Option<u16>; CELLS] {
    let mut dist = [None; CELLS];
    let mut queue = VecDeque::new();
    for &s in starts {
        dist[s.index()] = Some(0);
        queue.push_back(s);
    }
    while let Some(c) = queue.pop_front() {
        let next = dist[c.index()].map(|d: u16| d + 1);
        for n in Dir::ALL.map(|d| c.step(d)) {
            if on_map(n) && dist[n.index()].is_none() && open(n) {
                dist[n.index()] = next;
                queue.push_back(n);
            }
        }
    }
    dist
}

pub fn on_map(c: Cell) -> bool {
    (0..W).contains(&c.x) && (0..H).contains(&c.y)
}

pub fn walkable(c: Cell) -> bool {
    on_map(c) && walkable_tile(MAP.tiles[c.index()])
}

/// Cells the robot can get to from its starting place.
pub fn reachable(c: Cell) -> bool {
    on_map(c) && MAP.reachable[c.index()]
}

/// Walking distance of every cell to the nearest of `goals`.
pub fn distances_to(goals: &[Cell]) -> [Option<u16>; CELLS] {
    distances(goals, walkable)
}

/// Where the robot stands to work on `target`: next to it and reachable.
pub fn goal_cells(target: Cell) -> Vec<Cell> {
    Dir::ALL.into_iter().map(|d| target.step(d)).filter(|c| reachable(*c)).collect()
}

/// `map[y][x]` for the frontend (see `Tile::code`).
pub fn codes() -> Vec<Vec<i32>> {
    MAP.tiles.chunks(W as usize).map(|row| row.iter().map(|t| t.code()).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The drawing in the requirement (5.2).
    const DRAWING: &str = "\
........................
.BBBBhh.HHHH.t...t...t..
.BBBB.W.HHHH...t...t...t
.BDBB..LHPHHL...........
.======================.
.=oooooooo=.##T##.##T##.
s=oooooooo=.#...#.#...#t
.==========.#...#.#...#.
.=oooooooo=.#...#.#...#.
.=oooooooo=.#####.#####.
.======================L
...........L.~~~~~~~~~..
t.....t.....~~~~~~~~~~~.
...t.....t...~~~~~~~~~.t
..............t.....t...";

    #[test]
    fn matches_the_drawing() {
        let rows: Vec<String> = MAP
            .tiles
            .chunks(W as usize)
            .map(|row| {
                row.iter()
                    .map(|t| match t {
                        Tile::Grass => '.',
                        Tile::Path => '=',
                        Tile::Fence => '#',
                        Tile::Water => '~',
                        Tile::Well => 'W',
                        Tile::Barn => 'B',
                        Tile::BarnDoor => 'D',
                        Tile::Trough => 'T',
                        Tile::Soil => 'o',
                        Tile::Tree => 't',
                        Tile::House => 'H',
                        Tile::HouseDoor => 'P',
                        Tile::Lamp => 'L',
                        Tile::Hay => 'h',
                        Tile::Scarecrow => 's',
                    })
                    .collect()
            })
            .collect();
        assert_eq!(rows.join("\n"), DRAWING);
    }

    #[test]
    fn reachable_cells() {
        assert_eq!(MAP.reachable.iter().filter(|r| **r).count(), 191);
        assert_eq!(goal_cells(FISH_POND), vec![Cell::new(17, 10)]);
        assert!(!walkable(Cell::new(-1, 0)) && !walkable(Cell::new(0, H)));
    }
}
