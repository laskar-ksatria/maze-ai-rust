//! `generate_maze`: a random perfect maze. Normal maps use the recursive
//! backtracker (requirement 5.2); hard maps a growing tree with more junctions.
//!
//! The map does not have to match Python for the same seed; everything that
//! happens after the map exists does.

use std::collections::VecDeque;

use rand::Rng;
use rand::seq::SliceRandom;

use super::{Difficulty, Dir, Level, MazeMap, Point};

/// The four corner cells inside the border: top-left, top-right, bottom-left, bottom-right.
pub fn corners(width: usize, height: usize) -> [Point; 4] {
    let (w, h) = (width as i32, height as i32);
    [Point::new(1, 1), Point::new(w - 2, 1), Point::new(1, h - 2), Point::new(w - 2, h - 2)]
}

/// Hard maps: chance to grow from the newest cell, else from a random one
/// (1.0 would be the recursive backtracker).
const HARD_GROW_NEWEST: f64 = 0.5;
/// Hard maps: the exit is a dead end at least this share as far as the
/// farthest dead end.
const HARD_EXIT_SHARE: f64 = 0.8;

/// A normal map for the level (requirement 5.2).
pub fn generate_maze_map<R: Rng + ?Sized>(level: Level, rng: &mut R) -> MazeMap {
    generate_maze(level, Difficulty::Normal, rng)
}

/// A fresh random perfect maze. Retries until a dead end lies within the
/// route range (and, for hard maps, the junction minimums hold).
pub fn generate_maze<R: Rng + ?Sized>(level: Level, difficulty: Difficulty, rng: &mut R) -> MazeMap {
    let spec = level.spec();
    let (width, height) = (spec.width, spec.height);
    let route = level.route(difficulty);
    let grow_newest = match difficulty {
        Difficulty::Normal => 1.0,
        Difficulty::Hard => HARD_GROW_NEWEST,
    };
    loop {
        let start = corners(width, height)[rng.gen_range(0..4)];
        let grid = carve(width, height, start, grow_newest, rng);
        let junctions = count_junctions(&grid);
        let (min_junctions, min_route_junctions) = level.hard_min_junctions();
        if difficulty == Difficulty::Hard && junctions < min_junctions {
            continue;
        }
        let dist = distances(&grid, start);

        let mut dead_ends = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let p = Point::new(x as i32, y as i32);
                if grid[y][x] == 0 && p != start && open_neighbours(&grid, p) == 1 {
                    dead_ends.push((p, dist[y][x].unwrap_or(0)));
                }
            }
        }
        let min_route = match difficulty {
            Difficulty::Normal => route.0,
            Difficulty::Hard => {
                let farthest = dead_ends.iter().map(|&(_, d)| d).max().unwrap_or(0);
                route.0.max((farthest as f64 * HARD_EXIT_SHARE).ceil() as u32)
            }
        };
        let candidates: Vec<(Point, u32)> =
            dead_ends.into_iter().filter(|&(_, d)| d >= min_route && d <= route.1).collect();
        let Some(&(exit, shortest_path)) = candidates.choose(rng) else { continue };
        if difficulty == Difficulty::Hard && junctions_on_route(&grid, &dist, exit) < min_route_junctions {
            continue;
        }
        let dead_ends = count_dead_ends(&grid, start);
        return MazeMap { level, difficulty, width, height, start, exit, shortest_path, dead_ends, junctions, grid };
    }
}

