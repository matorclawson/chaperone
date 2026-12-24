//! Sliding-window caps on identical and on total calls per tool.
//!
//! State is in memory and does not survive a restart, unless it is kept in a
//! file that one-call processes share.

use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::sha256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub max_repeats: usize,
    pub max_calls: usize,
    pub window: Duration,
}

/// Bounds memory when a `default` lets many tool names through.
const MAX_TOOLS: usize = 1024;
/// A shared file larger than this is not read.
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// How long to wait for another process to finish with the shared file.
const LOCK_WAIT: Duration = Duration::from_secs(5);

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

/// [`Breaker::admit`] over counts kept in `file`, for processes that each make
/// one call. Times are wall-clock milliseconds; one that is ahead of this clock
/// still counts. An error means the call cannot be counted, so it must not run.
pub fn admit_shared(file: &Path, tool: &str, key: &str, caps: Caps) -> io::Result<bool> {
    let sibling = |suffix: &str| {
        let mut name = file.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    // The lock is a file of its own, so that the counts can be replaced whole.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(sibling(".lock"))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(e)) => return Err(e),
            Err(TryLockError::WouldBlock) if Instant::now() >= deadline => {
                return Err(io::Error::other("another process holds the lock"));
            }
            Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
        }
    }
    let damaged = || io::Error::other("the counts file is damaged");
    let mut text = String::new();
    match File::open(file) {
        Ok(f) => {
            f.take(MAX_FILE + 1).read_to_string(&mut text)?;
            if text.len() as u64 > MAX_FILE {
                return Err(io::Error::other("the counts file is too large"));
            }
            // It is only ever replaced by whole lines, at least one.
            if !text.ends_with('\n') {
                return Err(damaged());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let digest =
        |s: &str| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis();
    let tool = sha256::hex(tool.as_bytes());
    let (mut kept, mut calls, mut repeats) = (String::new(), 0, 0);
    for line in text.lines() {
        let mut fields = line.split(' ');
        let (Some(at), Some(t), Some(k), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(damaged());
        };
        // A record that cannot be read in full might be this very call.
        if !digest(t) || !digest(k) {
            return Err(damaged());
        }
        let at: u128 = at.parse().map_err(|_| damaged())?;
        if now.saturating_sub(at) >= caps.window.as_millis() {
            continue;
        }
        if t == tool {
            calls += 1;
            repeats += usize::from(k == key);
        }
        kept.push_str(line);
        kept.push('\n');
    }
    if calls >= caps.max_calls || repeats >= caps.max_repeats {
        return Ok(false);
    }
    kept.push_str(&format!("{now} {tool} {key}\n"));
    let next = sibling(".next");
    File::create(&next)?.write_all(kept.as_bytes())?;
    std::fs::rename(&next, file)?;
    Ok(true)
}
