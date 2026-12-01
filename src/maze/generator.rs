//! `generate_maze_map`: a random perfect maze (recursive backtracker).
//!
//! The map does not have to match Python for the same seed; everything that
//! happens after the map exists does.

use std::collections::VecDeque;

use rand::Rng;
use rand::seq::SliceRandom;

use super::{Dir, Level, MazeMap, Point};

/// The four corner cells inside the border: top-left, top-right, bottom-left, bottom-right.
pub fn corners(width: usize, height: usize) -> [Point; 4] {
    let (w, h) = (width as i32, height as i32);
    [Point::new(1, 1), Point::new(w - 2, 1), Point::new(1, h - 2), Point::new(w - 2, h - 2)]
}

/// A fresh random map for the level. Retries until a dead end lies within the
/// level's shortest-route range.
pub fn generate_maze_map<R: Rng + ?Sized>(level: Level, rng: &mut R) -> MazeMap {
    let spec = level.spec();
    let (width, height) = (spec.width, spec.height);
    loop {
        let start = corners(width, height)[rng.gen_range(0..4)];
        let grid = carve(width, height, start, rng);
        let dist = distances(&grid, start);

        let mut candidates = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let p = Point::new(x as i32, y as i32);
                if grid[y][x] != 0 || p == start {
                    continue;
                }
                let Some(d) = dist[y][x] else { continue };
                if d >= spec.route.0 && d <= spec.route.1 && open_neighbours(&grid, p) == 1 {
                    candidates.push((p, d));
                }
            }
        }
        let Some(&(exit, shortest_path)) = candidates.choose(rng) else { continue };
        let dead_ends = count_dead_ends(&grid, start);
        return MazeMap { level, width, height, start, exit, shortest_path, dead_ends, grid };
    }
}

/// Recursive backtracker with an explicit stack. 0 path, 1 wall.
fn carve<R: Rng + ?Sized>(width: usize, height: usize, start: Point, rng: &mut R) -> Vec<Vec<u8>> {
    let mut grid = vec![vec![1u8; width]; height];
    grid[start.y as usize][start.x as usize] = 0;
    let mut stack = vec![start];
    while let Some(&cur) = stack.last() {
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
            stack.pop();
            continue;
        }
        options.shuffle(rng);
        let (dx, dy) = options[0].delta();
        let mid = Point::new(cur.x + dx, cur.y + dy);
        let next = Point::new(cur.x + dx * 2, cur.y + dy * 2);
        grid[mid.y as usize][mid.x as usize] = 0;
        grid[next.y as usize][next.x as usize] = 0;
        stack.push(next);
    }
    grid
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
