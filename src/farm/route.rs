//! Routes as the model writes them (`"right 14, down 6"`): the teacher's
//! route, reading, and checking.

use super::map::{CELLS, Cell, Dir, distances_to, goal_cells, walkable};

/// One straight part of a route.
pub type Leg = (Dir, u32);

/// Shortest route from `start` to a cell next to `target`, with the fewest
/// turns; ties go to up, down, left, right. Empty when already there, `None`
/// when out of reach.
pub fn route(start: Cell, target: Cell) -> Option<Vec<Leg>> {
    let goals = goal_cells(target);
    if goals.contains(&start) {
        return Some(Vec::new());
    }
    let dist = distances_to(&goals);
    dist[start.index()]?;

    let mut search = Search { dist: &dist, memo: vec![None; CELLS * 5] };
    let mut legs: Vec<Leg> = Vec::new();
    let mut cell = start;
    let mut last = None;
    while let Some((_, dir)) = search.best(cell, last) {
        cell = cell.step(dir);
        match legs.last_mut() {
            Some((d, n)) if *d == dir => *n += 1,
            _ => legs.push((dir, 1)),
        }
        last = Some(dir);
    }
    Some(legs)
}

struct Search<'a> {
    dist: &'a [Option<u16>; CELLS],
    /// Per cell and last direction (4 + none).
    memo: Vec<Option<(u32, Dir)>>,
}

impl Search<'_> {
    /// Turns still needed from `cell` and the first step; `None` at the goal.
    fn best(&mut self, cell: Cell, last: Option<Dir>) -> Option<(u32, Dir)> {
        let d = self.dist[cell.index()].expect("the search stays on reachable cells");
        if d == 0 {
            return None;
        }
        let key = cell.index() * 5 + last.map_or(4, |l| l as usize);
        if self.memo[key].is_some() {
            return self.memo[key];
        }
        let mut out: Option<(u32, Dir)> = None;
        for dir in Dir::ALL {
            let n = cell.step(dir);
            if !walkable(n) || self.dist[n.index()] != Some(d - 1) {
                continue;
            }
            let after = self.best(n, Some(dir)).map_or(0, |(turns, _)| turns);
            let turns = after + u32::from(last.is_some_and(|l| l != dir));
            if out.is_none_or(|(t, _)| turns < t) {
                out = Some((turns, dir));
            }
        }
        self.memo[key] = out;
        out
    }
}

pub fn route_text(legs: &[Leg]) -> String {
    legs.iter().map(|(d, n)| format!("{} {n}", d.as_str())).collect::<Vec<_>>().join(", ")
}

/// `"right 14, down 6"` to legs; empty text is an empty route. `None` when it
/// is not written that way.
pub fn parse_route(text: &str) -> Option<Vec<Leg>> {
    let text = text.trim();
    if text.is_empty() {
        return Some(Vec::new());
    }
    text.split(',')
        .map(|part| {
            let mut words = part.split_whitespace();
            let (dir, count) = (Dir::parse(words.next()?)?, words.next()?);
            if words.next().is_some() || !count.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            // A count too big for u32 leaves the map either way.
            let n = count.parse().unwrap_or(u32::MAX);
            (n >= 1).then_some((dir, n))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteCheck {
    Ok,
    BadFormat,
    Blocked,
    NotAdjacent,
}

impl RouteCheck {
    pub fn as_str(self) -> &'static str {
        match self {
            RouteCheck::Ok => "ok",
            RouteCheck::BadFormat => "bad_format",
            RouteCheck::Blocked => "blocked",
            RouteCheck::NotAdjacent => "not_adjacent",
        }
    }
}

/// Walks the route cell by cell. Returns the verdict and the steps taken
/// (a blocked step counts).
pub fn check_route(start: Cell, target: Cell, text: &str) -> (RouteCheck, u32) {
    let Some(legs) = parse_route(text) else { return (RouteCheck::BadFormat, 0) };
    let mut cell = start;
    let mut steps = 0;
    for (dir, n) in legs {
        for _ in 0..n {
            cell = cell.step(dir);
            steps += 1;
            if !walkable(cell) {
                return (RouteCheck::Blocked, steps);
            }
        }
    }
    let verdict = if goal_cells(target).contains(&cell) { RouteCheck::Ok } else { RouteCheck::NotAdjacent };
    (verdict, steps)
}

/// Every cell a route passes, without the starting one.
pub fn cells_of(start: Cell, legs: &[Leg]) -> Vec<Cell> {
    let mut cell = start;
    let mut out = Vec::new();
    for &(dir, n) in legs {
        for _ in 0..n {
            cell = cell.step(dir);
            out.push(cell);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::farm::map::{FISH_POND, START};

    #[test]
    fn python_example() {
        let legs = route(START, FISH_POND).unwrap();
        assert_eq!(route_text(&legs), "right 14, down 6");
        assert_eq!(cells_of(START, &legs).last(), Some(&Cell::new(17, 10)));
        assert_eq!(route(Cell::new(17, 10), FISH_POND), Some(Vec::new()));
        assert_eq!(route(Cell::new(13, 6), FISH_POND), None, "inside the fence");
    }

    #[test]
    fn reading_routes() {
        assert_eq!(parse_route("  right 3 ,down  1 "), Some(vec![(Dir::Right, 3), (Dir::Down, 1)]));
        assert_eq!(parse_route(""), Some(vec![]));
        for bad in ["kanan 3", "right", "right 0", "right -1", "right 3 4", "right 3,", "right x", "3 right"] {
            assert_eq!(parse_route(bad), None, "{bad:?}");
        }
        assert_eq!(check_route(START, FISH_POND, "right 99999999999999").0, RouteCheck::Blocked);
    }
}
