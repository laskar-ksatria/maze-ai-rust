//! Messages of visitors waiting for the belt: first in, first out, with
//! limits per session and per IP. Pure: the caller says what time it is.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use rand::Rng;

const IP_WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug)]
pub struct QueueLimits {
    pub max: usize,
    /// Messages that wait longer are dropped.
    pub ttl: Duration,
    pub max_pending_per_session: usize,
    /// Between two messages of one session.
    pub cooldown: Duration,
    pub ip_per_minute: usize,
}

/// Not `Debug`, so a message cannot end up in the log by accident.
pub struct QueuedMessage {
    pub id: String,
    /// The order of arrival.
    pub seq: u64,
    pub text: String,
    pub name: String,
    session_hash: String,
    accepted_at: Instant,
}

/// A checked message on its way into the queue.
pub struct NewMessage {
    pub text: String,
    pub name: String,
    pub session_hash: String,
    pub ip_hash: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Too soon after the last one, or too many from this IP.
    RateLimited {
        retry_after: Duration,
    },
    TooManyPending,
    Full,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cancelled {
    Done,
    /// The belt already took it.
    AlreadyPicked,
    /// No such message, or somebody else's.
    NotFound,
}

pub struct Queue {
    limits: QueueLimits,
    waiting: VecDeque<QueuedMessage>,
    last_seq: u64,
    /// Accepted messages only: a refused one costs the visitor nothing.
    last_sent: HashMap<String, Instant>,
    sent_by_ip: HashMap<String, VecDeque<Instant>>,
    /// Id and owner of messages the belt took, so cancelling one can say why not.
    picked: VecDeque<(String, String, Instant)>,
}

impl Queue {
    pub fn new(limits: QueueLimits) -> Queue {
        Queue {
            limits,
            waiting: VecDeque::new(),
            last_seq: 0,
            last_sent: HashMap::new(),
            sent_by_ip: HashMap::new(),
            picked: VecDeque::new(),
        }
    }

    /// Adds a message; returns its id and position (1 = next).
    pub fn push(&mut self, new: NewMessage, now: Instant) -> Result<(String, usize), Refused> {
        if let Some(retry_after) = self.wait_time(&new, now) {
            return Err(Refused::RateLimited { retry_after });
        }
        let pending = self.waiting.iter().filter(|m| m.session_hash == new.session_hash).count();
        if pending >= self.limits.max_pending_per_session {
            return Err(Refused::TooManyPending);
        }
        if self.waiting.len() >= self.limits.max {
            return Err(Refused::Full);
        }
        self.last_sent.insert(new.session_hash.clone(), now);
        self.sent_by_ip.entry(new.ip_hash).or_default().push_back(now);
        self.last_seq += 1;
        let id = random_id();
        self.waiting.push_back(QueuedMessage {
            id: id.clone(),
            seq: self.last_seq,
            text: new.text,
            name: new.name,
            session_hash: new.session_hash,
            accepted_at: now,
        });
        Ok((id, self.waiting.len()))
    }

    /// How long this visitor has to wait before sending again.
    fn wait_time(&self, new: &NewMessage, now: Instant) -> Option<Duration> {
        let left = |since: Instant, span: Duration| {
            span.checked_sub(now.saturating_duration_since(since)).filter(|d| !d.is_zero())
        };
        let session = self.last_sent.get(&new.session_hash).and_then(|t| left(*t, self.limits.cooldown));
        // With room for n a minute, the n-th last one has to be a minute old.
        let ip = self.sent_by_ip.get(&new.ip_hash).and_then(|sent| {
            let nth_last = sent.len().checked_sub(self.limits.ip_per_minute)?;
            left(*sent.get(nth_last)?, IP_WINDOW)
        });
        session.max(ip)
    }

    /// Takes the oldest message. Call `expire` first.
    pub fn pop(&mut self, now: Instant) -> Option<QueuedMessage> {
        let m = self.waiting.pop_front()?;
        self.picked.push_back((m.id.clone(), m.session_hash.clone(), now));
        Some(m)
    }

    /// Drops messages that waited too long and counters that no longer matter.
    /// Returns how many messages are gone.
    pub fn expire(&mut self, now: Instant) -> usize {
        let age = |t: Instant| now.saturating_duration_since(t);
        let QueueLimits { ttl, cooldown, .. } = self.limits;
        let before = self.waiting.len();
        self.waiting.retain(|m| age(m.accepted_at) < ttl);
        self.picked.retain(|(_, _, t)| age(*t) < ttl);
        self.last_sent.retain(|_, t| age(*t) < cooldown);
        self.sent_by_ip.retain(|_, sent| {
            sent.retain(|t| age(*t) < IP_WINDOW);
            !sent.is_empty()
        });
        before - self.waiting.len()
    }

