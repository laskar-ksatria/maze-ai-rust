//! Tukang Pos, the message filter: one belt shared by every viewer, one
//! message at a time, one model call per message. `belt` runs it; the rest is
//! pure logic. Texts and names of visitors live in memory only: nothing here
//! takes a store, and nothing may write them to the log.
//!
//! What the model sees and how its answer is read is ported from
//! `spam_data.py` of the model repository (`tests/golden_post.rs`).

pub mod belt;
pub mod mock;
pub mod parse;
pub mod prompt;
pub mod queue;
pub mod random;
pub mod text;

pub use belt::Post;
