//! The teacher (`teacher_decide`, `teacher_answer`, `THOUGHTS`): decides in
//! mock mode, steps in when the model fails, and labels every decision.

use rand::Rng;
use rand::seq::SliceRandom;
use serde_json::{Map, Value, json};

use super::map::{CHICKEN_TROUGH, COW_TROUGH, Cell, FISH_POND};
use super::route::{Leg, route, route_text};
use super::world::{BAG, FarmState, NeedKind, TANK, Task, Tool};

/// Why the teacher chose its task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Bedtime,
    BasketFull,
    NoWater,
    NoFeed,
    Top,
    IdleDeposit,
    IdleRefill,
    Idle,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::Bedtime => "bedtime",
            Why::BasketFull => "basket_full",
            Why::NoWater => "no_water",
            Why::NoFeed => "no_feed",
            Why::Top => "top",
            Why::IdleDeposit => "idle_deposit",
            Why::IdleRefill => "idle_refill",
            Why::Idle => "idle",
        }
    }
}

#[derive(Clone, Debug)]
pub struct TeacherDecision {
    pub task: Task,
    pub why: Why,
    pub legs: Vec<Leg>,
}

impl TeacherDecision {
    /// The arguments of the tool call, as the model would write them.
    pub fn args(&self) -> Map<String, Value> {
        call_args(self.task, &route_text(&self.legs))
    }
}

/// `{x, y, route}`, `{route}` or `{}`, depending on the tool.
pub fn call_args(task: Task, route: &str) -> Map<String, Value> {
    let mut args = Map::new();
    if let Some(at) = task.target {
        if task.tool.needs_xy() {
            args.insert("x".into(), json!(at.x));
            args.insert("y".into(), json!(at.y));
        }
        args.insert("route".into(), json!(route));
    }
    args
}

pub fn decide(farm: &FarmState) -> TeacherDecision {
    let (tool, at, why) = choose(farm);
    let target = at.or(tool.fixed_target());
    // The robot only ever stands on reachable cells, so there is always a route.
    let legs = target.and_then(|t| route(farm.robot.cell(), t)).unwrap_or_default();
    TeacherDecision { task: Task { tool, target }, why, legs }
}

fn choose(farm: &FarmState) -> (Tool, Option<Cell>, Why) {
    let robot = &farm.robot;
    if farm.bedtime() {
        return (Tool::Sleep, None, Why::Bedtime);
    }
    if robot.bag >= BAG {
        return (Tool::Deposit, None, Why::BasketFull);
    }
    if let Some(top) = farm.needs().first() {
        let tool = match top.kind {
            NeedKind::Water if robot.tank == 0 => return (Tool::RefillWater, None, Why::NoWater),
            NeedKind::Feed | NeedKind::Fish if robot.feed == 0 => return (Tool::Deposit, None, Why::NoFeed),
            NeedKind::Water => Tool::Water,
            NeedKind::Sow => Tool::Sow,
            NeedKind::Harvest => Tool::Harvest,
            NeedKind::Feed | NeedKind::Fish => Tool::Feed,
        };
        return (tool, Some(Cell::new(top.x, top.y)), Why::Top);
    }
    if robot.bag > 0 {
        (Tool::Deposit, None, Why::IdleDeposit)
    } else if robot.tank < TANK {
        (Tool::RefillWater, None, Why::IdleRefill)
    } else {
        (Tool::Wait, None, Why::Idle)
    }
}

/// One sentence in the style of the training data.
pub fn thought(farm: &FarmState, d: &TeacherDecision, rng: &mut impl Rng) -> String {
    let templates: &[&str] = match (d.task.tool, d.why) {
        (Tool::Water, _) => {
            &["The {crop} at ({x},{y}) is dry, going to water it.", "Watering the dry {crop} at ({x},{y})."]
        }
        (Tool::Sow, _) => &["Empty {crop} bed at ({x},{y}), planting a seed.", "Sowing {crop} at ({x},{y})."],
        (Tool::Harvest, _) => {
            &["The {crop} at ({x},{y}) is ripe, harvesting it.", "Harvest time for the {crop} at ({x},{y})."]
        }
        (Tool::Feed, _) => &["The {animal} are hungry, heading there first.", "Feeding the hungry {animal}."],
        (Tool::RefillWater, Why::IdleRefill) => &["Nothing urgent, topping up the water tank."],
        (Tool::RefillWater, _) => {
            &["Out of water, refilling at the well first.", "The tank is empty, going to the well."]
        }
        (Tool::Deposit, Why::NoFeed) => &["Out of feed, restocking at the barn first."],
        (Tool::Deposit, Why::IdleDeposit) => &["Nothing urgent, storing the harvest."],
        (Tool::Deposit, _) => {
            &["The basket is full, storing the harvest.", "No room in the basket, going to the barn."]
        }
        (Tool::Sleep, _) => &["It is getting dark, heading home to sleep.", "Time to go home and sleep."],
        (Tool::Wait, _) => &["Everything is done, waiting a moment."],
    };
    let template = templates.choose(rng).expect("every list has a sentence");
    let Some(at) = d.task.target else { return template.to_string() };
    let crop = farm.crop_at(at).map_or("", |c| c.kind.unwrap_or(c.bed).as_str());
    let animal = match at {
        CHICKEN_TROUGH => "chickens",
        COW_TROUGH => "cows",
        FISH_POND => "fish",
        _ => "",
    };
    template
        .replace("{crop}", crop)
        .replace("{animal}", animal)
        .replace("{x}", &at.x.to_string())
        .replace("{y}", &at.y.to_string())
}
