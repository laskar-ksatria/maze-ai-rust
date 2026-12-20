//! Maze AI backend: referee and broadcaster of the Maze game.
//! Generates mazes, runs the game loop against the model, streams every step
//! over SSE, and keeps history in MongoDB.

pub mod config;
pub mod engine;
pub mod error;
pub mod farm;
pub mod http;
pub mod llm;
pub mod maze;
pub mod post;
pub mod state;
pub mod store;
pub mod util;
