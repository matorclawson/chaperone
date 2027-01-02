//! The proxy's bounded queues: client lines, server lines and lines waiting to
//! be written to the server. A full queue blocks its reader, so the peer feels
//! backpressure. End-of-stream and failure are flags, not queue entries, so
//! full queues cannot hold them up beyond the data ahead of them.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Instant;

const MAX_LINES: usize = 64;
/// A queue may pass this by the one line that filled it.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    Client,
    Server,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Client(String),
    Server(String),
    ClientEnd,
    ServerEnd,
    /// Writing to the server failed for good. Told once; no client line
    /// follows it.
    ServerUnwritable,
    Broken(&'static str),
    Deadline,
}

#[derive(Default)]
struct Queue {
    lines: VecDeque<String>,
    bytes: usize,
}

impl Queue {
    fn has_room(&self) -> bool {
        self.lines.len() < MAX_LINES && self.bytes < MAX_BYTES
    }

    fn push(&mut self, line: String) {
        self.bytes += line.len();
        self.lines.push_back(line);
    }

    fn pop(&mut self) -> Option<String> {
        let line = self.lines.pop_front()?;
        self.bytes -= line.len();
        Some(line)
    }
}

#[derive(Default)]
struct State {
    client: Queue,
    server: Queue,
    outgoing: Queue,
    client_ended: bool,
    client_end_told: bool,
    server_ended: bool,
    broken: Option<&'static str>,
    closed: bool,
    server_unwritable: bool,
    unwritable_told: bool,
    client_turn: bool,
}

#[derive(Default)]
pub struct Queues {
    state: Mutex<State>,
    changed: Condvar,
}