/// Growing tree with an explicit list of active cells. `grow_newest` = 1.0
/// always grows from the newest cell: the recursive backtracker. Lower values
/// grow more often from older cells, which branches more. 0 path, 1 wall.
fn carve<R: Rng + ?Sized>(width: usize, height: usize, start: Point, grow_newest: f64, rng: &mut R) -> Vec<Vec<u8>> {
    let mut grid = vec![vec![1u8; width]; height];
    grid[start.y as usize][start.x as usize] = 0;
    let mut active = vec![start];
    while !active.is_empty() {
        let i = if grow_newest >= 1.0 || rng.gen_bool(grow_newest) {
            active.len() - 1
        } else {
            rng.gen_range(0..active.len())
        };
        let cur = active[i];
        let mut options: Vec<Dir> = Dir::ALL
            .into_iter()
            .filter(|&d| {
                let (dx, dy) = d.delta();
                let n = Point::new(cur.x + dx * 2, cur.y + dy * 2);
                n.x > 0
                    && n.y > 0
                    && (n.x as usize) < width - 1
                    && (n.y as usize) < height - 1
                    && grid[n.y as usize][n.x as usize] == 1
            })
            .collect();
        if options.is_empty() {
            active.remove(i);
            continue;
        }
        options.shuffle(rng);
        let (dx, dy) = options[0].delta();
        let mid = Point::new(cur.x + dx, cur.y + dy);
        let next = Point::new(cur.x + dx * 2, cur.y + dy * 2);
        grid[mid.y as usize][mid.x as usize] = 0;
        grid[next.y as usize][next.x as usize] = 0;
        active.push(next);
    }
    grid
}

/// Cells with 3 or 4 open neighbours.
pub fn count_junctions(grid: &[Vec<u8>]) -> u32 {
    let mut count = 0;
    for (y, row) in grid.iter().enumerate() {
        for (x, &v) in row.iter().enumerate() {
            if v == 0 && open_neighbours(grid, Point::new(x as i32, y as i32)) >= 3 {
                count += 1;
            }
        }
    }
    count
}

/// Junctions on the shortest route to `to` (walked back along `dist`).
pub fn junctions_on_route(grid: &[Vec<u8>], dist: &[Vec<Option<u32>>], to: Point) -> u32 {
    let at = |p: Point| dist[p.y as usize][p.x as usize];
    let mut count = 0;
    let mut cur = to;
    while let Some(d) = at(cur).filter(|&d| d > 0) {
        let Some(prev) =
            Dir::ALL.into_iter().map(|dir| cur.step(dir)).find(|&n| is_open(grid, n) && at(n) == Some(d - 1))
        else {
            break;
        };
        cur = prev;
        if at(cur) != Some(0) && open_neighbours(grid, cur) >= 3 {
            count += 1;
        }
    }
    count
}

fn is_open(grid: &[Vec<u8>], p: Point) -> bool {
    p.x >= 0
        && p.y >= 0
        && (p.y as usize) < grid.len()
        && (p.x as usize) < grid[0].len()
        && grid[p.y as usize][p.x as usize] == 0
}

pub fn open_neighbours(grid: &[Vec<u8>], p: Point) -> usize {
    Dir::ALL.into_iter().filter(|&d| is_open(grid, p.step(d))).count()
}

/// BFS steps from `from` to every open cell (`None` = unreachable).
pub fn distances(grid: &[Vec<u8>], from: Point) -> Vec<Vec<Option<u32>>> {
    let mut dist = vec![vec![None; grid[0].len()]; grid.len()];
    dist[from.y as usize][from.x as usize] = Some(0);
    let mut queue = VecDeque::from([from]);
    while let Some(p) = queue.pop_front() {
        let d = dist[p.y as usize][p.x as usize].unwrap_or(0);
        for dir in Dir::ALL {
            let n = p.step(dir);
            if is_open(grid, n) && dist[n.y as usize][n.x as usize].is_none() {
                dist[n.y as usize][n.x as usize] = Some(d + 1);
                queue.push_back(n);
            }
        }
    }
    dist
}

/// Dead ends (exactly one open neighbour) other than the start. The exit is
/// counted, as in Python.
pub fn count_dead_ends(grid: &[Vec<u8>], start: Point) -> u32 {
    let mut count = 0;
    for (y, row) in grid.iter().enumerate() {
        for (x, &v) in row.iter().enumerate() {
            let p = Point::new(x as i32, y as i32);
            if v == 0 && p != start && open_neighbours(grid, p) == 1 {
                count += 1;
            }
        }
    }
    count
}
