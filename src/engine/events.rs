//! Game events: numbered per game (from 1), buffered in memory for replay
//! (`Last-Event-ID`), broadcast to every SSE viewer.

use std::collections::VecDeque;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::Value;

/// Events kept per game for reconnects (the oldest go first beyond this).
pub const MAX_BUFFERED_EVENTS: usize = 5_000;

#[derive(Debug)]
pub struct GameEvent {
    pub seq: u64,
    pub kind: &'static str,
    pub data: Value,
    /// `data` serialised once, shared by every viewer.
    pub json: String,
    pub ts: DateTime<Utc>,
}

#[derive(Default)]
pub struct EventLog {
    events: VecDeque<Arc<GameEvent>>,
    last_seq: u64,
    closed: bool,
}

impl EventLog {
    /// Appends an event. Returns `None` once the log is closed (after `end`).
    pub fn push(&mut self, kind: &'static str, data: Value) -> Option<Arc<GameEvent>> {
        if self.closed {
            return None;
        }
        self.last_seq += 1;
        let event = Arc::new(GameEvent { seq: self.last_seq, kind, json: data.to_string(), data, ts: Utc::now() });
        self.events.push_back(event.clone());
        if self.events.len() > MAX_BUFFERED_EVENTS {
            self.events.pop_front();
        }
        Some(event)
    }

    /// Buffered events with `seq > after`.
    pub fn after(&self, after: u64) -> Vec<Arc<GameEvent>> {
        let skip = self.events.partition_point(|e| e.seq <= after);
        self.events.iter().skip(skip).cloned().collect()
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbering_replay_and_close() {
        let mut log = EventLog::default();
        for i in 0..5 {
            log.push("step", json!({ "i": i }));
        }
        assert_eq!(log.after(3).iter().map(|e| e.seq).collect::<Vec<_>>(), vec![4, 5]);
        assert_eq!(log.after(0).len(), 5);
        log.close();
        assert!(log.push("step", json!({})).is_none());
        assert_eq!(log.last_seq(), 5);
    }
}
