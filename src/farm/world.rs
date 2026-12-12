//! The living farm: crops, troughs, the robot and time. Port of `class Farm`
//! in `farm_env.py`. All times are farm milliseconds, kept as `f64`.

use std::collections::VecDeque;

use rand::Rng;
use rand::rngs::StdRng;
use serde::{Deserialize, Serialize};

use super::map::{
    BARN_DOOR, BED_COLUMNS, CHICKEN_TROUGH, CORN_ROWS, COW_TROUGH, Cell, FISH_POND, HOUSE_DOOR, START, WELL,
    WHEAT_ROWS, reachable,
};
use super::prompt::need_label;
use super::route::{Leg, cells_of};

pub const TANK: i32 = 6;
pub const FEED: i32 = 3;
pub const BAG: i32 = 6;
/// One farm day: 4 minutes.
pub const DAY_MS: f64 = 240_000.0;
/// A new farm starts this far into its first day.
const DAY_OFFSET_MS: f64 = 40_000.0;
pub const STEP_MS: f64 = 170.0;
pub const THINK_MS: f64 = 200.0;
pub const WAIT_MS: f64 = 500.0;
pub const TICK_MS: f64 = 40.0;
const NIGHT: f64 = 210_000.0;
const BEDTIME: f64 = 198_000.0;
const WAKE_BEFORE: f64 = 100_000.0;
pub const RIPE: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Water,
    Sow,
    Harvest,
    Feed,
    RefillWater,
    Deposit,
    Sleep,
    Wait,
}

impl Tool {
    /// Same order as `TOOL_NAMES` and the tools in `spec.json`.
    pub const ALL: [Tool; 8] =
        [Tool::Water, Tool::Sow, Tool::Harvest, Tool::Feed, Tool::RefillWater, Tool::Deposit, Tool::Sleep, Tool::Wait];

    pub fn as_str(self) -> &'static str {
        match self {
            Tool::Water => "water",
            Tool::Sow => "sow",
            Tool::Harvest => "harvest",
            Tool::Feed => "feed",
            Tool::RefillWater => "refill_water",
            Tool::Deposit => "deposit",
            Tool::Sleep => "sleep",
            Tool::Wait => "wait",
        }
    }

    pub fn parse(s: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.as_str() == s)
    }

    /// The target of tools that always go to the same place.
    pub fn fixed_target(self) -> Option<Cell> {
        match self {
            Tool::RefillWater => Some(WELL),
            Tool::Deposit => Some(BARN_DOOR),
            Tool::Sleep => Some(HOUSE_DOOR),
            _ => None,
        }
    }

    /// Tools the model calls with `x` and `y`.
    pub fn needs_xy(self) -> bool {
        matches!(self, Tool::Water | Tool::Sow | Tool::Harvest | Tool::Feed)
    }

    pub fn duration_ms(self) -> f64 {
        match self {
            Tool::Water | Tool::Sow | Tool::Harvest => 500.0,
            Tool::Sleep => 600.0,
            Tool::Feed => 700.0,
            Tool::RefillWater | Tool::Deposit => 800.0,
            Tool::Wait => WAIT_MS,
        }
    }
}

/// What the robot is going to do. Only `wait` has no target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub tool: Tool,
    pub target: Option<Cell>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CropKind {
    Corn,
    Wheat,
}

