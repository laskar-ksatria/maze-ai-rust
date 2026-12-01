//! Golden test (blocks release): the Rust port must produce the exact bytes of
//! the Python simulator, recorded by `export_golden.py` into `fixtures/golden/`.
//! Runs with the guard `off`: directions are executed as recorded.

use std::fs;
use std::path::{Path, PathBuf};

use pixel_maze_backend::maze::generator::count_dead_ends;
use pixel_maze_backend::maze::teacher::{Kind, expert_action};
use pixel_maze_backend::maze::{Dir, MazeGame, MazeMap, text};
use serde_json::Value;

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/golden")
}

fn game_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(golden_dir())
        .expect("fixtures/golden is missing")
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            name.ends_with(".json") && !name.starts_with('_')
        })
        .collect();
    files.sort();
    files
}

fn load(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn turn_dir(turn: &Value) -> Dir {
    let name = turn["assistant"]["tool_calls"][0]["function"]["name"].as_str().unwrap();
    Dir::from_tool_name(name).unwrap_or_else(|| panic!("unknown tool {name}"))
}

#[test]
fn prompts_match_training_export() {
    let prompt = load(&golden_dir().join("_prompt.json"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let system = fs::read(root.join("prompts/system.txt")).unwrap();
    assert_eq!(
        system,
        prompt["system"].as_str().unwrap().as_bytes(),
        "prompts/system.txt must be byte-identical to SYSTEM_PROMPT"
    );

    let tools: Value = serde_json::from_slice(&fs::read(root.join("prompts/tools.json")).unwrap()).unwrap();
    // Compact serialisation also compares key order (it shapes the chat template).
    assert_eq!(serde_json::to_string(&tools).unwrap(), serde_json::to_string(&prompt["tools"]).unwrap());
}

#[test]
fn every_game_matches_python_byte_for_byte() {
    let files = game_files();
    assert!(files.len() >= 2, "expected golden games in fixtures/golden");
    let mut turns_checked = 0;

    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let case = load(path);
        let map: MazeMap = serde_json::from_value(case["map"].clone()).unwrap();
        // doc_map.json comes from the old TS generator, which also left out the exit.
        if name != "doc_map.json" {
            assert_eq!(count_dead_ends(&map.grid, map.start), map.dead_ends, "{name}: dead_ends");
        }
        let mut game = MazeGame::new(map);
        let mut calls = 0;

        for (r, round) in case["rounds"].as_array().unwrap().iter().enumerate() {
            let prompt = if r == 0 { text::first_prompt(&game) } else { text::round_prompt(&game) };
            assert_eq!(prompt, round["user"].as_str().unwrap(), "{name}: prompt of round {}", r + 1);

            for (t, turn) in round["turns"].as_array().unwrap().iter().enumerate() {
                calls += 1;
                let out = game.walk(turn_dir(turn));
                let content = text::tool_content(out.result.as_str(), &out.message);
                assert_eq!(
                    content,
                    turn["tool"]["content"].as_str().unwrap(),
                    "{name}: round {} turn {}",
                    r + 1,
                    t + 1
                );
                assert_eq!(out.result.as_str(), turn["result"].as_str().unwrap());
                turns_checked += 1;
            }
        }

        if let Some(next) = case.get("next_round_user") {
            assert_eq!(text::round_prompt(&game), next.as_str().unwrap(), "{name}: next round prompt");
        }

        let stats = serde_json::to_value(game.stats()).unwrap();
        for key in ["steps", "wall_hits", "mapped_pct", "game_ms", "shortest_path"] {
            assert_eq!(stats[key], case["stats"][key], "{name}: stats.{key}");
        }
        assert_eq!(Value::Bool(game.done), case["escaped"], "{name}: escaped");
        assert_eq!(Value::from(calls), case["model_calls"], "{name}: model_calls");
    }
    assert!(turns_checked > 500, "only {turns_checked} turns checked");
}

/// The mock's teacher must pick what the Python teacher picked. Turns with an
/// empty plan sentence were replaced by a deliberate mistake, so they are skipped.
#[test]
fn teacher_agrees_with_python_expert() {
    let mut checked = 0;
    for path in game_files().iter().filter(|p| !p.ends_with("doc_map.json")) {
        let case = load(path);
        let map: MazeMap = serde_json::from_value(case["map"].clone()).unwrap();
        let mut game = MazeGame::new(map);
        for round in case["rounds"].as_array().unwrap() {
            for turn in round["turns"].as_array().unwrap() {
                let dir = turn_dir(turn);
                let thought = turn["assistant"]["content"].as_str().unwrap();
                if !thought.is_empty() {
                    let (expert, kind) = expert_action(&game);
                    assert_eq!(expert, dir, "{}: teacher disagrees ({thought})", path.display());
                    assert_ne!(kind, Kind::Fallback);
                    checked += 1;
                }
                game.walk(dir);
            }
        }
    }
    assert!(checked > 500, "only {checked} teacher turns checked");
}
