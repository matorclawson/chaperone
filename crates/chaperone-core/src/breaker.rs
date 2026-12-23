//! Sliding-window caps on identical and on total calls per tool.
//!
//! State is in memory: it does not survive a restart of the proxy.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub max_repeats: usize,
    pub max_calls: usize,
    pub window: Duration,
}

/// Bounds memory when a `default` lets many tool names through.
const MAX_TOOLS: usize = 1024;

#[derive(Debug, Default)]
pub struct Breaker {
    calls: HashMap<String, VecDeque<(Instant, String)>>,
}

impl Breaker {
    /// Records the call and returns true, or returns false when it is over a cap.
    pub fn admit(&mut self, tool: &str, key: &str, caps: Caps, now: Instant) -> bool {
        if !self.calls.contains_key(tool) && self.calls.len() >= MAX_TOOLS {
            return false;
        }
        let seen = self.calls.entry(tool.to_string()).or_default();
        while seen
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= caps.window)
        {
            seen.pop_front();
        }
        if seen.len() >= caps.max_calls
            || seen.iter().filter(|(_, k)| k == key).count() >= caps.max_repeats
        {
            return false;
        }
        seen.push_back((now, key.to_string()));
        true
    }
}