impl CropKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CropKind::Corn => "corn",
            CropKind::Wheat => "wheat",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    pub x: i32,
    pub y: i32,
    /// What grows in this bed.
    pub bed: CropKind,
    /// `None` = empty soil.
    #[serde(rename = "type")]
    pub kind: Option<CropKind>,
    pub stage: i32,
    pub wet: bool,
    pub since: f64,
    pub grow_at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeederKind {
    Feed,
    Fish,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Feeder {
    pub name: String,
    pub k: FeederKind,
    pub x: i32,
    pub y: i32,
    pub full: bool,
    pub empty_at: f64,
    pub since: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Think,
    Walk,
    Act,
    Sleep,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Robot {
    pub x: i32,
    pub y: i32,
    pub tank: i32,
    pub feed: i32,
    pub bag: i32,
    #[serde(default)]
    pub mode: Mode,
    /// When the current pause, step or action is over.
    #[serde(default)]
    pub until: f64,
    #[serde(default)]
    pub path: VecDeque<Cell>,
    #[serde(default)]
    pub goal: Option<Task>,
    #[serde(default)]
    pub inside: bool,
}

impl Robot {
    pub fn cell(&self) -> Cell {
        Cell::new(self.x, self.y)
    }

    /// The part the frontend shows next to the robot.
    pub fn info(&self) -> RobotInfo {
        RobotInfo { tank: self.tank, feed: self.feed, bag: self.bag, mode: self.mode, inside: self.inside }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RobotInfo {
    pub tank: i32,
    pub feed: i32,
    pub bag: i32,
    pub mode: Mode,
    pub inside: bool,
}

/// Finished work, per tool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tasks {
    pub water: i64,
    pub sow: i64,
    pub harvest: i64,
    pub feed: i64,
    pub refill_water: i64,
    pub deposit: i64,
    pub sleep: i64,
    pub wait: i64,
}

impl Tasks {
    fn add(&mut self, tool: Tool) {
        *match tool {
            Tool::Water => &mut self.water,
            Tool::Sow => &mut self.sow,
            Tool::Harvest => &mut self.harvest,
            Tool::Feed => &mut self.feed,
            Tool::RefillWater => &mut self.refill_water,
            Tool::Deposit => &mut self.deposit,
            Tool::Sleep => &mut self.sleep,
            Tool::Wait => &mut self.wait,
        } += 1;
    }

    /// `total_tasks()` in Python: the work that counts.
    pub fn work(&self) -> i64 {
        self.water + self.sow + self.harvest + self.feed
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub total: Tasks,
    pub today: Tasks,
}

/// Everything that is saved and restored. Field names match the golden states.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FarmState {
    #[serde(rename = "T")]
    pub t: f64,
    pub crops: Vec<Crop>,
    pub feeders: Vec<Feeder>,
    pub robot: Robot,
    #[serde(default)]
    pub stats: Stats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedKind {
    Water,
    Sow,
    Harvest,
    Feed,
    Fish,
}

impl NeedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NeedKind::Water => "water",
            NeedKind::Sow => "sow",
            NeedKind::Harvest => "harvest",
            NeedKind::Feed => "feed",
            NeedKind::Fish => "fish",
        }
    }

    fn weight(self) -> f64 {
        match self {
            NeedKind::Feed => 1.5,
            NeedKind::Fish => 1.3,
            NeedKind::Water => 1.2,
            NeedKind::Harvest => 1.0,
            NeedKind::Sow => 0.6,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Need {
    pub kind: NeedKind,
    pub x: i32,
    pub y: i32,
    /// Urgency: seconds waiting x weight.
    pub score: f64,
    pub distance: i32,
    pub label: String,
}

impl FarmState {
    /// Whether a saved state belongs to this map (32 beds, 3 troughs, a robot
    /// that stands where it can walk).
    pub fn is_valid(&self) -> bool {
        let beds = CORN_ROWS.into_iter().chain(WHEAT_ROWS).flat_map(|y| BED_COLUMNS.map(move |x| (x, y)));
        self.t.is_finite()
            && self.t >= 0.0
            && self.crops.iter().map(|c| (c.x, c.y)).eq(beds)
            && self.feeders.iter().map(|f| Cell::new(f.x, f.y)).eq([CHICKEN_TROUGH, COW_TROUGH, FISH_POND])
            && reachable(self.robot.cell())
    }

    // ----- time -----

    /// Time of day, 0..240,000.
    pub fn tod(&self) -> f64 {
        (self.t + DAY_OFFSET_MS) % DAY_MS
    }

    pub fn day(&self) -> i64 {
        ((self.t + DAY_OFFSET_MS) / DAY_MS).floor() as i64 + 1
    }

    pub fn phase(&self) -> &'static str {
        match self.tod() {
            t if t >= NIGHT => "night",
            t if t >= 150_000.0 => "afternoon",
            t if t >= 45_000.0 => "day",
            _ => "morning",
        }
    }

    pub fn bedtime(&self) -> bool {
        self.tod() >= BEDTIME
    }

    pub fn clock(&self) -> String {
        let t = self.tod();
        let hh = if t < NIGHT { 5.0 + 14.0 * t / NIGHT } else { 19.0 + 10.0 * (t - NIGHT) / 30_000.0 };
        format!("{:02}:{:02}", hh as i64 % 24, ((hh % 1.0) * 6.0) as i64 * 10)
    }

    // ----- needs -----

    /// Everything that wants attention, most urgent first.
    pub fn needs(&self) -> Vec<Need> {
        let mut out = Vec::new();
        let mut add = |kind: NeedKind, x: i32, y: i32, since: f64, name: &str| {
            out.push(Need {
                kind,
                x,
                y,
                score: ((self.t - since) / 1000.0).max(0.0) * kind.weight(),
                distance: (x - self.robot.x).abs() + (y - self.robot.y).abs(),
                label: need_label(kind, name, x, y),
            });
        };
        for c in &self.crops {
            match c.kind {
                None => add(NeedKind::Sow, c.x, c.y, c.since, c.bed.as_str()),
                Some(k) if c.stage == RIPE => add(NeedKind::Harvest, c.x, c.y, c.since, k.as_str()),
                Some(k) if !c.wet => add(NeedKind::Water, c.x, c.y, c.since, k.as_str()),
                Some(_) => {}
            }
        }
        for f in self.feeders.iter().filter(|f| !f.full) {
            let kind = match f.k {
                FeederKind::Feed => NeedKind::Feed,
                FeederKind::Fish => NeedKind::Fish,
            };
            add(kind, f.x, f.y, f.since, &f.name);
        }
        // Stable on purpose: equal needs keep their order, as in Python.
        out.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.distance.cmp(&b.distance)));
        out
    }

    fn crop_index(&self, at: Cell) -> Option<usize> {
        self.crops.iter().position(|c| (c.x, c.y) == (at.x, at.y))
    }

    fn feeder_index(&self, at: Cell) -> Option<usize> {
        self.feeders.iter().position(|f| (f.x, f.y) == (at.x, at.y))
    }

    pub fn crop_at(&self, at: Cell) -> Option<&Crop> {
        self.crop_index(at).map(|i| &self.crops[i])
    }

    /// Whether the task makes sense right now; the error is the reason.
    pub fn action_ok(&self, task: Task) -> Result<(), &'static str> {
        let check = |ok: bool, reason: &'static str| if ok { Ok(()) } else { Err(reason) };
        match task.tool {
            Tool::Wait | Tool::RefillWater | Tool::Deposit => return Ok(()),
            Tool::Sleep => return check(self.bedtime(), "not_bedtime"),
            _ => {}
        }
        let at = task.target.ok_or("no_target")?;
        let crop = self.crop_at(at);
        match task.tool {
            Tool::Water => {
                let dry = crop.is_some_and(|c| c.kind.is_some() && !c.wet && c.stage < RIPE);
                check(dry, "target_not_dry_crop")?;
                check(self.robot.tank > 0, "no_water")
            }
            Tool::Sow => check(crop.is_some_and(|c| c.kind.is_none()), "target_not_empty_soil"),
            Tool::Harvest => {
                check(crop.is_some_and(|c| c.kind.is_some() && c.stage == RIPE), "target_not_ripe")?;
                check(self.robot.bag < BAG, "basket_full")
            }
            _ => {
                check(self.feeder_index(at).is_some_and(|i| !self.feeders[i].full), "target_not_hungry")?;
                check(self.robot.feed > 0, "no_feed")
            }
        }
    }
}