    pub fn cancel(&mut self, id: &str, session_hash: &str) -> Cancelled {
        let own = |m: &QueuedMessage| m.id == id && m.session_hash == session_hash;
        if let Some(i) = self.waiting.iter().position(own) {
            self.waiting.remove(i);
            return Cancelled::Done;
        }
        if self.picked.iter().any(|(i, s, _)| i == id && s == session_hash) {
            return Cancelled::AlreadyPicked;
        }
        Cancelled::NotFound
    }

    /// Empties the queue; returns how many messages are gone.
    pub fn clear(&mut self) -> usize {
        std::mem::take(&mut self.waiting).len()
    }

    /// The number of the newest message so far.
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn ids(&self) -> Vec<&str> {
        self.waiting.iter().map(|m| m.id.as_str()).collect()
    }
}

/// `u_` and 12 random characters; says nothing about the session.
fn random_id() -> String {
    const CHARS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    let chars = (0..12).map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char);
    format!("u_{}", chars.collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    fn queue() -> Queue {
        Queue::new(QueueLimits {
            max: 4,
            ttl: 600 * SEC,
            max_pending_per_session: 2,
            cooldown: 10 * SEC,
            ip_per_minute: 3,
        })
    }

    fn message(session: &str, ip: &str) -> NewMessage {
        NewMessage { text: "hi".into(), name: "x".into(), session_hash: session.into(), ip_hash: ip.into() }
    }

    fn wait(secs: u64) -> Result<(String, usize), Refused> {
        Err(Refused::RateLimited { retry_after: Duration::from_secs(secs) })
    }

    #[test]
    fn first_in_first_out() {
        let (mut q, t) = (queue(), Instant::now());
        let sent: Vec<_> = (0..4).map(|i| q.push(message(&format!("s{i}"), &format!("ip{i}")), t).unwrap()).collect();
        assert_eq!(sent.iter().map(|(_, p)| *p).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert!(sent.iter().all(|(id, _)| id.len() == 14 && id.starts_with("u_")));
        assert_eq!(q.push(message("s9", "ip9"), t), Err(Refused::Full));
        let picked: Vec<_> = std::iter::from_fn(|| q.pop(t)).map(|m| (m.id, m.seq)).collect();
        assert_eq!(picked, sent.into_iter().map(|(id, _)| id).zip(1..).collect::<Vec<_>>());
    }

    #[test]
    fn limits_per_session_and_ip() {
        let (mut q, t) = (queue(), Instant::now());
        q.push(message("a", "ip"), t).unwrap();
        assert_eq!(q.push(message("a", "ip"), t + 4 * SEC), wait(6));
        q.push(message("a", "ip"), t + 10 * SEC).unwrap();
        assert_eq!(q.push(message("a", "ip"), t + 20 * SEC), Err(Refused::TooManyPending));
        // Being refused did not start another cooldown.
        q.pop(t + 21 * SEC).unwrap();
        q.push(message("a", "ip"), t + 21 * SEC).unwrap();
        // Three from this IP within a minute: room again when the first is a minute old.
        assert_eq!(q.push(message("b", "ip"), t + 30 * SEC), wait(30));
        q.push(message("b", "other"), t + 30 * SEC).unwrap();
        q.push(message("c", "ip"), t + 60 * SEC).unwrap();
        assert_eq!(q.push(message("d", "ip"), t + 60 * SEC), wait(10));
    }

    #[test]
    fn old_messages_and_counters_expire() {
        let (mut q, t) = (queue(), Instant::now());
        q.push(message("a", "1"), t).unwrap();
        q.push(message("b", "2"), t + 5 * SEC).unwrap();
        assert_eq!(q.expire(t + 599 * SEC), 0);
        assert_eq!(q.expire(t + 600 * SEC), 1);
        assert_eq!(q.pop(t + 600 * SEC).unwrap().seq, 2);
        assert!(q.last_sent.is_empty() && q.sent_by_ip.is_empty() && q.picked.len() == 1);
        q.expire(t + 1_300 * SEC);
        assert!(q.picked.is_empty());
    }

    #[test]
    fn cancelling() {
        let (mut q, t) = (queue(), Instant::now());
        let (first, _) = q.push(message("a", "1"), t).unwrap();
        let (second, _) = q.push(message("b", "2"), t).unwrap();
        assert_eq!(q.cancel(&first, "b"), Cancelled::NotFound);
        assert_eq!(q.cancel(&second, "b"), Cancelled::Done);
        assert_eq!(q.cancel(&second, "b"), Cancelled::NotFound);
        q.pop(t).unwrap();
        assert_eq!(q.cancel(&first, "a"), Cancelled::AlreadyPicked);
        assert_eq!(q.cancel(&first, "b"), Cancelled::NotFound);
    }
}
