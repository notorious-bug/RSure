//! In-memory rate limiting of login attempts, in place of Sure's rack-attack
//! (`logins/ip` and `logins/email`: 10 attempts a minute each). Counts are per process and
//! forgotten on restart.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Throttle {
    limit: usize,
    period: Duration,
    attempts: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl Throttle {
    pub fn new(limit: usize, period: Duration) -> Self {
        Self {
            limit,
            period,
            attempts: Mutex::new(HashMap::new()),
        }
    }

    /// Sure's login limit: 10 a minute.
    pub fn login() -> Self {
        Self::new(10, Duration::from_secs(60))
    }

    /// Counts an attempt by `key` (an IP address or an email) and says whether it may go ahead.
    pub fn allow(&self, key: &str, now: Instant) -> bool {
        let mut attempts = self.attempts.lock().expect("throttle lock");
        attempts.retain(|_, hits| {
            hits.back()
                .is_some_and(|last| now.saturating_duration_since(*last) < self.period)
        });
        let hits = attempts.entry(key.to_string()).or_default();
        while hits
            .front()
            .is_some_and(|first| now.saturating_duration_since(*first) >= self.period)
        {
            hits.pop_front();
        }
        if hits.len() >= self.limit {
            return false;
        }
        hits.push_back(now);
        true
    }
}