/// What a tick changed, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum WorldEvent {
    /// The day number went up; the tasks of the day that ended.
    DayEnd {
        day: i64,
        tasks: Tasks,
    },
    Crop(usize),
    Feeder(usize),
    Step(Cell),
    Act(Task),
    /// Tank, feed, basket, mode or `inside` changed.
    Robot,
    /// The robot wants a decision.
    Decide,
}

pub struct Farm {
    pub state: FarmState,
    rng: StdRng,
}

impl Farm {
    pub fn new(mut rng: StdRng) -> Farm {
        let mut crops = Vec::with_capacity(32);
        for (rows, bed) in [(CORN_ROWS, CropKind::Corn), (WHEAT_ROWS, CropKind::Wheat)] {
            for y in rows {
                for x in BED_COLUMNS {
                    let empty = rng.r#gen::<f64>() < 0.08;
                    let stage = rng.gen_range(0..=RIPE);
                    let wet = !empty && stage < RIPE && rng.r#gen::<f64>() < 0.55;
                    crops.push(Crop {
                        x,
                        y,
                        bed,
                        kind: (!empty).then_some(bed),
                        stage: if empty { 0 } else { stage },
                        wet,
                        since: -rng.r#gen::<f64>() * 8_000.0,
                        grow_at: if wet { rng.gen_range(1_500.0..9_000.0) } else { 0.0 },
                    });
                }
            }
        }
        let feeder = |name: &str, k, at: Cell, full, empty_at, since| Feeder {
            name: name.into(),
            k,
            x: at.x,
            y: at.y,
            full,
            empty_at,
            since,
        };
        let state = FarmState {
            t: 0.0,
            crops,
            feeders: vec![
                feeder("chickens", FeederKind::Feed, CHICKEN_TROUGH, true, 5_000.0, 0.0),
                feeder("cows", FeederKind::Feed, COW_TROUGH, true, 13_000.0, 0.0),
                feeder("fish", FeederKind::Fish, FISH_POND, false, 0.0, -3_000.0),
            ],
            robot: Robot {
                x: START.x,
                y: START.y,
                tank: TANK,
                feed: FEED,
                bag: 0,
                mode: Mode::Think,
                until: 800.0,
                path: VecDeque::new(),
                goal: None,
                inside: false,
            },
            stats: Stats::default(),
        };
        Farm { state, rng }
    }

