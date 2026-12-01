//! EVERY string the model sees. The model was trained on these exact bytes:
//! one different space makes the input differ from the training data.
//! `tests/golden.rs` compares them byte for byte with the Python simulator.

use super::labels::{Guide, labels};
use super::{Dir, MazeGame, Point};

pub const STOPPED: &str = "The game was stopped.";

pub const MAP_LEGEND: &str = "Your map (@ you, # wall, . path, E exit, ? unknown):";

/// `(3,9)`: no space after the comma.
pub fn coord(p: Point) -> String {
    format!("({},{})", p.x, p.y)
}

/// `up open (new), down wall, left wall, right open (new)`
pub fn labels_text(game: &MazeGame) -> String {
    labels(game).iter().map(|(d, l)| format!("{} {}", d.as_str(), l.as_str())).collect::<Vec<_>>().join(", ")
}

pub fn moved_message(game: &MazeGame, cells: u32) -> String {
    format!("Followed the corridor {} cell(s) to {}. Around you: {}.", cells, coord(game.pos), labels_text(game))
}

pub fn wall_message(game: &MazeGame) -> String {
    format!("BUMP! That is a wall. You are still at {}. Around you: {}.", coord(game.pos), labels_text(game))
}

pub fn exit_message(pos: Point) -> String {
    format!("You ESCAPED at {}!", coord(pos))
}

/// The hint, when there is one, follows the message after one space.
pub fn with_guide(message: String, guide: Option<Guide>) -> String {
    match guide {
        Some(g) => format!("{message} {}", g.text),
        None => message,
    }
}

/// Prompt of round 1.
pub fn first_prompt(game: &MazeGame) -> String {
    format!(
        "The maze is {}x{}. You start at {}. Around you: {}. Find the exit. Go!",
        game.map.width,
        game.map.height,
        coord(game.pos),
        labels_text(game)
    )
}

/// Prompt of round 2 and later: lines joined by `\n`, no blank line, no
/// trailing newline.
pub fn round_prompt(game: &MazeGame) -> String {
    let mut lines = vec![
        format!("You have not escaped yet. You are at {}. Around you: {}.", coord(game.pos), labels_text(game)),
        MAP_LEGEND.to_string(),
    ];
    lines.extend(ascii_rows(game));
    if let Some(g) = super::labels::guide(game) {
        lines.push(g.text);
    }
    lines.push("Keep moving.".to_string());
    lines.join("\n")
}

/// `@` you, `E` exit (once known), `?` unknown, `.` path, `#` wall.
pub fn ascii_rows(game: &MazeGame) -> Vec<String> {
    (0..game.map.height as i32)
        .map(|y| {
            (0..game.map.width as i32)
                .map(|x| {
                    let p = Point::new(x, y);
                    if p == game.pos {
                        '@'
                    } else if game.exit_known && p == game.map.exit {
                        'E'
                    } else {
                        match game.mem(p) {
                            -1 => '?',
                            0 => '.',
                            _ => '#',
                        }
                    }
                })
                .collect()
        })
        .collect()
}

/// A JSON string literal, escaped like Python's `json.dumps(..., ensure_ascii=False)`.
pub fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// Content of the `tool` message, exactly like Python's
/// `json.dumps({"result": ..., "message": ...}, ensure_ascii=False)`:
/// a space after `:` and `,`, key `result` first.
pub fn tool_content(result: &str, message: &str) -> String {
    format!(r#"{{"result": {}, "message": {}}}"#, json_str(result), json_str(message))
}

/// Message of a move refused by the guard.
pub fn refused_message(dir: Dir, reason: &str, choices: &[Dir]) -> String {
    let list = choices.iter().map(|d| d.tool_name()).collect::<Vec<_>>().join(", ");
    format!("Not {}: {}. Choose one of: {}.", dir.as_str(), reason, list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_content_matches_python_json_dumps() {
        assert_eq!(tool_content("moved", "Say \"hi\"\\ok"), r#"{"result": "moved", "message": "Say \"hi\"\\ok"}"#);
    }

    #[test]
    fn refused_message_format() {
        assert_eq!(
            refused_message(Dir::Left, "that way is explored, nothing left there", &[Dir::Down]),
            "Not left: that way is explored, nothing left there. Choose one of: move_down."
        );
    }
}
