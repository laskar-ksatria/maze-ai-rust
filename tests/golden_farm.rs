//! Golden test of the farm (blocks release): the Rust port must agree with
//! `farm_env.py` and `farm_data.py`, recorded by `export_golden_farm.py` into
//! `fixtures/golden_farm/`.

use std::fs;
use std::path::{Path, PathBuf};

use pixel_maze_backend::farm::map::Cell;
use pixel_maze_backend::farm::prompt::{FarmSpec, state_prompt};
use pixel_maze_backend::farm::route::{check_route, route, route_text};
use pixel_maze_backend::farm::{FarmState, Task, Tool, teacher};
use serde_json::{Value, json};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn golden(name: &str) -> Value {
    let path = root().join("fixtures/golden_farm").join(name);
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn cell(text: &str) -> Cell {
    let (x, y) = text.split_once(',').unwrap();
    Cell::new(x.parse().unwrap(), y.parse().unwrap())
}

#[test]
fn spec_matches_training_export() {
    let used = root().join("prompts/farm/spec.json");
    let exported = root().join("fixtures/golden_farm/spec.json");
    assert_eq!(fs::read(&used).unwrap(), fs::read(exported).unwrap(), "prompts/farm/spec.json must be a byte copy");

    let spec = FarmSpec::load(&used).unwrap();
    let golden = golden("spec.json");
    assert_eq!(golden["system_prompt"], spec.system_prompt.as_str());
    // Compact serialisation also compares key order (it shapes the chat template).
    assert_eq!(golden["tools"].to_string(), spec.tools.to_string());
}

#[test]
fn every_route_matches_python() {
    let routes = golden("routes.json");
    let routes = routes.as_object().unwrap();
    assert_eq!(routes.len(), 191 * 38);
    for (key, want) in routes {
        let (from, to) = key.split_once('>').unwrap();
        let got = route(cell(from), cell(to)).map(|r| route_text(&r));
        assert_eq!(got.as_deref(), want.as_str(), "{key}");
    }
}

#[test]
fn every_state_matches_python() {
    let cases = golden("states.json");
    let cases = cases.as_array().unwrap();
    assert_eq!(cases.len(), 350);
    let mut checks = 0;

    for (i, case) in cases.iter().enumerate() {
        let at = format!("state {i} ({})", case["src"].as_str().unwrap());
        let farm: FarmState = serde_json::from_value(case["state"].clone()).unwrap();
        let want = &case["expect"];

        assert_eq!(state_prompt(&farm), want["prompt"].as_str().unwrap(), "{at}: prompt");
        assert_eq!(
            json!([farm.day(), farm.clock(), farm.phase(), farm.bedtime()]),
            json!([want["day"], want["clock"], want["phase"], want["bedtime"]]),
            "{at}: time"
        );

        let needs = farm.needs();
        let want_needs = want["needs"].as_array().unwrap();
        assert_eq!(needs.len(), want_needs.len(), "{at}: needs");
        for (got, want) in needs.iter().zip(want_needs) {
            let got_fields =
                json!({ "k": got.kind.as_str(), "x": got.x, "y": got.y, "d": got.distance, "label": got.label });
            for key in ["k", "x", "y", "d", "label"] {
                assert_eq!(got_fields[key], want[key], "{at}: need {key}");
            }
            assert!((got.score - want["u"].as_f64().unwrap()).abs() < 1e-9, "{at}: score of {}", got.label);
        }

        let d = teacher::decide(&farm);
        let got = json!({
            "tool": d.task.tool,
            "args": d.args(),
            "why": d.why.as_str(),
            "target": d.task.target.map(|c| [c.x, c.y]),
        });
        assert_eq!(got, want["teacher"], "{at}: teacher");

        for check in case["checks"].as_array().unwrap() {
            let (name, args) = (check["tool"].as_str().unwrap(), &check["args"]);
            let tool = Tool::parse(name).unwrap();
            let xy = || Cell::new(args["x"].as_i64().unwrap() as i32, args["y"].as_i64().unwrap() as i32);
            let target = if tool.needs_xy() { Some(xy()) } else { tool.fixed_target() };

            let action = farm.action_ok(Task { tool, target });
            assert_eq!(action.is_ok(), check["action_ok"], "{at}: {name} {args}");
            assert_eq!(action.err().unwrap_or("ok"), check["action_reason"], "{at}: {name} {args}");

            let (verdict, steps) = match target {
                Some(t) => {
                    let (r, n) = check_route(farm.robot.cell(), t, args["route"].as_str().unwrap_or(""));
                    (r.as_str(), n)
                }
                None => ("ok", 0),
            };
            assert_eq!(
                json!([verdict == "ok", verdict, steps]),
                json!([check["route_ok"], check["route_reason"], check["route_steps"]]),
                "{at}: route of {name} {args}"
            );
            checks += 1;
        }
    }
    assert!(checks > 2_000, "only {checks} checks");
}
