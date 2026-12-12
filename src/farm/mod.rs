//! Farm rules, ported from `farm_env.py` and `farm_data.py` of the model
//! repository. Pure logic: no network, no clock, no database. When the
//! requirement and the Python code disagree, the Python code is right, and
//! `tests/golden_farm.rs` compares against it.

pub mod map;
pub mod parse;
pub mod prompt;
pub mod route;
pub mod teacher;
pub mod world;

pub use map::Cell;
pub use world::{Farm, FarmState, Task, Tool, WorldEvent};