impl Queues {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(state).unwrap_or_else(|p| p.into_inner())
    }

    /// Blocks while that peer's queue is full.
    pub fn received(&self, from: Peer, line: String) {
        let mut state = self.lock();
        loop {
            let queue = match from {
                Peer::Client => &mut state.client,
                Peer::Server => &mut state.server,
            };
            if queue.has_room() {
                queue.push(line);
                break;
            }
            state = self.wait(state);
        }
        self.changed.notify_all();
    }

    pub fn ended(&self, from: Peer) {
        let mut state = self.lock();
        match from {
            Peer::Client => state.client_ended = true,
            Peer::Server => state.server_ended = true,
        }
        self.changed.notify_all();
    }

    pub fn broken(&self, why: &'static str) {
        self.lock().broken = Some(why);
        self.changed.notify_all();
    }

    /// The next thing for the gate. A client line is handed out only while the
    /// server can take more, and server lines keep flowing meanwhile, so the
    /// two directions cannot deadlock each other.
    pub fn next(&self, deadline: Option<Instant>) -> Event {
        let mut state = self.lock();
        loop {
            if let Some(why) = state.broken {
                return Event::Broken(why);
            }
            if deadline.is_some_and(|at| Instant::now() >= at) {
                return Event::Deadline;
            }
            if state.server_unwritable && !state.unwritable_told {
                state.unwritable_told = true;
                return Event::ServerUnwritable;
            }
            // The client's end takes turns like its lines, so that a flooding
            // server cannot put it off.
            let end_due = !state.server_unwritable
                && state.outgoing.has_room()
                && state.client.lines.is_empty()
                && state.client_ended
                && !state.client_end_told;
            if end_due && (state.client_turn || state.server.lines.is_empty()) {
                state.client_turn = false;
                state.client_end_told = true;
                return Event::ClientEnd;
            }
            if let Some(event) = self.take_line(&mut state) {
                return event;
            }
            if state.server_ended {
                return Event::ServerEnd;
            }
            state = match deadline {
                None => self.wait(state),
                Some(at) => {
                    let left = at.saturating_duration_since(Instant::now());
                    self.changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(|p| p.into_inner())
                        .0
                }
            };
        }
    }

    fn take_line(&self, state: &mut State) -> Option<Event> {
        let client_ready =
            !state.server_unwritable && state.outgoing.has_room() && !state.client.lines.is_empty();
        // Take turns, so that neither peer can starve the other.
        let event = if client_ready && (state.client_turn || state.server.lines.is_empty()) {
            state.client_turn = false;
            Event::Client(state.client.pop()?)
        } else {
            let line = state.server.pop()?;
            state.client_turn = true;
            Event::Server(line)
        };
        self.changed.notify_all();
        Some(event)
    }

    /// A line that is already waiting, without blocking: the rest of a batch.
    pub fn try_next(&self) -> Option<Event> {
        let mut state = self.lock();
        if state.broken.is_some() || state.server_unwritable {
            return None;
        }
        self.take_line(&mut state)
    }

    /// Never blocks. False when the line was dropped: the queue is full or the
    /// server cannot be written to.
    pub fn send_to_server(&self, line: String) -> bool {
        let mut state = self.lock();
        // A batch admitted while there was room may run past it; the hard limit
        // is twice that.
        let room = !state.server_unwritable
            && state.outgoing.lines.len() < 2 * MAX_LINES
            && state.outgoing.bytes < 2 * MAX_BYTES;
        if room {
            state.outgoing.push(line);
            self.changed.notify_all();
        }
        room
    }

    /// For the writer thread; `None` once closed and drained.
    pub fn outgoing(&self) -> Option<String> {
        let mut state = self.lock();
        loop {
            if let Some(line) = state.outgoing.pop() {
                self.changed.notify_all();
                return Some(line);
            }
            if state.closed {
                return None;
            }
            state = self.wait(state);
        }
    }

    pub fn close_outgoing(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
    }

    pub fn server_unwritable(&self) {
        self.lock().server_unwritable = true;
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn a_full_queue_blocks_its_reader_but_not_the_other() {
        let q = Arc::new(Queues::default());
        for _ in 0..MAX_LINES {
            q.received(Peer::Client, "c".into());
        }
        let blocked = {
            let q = q.clone();
            std::thread::spawn(move || q.received(Peer::Client, "last".into()))
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!blocked.is_finished());
        q.received(Peer::Server, "s".into());
        q.next(None);
        q.next(None);
        blocked.join().unwrap();
    }

    #[test]
    fn a_server_that_does_not_read_holds_back_only_the_client() {
        let q = Queues::default();
        while q.send_to_server("x".into()) {}
        q.received(Peer::Client, "c".into());
        q.received(Peer::Server, "s".into());
        assert_eq!(q.next(None), Event::Server("s".into()));
        let soon = Instant::now() + Duration::from_millis(20);
        assert_eq!(q.next(Some(soon)), Event::Deadline);
        // Client lines wait until the writer has drained below the soft limit.
        for _ in 0..MAX_LINES {
            q.outgoing();
        }
        let soon = Instant::now() + Duration::from_millis(20);
        assert_eq!(q.next(Some(soon)), Event::Deadline);
        q.outgoing();
        assert_eq!(q.next(None), Event::Client("c".into()));
    }

    #[test]
    fn a_dead_writer_stops_client_lines_but_not_server_lines() {
        let q = Queues::default();
        q.received(Peer::Client, "c".into());
        q.received(Peer::Server, "s".into());
        q.server_unwritable();
        assert!(!q.send_to_server("x".into()));
        assert_eq!(q.next(None), Event::ServerUnwritable);
        assert_eq!(q.next(None), Event::Server("s".into()));
        let soon = Instant::now() + Duration::from_millis(20);
        assert_eq!(q.next(Some(soon)), Event::Deadline);
    }

    #[test]
    fn failure_overtakes_queued_data() {
        let q = Queues::default();
        q.received(Peer::Client, "c".into());
        q.broken("bad");
        assert_eq!(q.next(None), Event::Broken("bad"));
    }

    #[test]
    fn one_line_of_the_byte_limit_fills_a_queue() {
        let q = Queues::default();
        q.received(Peer::Client, "c".repeat(MAX_BYTES));
        assert!(!q.lock().client.has_room());
        let soon = Instant::now() + Duration::from_secs(5);
        assert!(matches!(q.next(Some(soon)), Event::Client(_)));
        assert!(q.lock().client.has_room());
    }

    #[test]
    fn lines_to_the_server_are_dropped_past_twice_the_byte_limit() {
        let q = Queues::default();
        assert!(q.send_to_server("x".repeat(MAX_BYTES)));
        assert!(q.send_to_server("x".repeat(MAX_BYTES)));
        assert!(!q.send_to_server("x".into()));
    }

    #[test]
    fn a_closed_writer_queue_is_drained_before_it_ends() {
        let q = Queues::default();
        assert!(q.send_to_server("a".into()));
        assert!(q.send_to_server("b".into()));
        q.close_outgoing();
        // Drained on another thread, so that a drain that never ends fails.
        let (drained, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || drained.send([q.outgoing(), q.outgoing(), q.outgoing()]));
        let lines = result.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(lines, [Some("a".into()), Some("b".into()), None]);
    }

    #[test]
    fn no_batch_goes_on_after_a_failure() {
        let q = Queues::default();
        q.received(Peer::Client, "c".into());
        q.broken("bad");
        assert_eq!(q.try_next(), None);
    }
}
