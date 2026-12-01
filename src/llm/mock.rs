//! `MockLlm`: answers with the built-in teacher, so the frontend can be built
//! before the model finishes training. Works from the game state, not the
//! text, so it always escapes (unless `MOCK_ERROR_RATE` injects mistakes).

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use super::client::{Decision, LlmClient, LlmError};
use super::types::ChatRequest;
use crate::maze::MazeGame;
use crate::maze::teacher::{expert_action, noisy_action, thought_for};

pub struct MockLlm {
    delay: Duration,
    error_rate: f64,
    rng: Mutex<StdRng>,
}

impl MockLlm {
    pub fn new(delay: Duration, error_rate: f64) -> Self {
        MockLlm { delay, error_rate, rng: Mutex::new(StdRng::from_entropy()) }
    }
}

#[async_trait]
impl LlmClient for MockLlm {
    async fn decide(&self, _req: &ChatRequest, game: &MazeGame) -> Result<Decision, LlmError> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        let mut rng = self.rng.lock().unwrap_or_else(|e| e.into_inner());
        let (dir, kind) = expert_action(game);
        if self.error_rate > 0.0
            && rng.r#gen::<f64>() < self.error_rate
            && let Some(bad) = noisy_action(game, &mut *rng)
        {
            return Ok(Decision { content: String::new(), direction: Some(bad), format_fallback: false });
        }
        let content = thought_for(dir, kind, &mut *rng);
        Ok(Decision { content, direction: Some(dir), format_fallback: false })
    }
}
