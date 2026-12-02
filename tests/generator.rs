//! Map properties over 1000 random maps per level and difficulty (requirement 5.2).

use std::collections::VecDeque;

use pixel_maze_backend::maze::generator::{corners, count_dead_ends, count_junctions, junctions_on_route};
use pixel_maze_backend::maze::{Difficulty, Dir, Level, MazeMap, Point, generate_maze};
use rand::SeedableRng;
use rand::rngs::StdRng;

fn open(m: &MazeMap, p: Point) -> bool {
    m.is_open(p)
}

fn bfs(m: &MazeMap, from: Point) -> Vec<Vec<Option<u32>>> {
    let mut dist = vec![vec![None; m.width]; m.height];
    dist[from.y as usize][from.x as usize] = Some(0);
    let mut q = VecDeque::from([from]);
    while let Some(p) = q.pop_front() {
        let d = dist[p.y as usize][p.x as usize].unwrap();
        for dir in Dir::ALL {
            let n = p.step(dir);
            if open(m, n) && dist[n.y as usize][n.x as usize].is_none() {
                dist[n.y as usize][n.x as usize] = Some(d + 1);
                q.push_back(n);
            }
        }
    }
    dist
}

fn check(m: &MazeMap) {
    let spec = m.level.spec();
    assert_eq!((m.width, m.height), (spec.width, spec.height));
    assert!(m.width % 2 == 1 && m.height % 2 == 1, "odd size");
    assert_eq!(m.grid.len(), m.height);
    assert!(m.grid.iter().all(|r| r.len() == m.width && r.iter().all(|&v| v <= 1)));

    for x in 0..m.width {
        assert_eq!(m.grid[0][x], 1, "top border");
        assert_eq!(m.grid[m.height - 1][x], 1, "bottom border");
    }
    for row in &m.grid {
        assert_eq!(row[0], 1, "left border");
        assert_eq!(row[m.width - 1], 1, "right border");
    }

    // Perfect maze: a tree (open cells - 1 == adjacent open pairs) and connected.
    let mut cells = 0;
    let mut pairs = 0;
    for y in 0..m.height {
        for x in 0..m.width {
            if m.grid[y][x] != 0 {
                continue;
            }
            cells += 1;
            let p = Point::new(x as i32, y as i32);
            pairs += open(m, p.step(Dir::Right)) as usize + open(m, p.step(Dir::Down)) as usize;
        }
    }
    assert_eq!(cells - 1, pairs, "no loops");
    let dist = bfs(m, m.start);
    let reached = dist.iter().flatten().filter(|d| d.is_some()).count();
    assert_eq!(reached, cells, "every path cell is connected");

    assert!(corners(m.width, m.height).contains(&m.start), "start in a corner");
    assert_ne!(m.start, m.exit);
    let exit_ways = Dir::ALL.into_iter().filter(|&d| open(m, m.exit.step(d))).count();
    assert_eq!(exit_ways, 1, "exit is a dead end");

    let route = dist[m.exit.y as usize][m.exit.x as usize].unwrap();
    assert_eq!(route, m.shortest_path);
    let (lo, hi) = m.level.route(m.difficulty);
    assert!(route >= lo && route <= hi, "route {route} out of range");
    assert_eq!(m.dead_ends, count_dead_ends(&m.grid, m.start));
    assert_eq!(m.junctions, count_junctions(&m.grid));

    if m.difficulty == Difficulty::Hard {
        let (min_total, min_on_route) = m.level.hard_min_junctions();
        assert!(m.junctions >= min_total, "{} junctions", m.junctions);
        let on_route = junctions_on_route(&m.grid, &dist, m.exit);
        assert!(on_route >= min_on_route, "{on_route} junctions on the route");
        // The exit is among the farthest dead ends.
        let farthest = (0..m.height)
            .flat_map(|y| (0..m.width).map(move |x| Point::new(x as i32, y as i32)))
            .filter(|&p| {
                p != m.start && m.is_open(p) && Dir::ALL.into_iter().filter(|&d| open(m, p.step(d))).count() == 1
            })
            .filter_map(|p| dist[p.y as usize][p.x as usize])
            .max()
            .unwrap();
        assert!(route as f64 >= farthest as f64 * 0.8, "exit at {route}, farthest dead end {farthest}");
    }
}

/// Checks 1000 maps and returns the average junctions and dead ends.
fn check_many(level: Level, difficulty: Difficulty, seed: u64) -> (f64, f64) {
    let mut rng = StdRng::seed_from_u64(seed);
    let (mut junctions, mut dead_ends) = (0, 0);
    for _ in 0..1000 {
        let m = generate_maze(level, difficulty, &mut rng);
        assert_eq!((m.level, m.difficulty), (level, difficulty));
        check(&m);
        junctions += m.junctions;
        dead_ends += m.dead_ends;
    }
    (junctions as f64 / 1000.0, dead_ends as f64 / 1000.0)
}

#[test]
fn forest_maps_have_all_properties() {
    check_many(Level::Forest, Difficulty::Normal, 1);
}

#[test]
fn cave_maps_have_all_properties() {
    check_many(Level::Cave, Difficulty::Normal, 2);
}

#[test]
fn hard_maps_branch_about_twice_as_much() {
    for (level, seed) in [(Level::Forest, 3), (Level::Cave, 4)] {
        let (nj, nd) = check_many(level, Difficulty::Normal, seed);
        let (hj, hd) = check_many(level, Difficulty::Hard, seed + 10);
        println!("{level:?}: junctions {nj:.1} -> {hj:.1}, dead ends {nd:.1} -> {hd:.1}");
        assert!(hj >= nj * 1.8, "{level:?}: junctions {nj:.1} -> {hj:.1}");
        assert!(hd >= nd * 1.8, "{level:?}: dead ends {nd:.1} -> {hd:.1}");
    }
}
