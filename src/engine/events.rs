//! Game events: numbered per game (from 1), buffered in memory for replay
//! (`Last-Event-ID`), broadcast to every SSE viewer.

use std::collections::VecDeque;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::Value;
use tokio::sync::futures::Notified;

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

pub struct EventLog {
    events: VecDeque<Arc<GameEvent>>,
    last_seq: u64,
    closed: bool,
    max: usize,
}

impl Default for EventLog {
    fn default() -> Self {
        EventLog::new(0, MAX_BUFFERED_EVENTS)
    }
}

impl EventLog {
    /// Numbers start after `last_seq`; at most `max` events are kept.
    pub fn new(last_seq: u64, max: usize) -> Self {
        EventLog { events: VecDeque::new(), last_seq, closed: false, max }
    }

    /// Appends an event. Returns `None` once the log is closed (after `end`).
    pub fn push(&mut self, kind: &'static str, data: Value) -> Option<Arc<GameEvent>> {
        if self.closed {
            return None;
        }
        self.last_seq += 1;
        let event = Arc::new(GameEvent { seq: self.last_seq, kind, json: data.to_string(), data, ts: Utc::now() });
        self.events.push_back(event.clone());
        if self.events.len() > self.max {
            self.events.pop_front();
        }
        Some(event)
    }

    /// Buffered events with `seq > after`.
    pub fn after(&self, after: u64) -> Vec<Arc<GameEvent>> {
        let skip = self.events.partition_point(|e| e.seq <= after);
        self.events.iter().skip(skip).cloned().collect()
    }

    /// Whether `after(seq)` is complete: nothing after `seq` was dropped, and
    /// `seq` is a number of this log.
    pub fn covers(&self, seq: u64) -> bool {
        let before_first = self.last_seq - self.events.len() as u64;
        (before_first..=self.last_seq).contains(&seq)
    }

    /// Forgets every event so far; the numbers go on.
    pub fn clear(&mut self) {
        self.events.clear();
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

/// What a viewer gets next.
pub enum CatchUp {
    Events(Vec<Arc<GameEvent>>),
    /// Everything as it is now, and the number of the last event it reflects.
    Snapshot(Value, u64),
}

/// An event log that viewers follow live, across reconnects.
pub trait Feed: Send + Sync + 'static {
    /// What a viewer gets after event `seq`: the missed events, or a fresh
    /// snapshot when some of them are gone (or `None`: nothing seen yet).
    /// Also says whether the stream is over.
    fn catch_up(&self, seq: Option<u64>) -> (CatchUp, bool);

    /// Wakes up when something changed. Enable it before `catch_up` so nothing
    /// slips between the two.
    fn notified(&self) -> Notified<'_>;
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

    #[test]
    fn knows_what_it_still_has() {
        let mut log = EventLog::new(100, 3);
        assert!(log.covers(100) && !log.covers(99) && !log.covers(101));
        for i in 0..5 {
            log.push("step", json!({ "i": i }));
        }
        // 103, 104 and 105 are left.
        assert_eq!(log.after(0).iter().map(|e| e.seq).collect::<Vec<_>>(), vec![103, 104, 105]);
        assert!(log.covers(102) && log.covers(105));
        assert!(!log.covers(101) && !log.covers(106) && !log.covers(0) && !log.covers(u64::MAX));

        log.clear();
        assert!(log.covers(105) && !log.covers(104));
        log.push("step", json!({}));
        assert_eq!(log.after(105).iter().map(|e| e.seq).collect::<Vec<_>>(), vec![106]);
    }
}
