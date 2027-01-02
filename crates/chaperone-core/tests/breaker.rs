use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use chaperone_core::breaker::{admit_shared, Breaker, Caps};

const CAPS: Caps = Caps {
    max_repeats: 2,
    max_calls: 3,
    window: Duration::from_secs(60),
};

/// A new, empty directory for a counts file, removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir =
            std::env::temp_dir().join(format!("chaperone-breaker-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn counts(&self) -> PathBuf {
        self.0.join("counts")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn digest(c: char) -> String {
    c.to_string().repeat(64)
}

#[test]
fn each_cap_refuses_and_other_tools_keep_their_own() {
    let dir = Dir::new("caps");
    let file = dir.counts();
    let admit = |tool, key| admit_shared(&file, tool, &digest(key), CAPS).unwrap();
    assert!(admit("send", 'a'));
    assert!(admit("send", 'a'));
    assert!(!admit("send", 'a'), "a third identical call");
    assert!(admit("send", 'b'));
    assert!(!admit("send", 'c'), "a fourth call");
    assert!(admit("read", 'a'));
}

#[test]
fn only_calls_inside_the_window_count() {
    let dir = Dir::new("window");
    let file = dir.counts();
    let line = |at: u128| {
        let tool = chaperone_core::sha256::hex(b"send");
        format!("{at} {tool} {}\n", digest('a'))
    };
    // Long past, then far ahead of this clock.
    fs::write(&file, line(0).repeat(3)).unwrap();
    assert!(admit_shared(&file, "send", &digest('a'), CAPS).unwrap());
    fs::write(&file, line(u128::MAX).repeat(2)).unwrap();
    assert!(!admit_shared(&file, "send", &digest('a'), CAPS).unwrap());
}

#[test]
fn a_counts_file_that_cannot_be_read_in_full_admits_nothing() {
    let dir = Dir::new("damaged");
    let file = dir.counts();
    let good = format!("0 {} {}\n", digest('a'), digest('b'));
    for text in [
        String::new(),
        good.trim_end().to_string(),
        format!("{good}\n"),
        format!("0 {}\n", digest('a')),
        format!("{} more\n", good.trim_end()),
        format!("soon {} {}\n", digest('a'), digest('b')),
        format!("0 {} {}\n", digest('A'), digest('b')),
        format!("0 {} {}\n", digest('a'), "b".repeat(63)),
    ] {
        fs::write(&file, &text).unwrap();
        let why = admit_shared(&file, "send", &digest('a'), CAPS).unwrap_err();
        assert!(why.to_string().contains("damaged"), "{text:?}: {why}");
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
    }
    fs::write(&file, good.repeat(4 * 1024 * 1024 / good.len() + 1)).unwrap();
    let why = admit_shared(&file, "send", &digest('a'), CAPS).unwrap_err();
    assert!(why.to_string().contains("too large"), "{why}");
}

#[test]
fn a_lock_that_is_never_released_is_an_error() {
    let dir = Dir::new("locked");
    let file = dir.counts();
    let lock = File::create(file.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    // Asked from another thread, so that a wait without end fails this test.
    let (answer, answered) = mpsc::channel();
    let asked = file.clone();
    thread::spawn(move || answer.send(admit_shared(&asked, "send", &digest('a'), CAPS)));
    let why = answered
        .recv_timeout(Duration::from_secs(30))
        .expect("the breaker is still waiting for the lock")
        .unwrap_err();
    assert!(why.to_string().contains("holds the lock"), "{why}");
    assert!(!file.exists());
}

#[test]
fn tool_names_past_the_bound_are_refused_and_known_ones_are_not() {
    let mut breaker = Breaker::default();
    let now = Instant::now();
    for n in 0..1024 {
        assert!(breaker.admit(&n.to_string(), "k", CAPS, now));
    }
    assert!(!breaker.admit("one-more", "k", CAPS, now));
    assert!(breaker.admit("0", "k", CAPS, now));
}