    /// Continues a saved farm. A robot caught walking or working thinks again.
    pub fn restore(mut state: FarmState, rng: StdRng) -> Farm {
        let robot = &mut state.robot;
        if matches!(robot.mode, Mode::Walk | Mode::Act) {
            robot.mode = Mode::Think;
            robot.until = state.t;
        }
        robot.path.clear();
        robot.goal = None;
        Farm { state, rng }
    }

    /// The state to look at and the dice to roll, at the same time.
    pub fn split(&mut self) -> (&FarmState, &mut StdRng) {
        (&self.state, &mut self.rng)
    }

    /// Starts a checked decision.
    pub fn start_task(&mut self, task: Task, legs: &[Leg]) {
        let t = self.state.t;
        let robot = &mut self.state.robot;
        if task.tool == Tool::Wait {
            robot.goal = None;
            robot.until = t + WAIT_MS;
            self.count(Tool::Wait);
            return;
        }
        robot.path = cells_of(robot.cell(), legs).into();
        robot.goal = Some(task);
        robot.mode = Mode::Walk;
        robot.until = t;
    }

    fn count(&mut self, tool: Tool) {
        self.state.stats.total.add(tool);
        self.state.stats.today.add(tool);
    }

    /// Moves time forward by `TICK_MS`. `awaiting`: a decision was already
    /// asked for, so do not ask again.
    pub fn tick(&mut self, awaiting: bool) -> Vec<WorldEvent> {
        let mut events = Vec::new();
        let day = self.state.day();
        let before = self.state.robot.info();
        let s = &mut self.state;
        s.t += TICK_MS;
        let t = s.t;
        if s.day() != day {
            events.push(WorldEvent::DayEnd { day, tasks: std::mem::take(&mut s.stats.today) });
        }

        for (i, c) in s.crops.iter_mut().enumerate() {
            if c.kind.is_some() && c.wet && c.stage < RIPE && t >= c.grow_at {
                c.stage += 1;
                c.wet = false;
                c.since = t;
                events.push(WorldEvent::Crop(i));
            }
        }
        for (i, f) in s.feeders.iter_mut().enumerate() {
            if f.full && t >= f.empty_at {
                f.full = false;
                f.since = t;
                events.push(WorldEvent::Feeder(i));
            }
        }

        let (tod, bedtime) = (s.tod(), s.bedtime());
        let robot = &mut s.robot;
        match robot.mode {
            Mode::Sleep => {
                if tod < WAKE_BEFORE {
                    robot.inside = false;
                    robot.mode = Mode::Think;
                    robot.until = t + 400.0;
                }
            }
            Mode::Think => {
                if t >= robot.until && !awaiting {
                    events.push(WorldEvent::Decide);
                }
            }
            Mode::Walk if t >= robot.until => match robot.goal {
                Some(goal) if !bedtime || goal.tool == Tool::Sleep => {
                    if let Some(cell) = robot.path.pop_front() {
                        (robot.x, robot.y) = (cell.x, cell.y);
                        robot.until = t + STEP_MS;
                        events.push(WorldEvent::Step(cell));
                    } else {
                        robot.mode = Mode::Act;
                        robot.until = t + goal.tool.duration_ms();
                        events.push(WorldEvent::Act(goal));
                    }
                }
                // Night falls on the way: drop the task and decide again.
                _ => {
                    robot.mode = Mode::Think;
                    robot.until = t;
                    robot.goal = None;
                    robot.path.clear();
                }
            },
            Mode::Act if t >= robot.until => {
                if let Some(task) = robot.goal.take() {
                    self.apply(task, &mut events);
                } else {
                    robot.mode = Mode::Think;
                }
            }
            Mode::Walk | Mode::Act => {}
        }

        if self.state.robot.info() != before {
            events.push(WorldEvent::Robot);
        }
        events
    }

