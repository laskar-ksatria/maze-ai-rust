//! Map properties over 1000 random maps per level (requirement 5.2).

use std::collections::VecDeque;

use pixel_maze_backend::maze::generator::{corners, count_dead_ends};
use pixel_maze_backend::maze::{Dir, Level, MazeMap, Point, generate_maze_map};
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
    assert!(route >= spec.route.0 && route <= spec.route.1, "route {route} out of range");
    assert_eq!(m.dead_ends, count_dead_ends(&m.grid, m.start));
}

#[test]
fn forest_maps_have_all_properties() {
    let mut rng = StdRng::seed_from_u64(1);
    for _ in 0..1000 {
        check(&generate_maze_map(Level::Forest, &mut rng));
    }
}

#[test]
fn cave_maps_have_all_properties() {
    let mut rng = StdRng::seed_from_u64(2);
    for _ in 0..1000 {
        check(&generate_maze_map(Level::Cave, &mut rng));
    }
}