    /// The effect of a finished action. The farm may have changed since the
    /// decision, so an action that no longer makes sense does nothing.
    fn apply(&mut self, task: Task, events: &mut Vec<WorldEvent>) {
        let t = self.state.t;
        // Sleep was decided at bedtime; everything else must still be possible.
        let possible = task.tool == Tool::Sleep || self.state.action_ok(task).is_ok();
        let s = &mut self.state;
        if task.tool != Tool::Sleep {
            s.robot.mode = Mode::Think;
            s.robot.until = t + THINK_MS;
        }
        if !possible {
            return;
        }
        let crop = task.target.and_then(|at| s.crop_index(at));
        let feeder = task.target.and_then(|at| s.feeder_index(at));
        match (task.tool, crop, feeder) {
            (Tool::Water, Some(i), _) => {
                s.crops[i].wet = true;
                s.crops[i].grow_at = t + self.rng.gen_range(7_000.0..11_000.0);
                s.robot.tank -= 1;
                events.push(WorldEvent::Crop(i));
            }
            (Tool::Sow, Some(i), _) => {
                let c = &mut s.crops[i];
                (c.kind, c.stage, c.wet, c.since) = (Some(c.bed), 0, false, t);
                events.push(WorldEvent::Crop(i));
            }
            (Tool::Harvest, Some(i), _) => {
                let c = &mut s.crops[i];
                (c.kind, c.stage, c.wet, c.since) = (None, 0, false, t);
                s.robot.bag += 1;
                events.push(WorldEvent::Crop(i));
            }
            (Tool::Feed, _, Some(i)) => {
                let full_for = match s.feeders[i].k {
                    FeederKind::Fish => 24_000.0..32_000.0,
                    FeederKind::Feed => 18_000.0..26_000.0,
                };
                s.feeders[i].full = true;
                s.feeders[i].empty_at = t + self.rng.gen_range(full_for);
                s.robot.feed -= 1;
                events.push(WorldEvent::Feeder(i));
            }
            (Tool::RefillWater, ..) => s.robot.tank = TANK,
            (Tool::Deposit, ..) => {
                s.robot.bag = 0;
                s.robot.feed = FEED;
            }
            (Tool::Sleep, ..) => {
                s.robot.inside = true;
                s.robot.mode = Mode::Sleep;
            }
            _ => return,
        }
        self.count(task.tool);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::farm::route::route;
    use crate::farm::teacher;
    use rand::SeedableRng;

    fn farm(seed: u64) -> Farm {
        Farm::new(StdRng::seed_from_u64(seed))
    }

    /// Runs with the teacher deciding at once, as `teacher_policy` does.
    fn run(farm: &mut Farm, ms: f64, mut seen: impl FnMut(&Farm, &[WorldEvent])) {
        let end = farm.state.t + ms;
        while farm.state.t < end {
            let events = farm.tick(false);
            seen(farm, &events);
            if events.contains(&WorldEvent::Decide) {
                let d = teacher::decide(&farm.state);
                farm.start_task(d.task, &d.legs);
            }
        }
    }

    #[test]
    fn teacher_days_match_the_python_range() {
        // farm_env.py: about 67 tasks on day 1, 150 in two days for seed 1.
        let mut total = 0;
        for seed in 0..10 {
            let mut f = farm(seed);
            let mut ends = Vec::new();
            run(&mut f, DAY_MS * 2.0, |_, events| {
                ends.extend(events.iter().filter_map(|e| match e {
                    WorldEvent::DayEnd { day, tasks } => Some((*day, *tasks)),
                    _ => None,
                }));
            });
            assert_eq!(ends.iter().map(|(d, _)| *d).collect::<Vec<_>>(), [1, 2]);
            assert!(ends.iter().all(|(_, t)| t.sleep == 1), "one night per day: {ends:?}");
            assert_eq!(f.state.stats.today.work() + ends.iter().map(|(_, t)| t.work()).sum::<i64>(), {
                f.state.stats.total.work()
            });
            total += f.state.stats.total.work();
        }
        assert!((130..=170).contains(&(total / 10)), "two teacher days: {} tasks on average", total / 10);
    }

    #[test]
    fn night_interrupts_a_walk() {
        let mut f = farm(1);
        f.state.t = BEDTIME - DAY_OFFSET_MS - 2.0 * TICK_MS;
        let target = FISH_POND;
        f.start_task(Task { tool: Tool::Feed, target: Some(target) }, &route(START, target).unwrap());
        assert!(f.tick(false).contains(&WorldEvent::Step(Cell::new(4, 4))));
        while !f.state.bedtime() || f.state.t < f.state.robot.until {
            f.tick(false);
        }
        f.tick(false);
        assert_eq!((f.state.robot.mode, f.state.robot.goal), (Mode::Think, None));
        assert_eq!(teacher::decide(&f.state).task.tool, Tool::Sleep);
    }

    #[test]
    fn an_action_that_lost_its_reason_does_nothing() {
        let mut f = farm(2);
        let at = Cell::new(2, 5);
        let i = f.state.crop_index(at).unwrap();
        f.state.crops[i].wet = true;
        f.state.crops[i].stage = 1;
        f.state.crops[i].kind = Some(CropKind::Corn);
        f.state.crops[i].grow_at = 1e9;
        f.start_task(Task { tool: Tool::Water, target: Some(at) }, &route(START, at).unwrap());
        for _ in 0..40 {
            f.tick(true);
        }
        assert_eq!((f.state.robot.mode, f.state.robot.tank), (Mode::Think, TANK));
        assert_eq!(f.state.stats.total.water, 0);
    }

    #[test]
    fn saved_farm_continues() {
        let mut f = farm(3);
        run(&mut f, 30_000.0, |_, _| {});
        while f.state.robot.mode != Mode::Walk {
            run(&mut f, TICK_MS, |_, _| {});
        }
        let saved: FarmState = bson::from_document(bson::to_document(&f.state).unwrap()).unwrap();
        assert_eq!(saved, f.state, "nothing is lost in Mongo");
        assert!(saved.is_valid());
        let mut broken = saved.clone();
        broken.robot.x = 14;
        broken.robot.y = 5;
        assert!(!broken.is_valid(), "a robot inside a trough");
        let g = Farm::restore(saved, StdRng::seed_from_u64(0));
        assert_eq!((&g.state.crops, &g.state.feeders), (&f.state.crops, &f.state.feeders));
        assert_eq!((g.state.t, g.state.robot.cell()), (f.state.t, f.state.robot.cell()));
        assert_eq!((g.state.robot.mode, g.state.robot.path.len()), (Mode::Think, 0));
    }
}
