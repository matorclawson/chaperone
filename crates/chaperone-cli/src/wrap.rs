//! `wrap-mcp`: run an MCP server as a child and stand between it and stdio.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chaperone_core::card::{Approval, APPROVAL_SECONDS};
use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Approver, Gate, Send};
use chaperone_core::receipt::{self, ReceiptWriter};
use chaperone_core::scrub;
use chaperone_core::sha256;

use crate::queue::{Event, Peer, Queues, MAX_BYTES};

const MAX_LINE: u64 = 16 * 1024 * 1024;
/// Most messages sharing one receipt sync. Only what is already waiting joins,
/// so a lone call is never held back.
const MAX_BATCH: usize = 32;
/// How long the server gets to answer and exit after the client leaves.
const GRACE: Duration = Duration::from_secs(5);

/// Longest server diagnostic line that is scrubbed and shown.
const MAX_LOG_LINE: u64 = 64 * 1024;

/// Reads bounded lines into a queue until the stream ends.
fn pump(from: impl Read + std::marker::Send + 'static, queues: Arc<Queues>, peer: Peer) {
    thread::spawn(move || {
        let mut from = BufReader::new(from);
        loop {
            let mut buf = Vec::new();
            match (&mut from).take(MAX_LINE).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) if n as u64 == MAX_LINE && buf.last() != Some(&b'\n') => {
                    return queues.broken("a message is larger than 16 MiB");
                }
                Ok(_) => {}
            }
            while matches!(buf.last(), Some(b'\n' | b'\r')) {
                buf.pop();
            }
            if buf.is_empty() {
                continue;
            }
            // Invalid UTF-8 becomes a line the gate rejects as JSON.
            queues.received(peer, String::from_utf8(buf).unwrap_or_default());
        }
        queues.ended(peer);
    });
}

/// Shows the server's stderr with secrets redacted, line by line. A private key
/// block and an over-long line are withheld whole.
fn scrub_log(from: impl Read + std::marker::Send + 'static) -> Receiver<()> {
    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        let mut from = BufReader::new(from);
        let (mut in_key, mut in_long) = (false, false);
        loop {
            let mut buf = Vec::new();
            match (&mut from).take(MAX_LOG_LINE).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let complete = buf.last() == Some(&b'\n');
            let long = !complete && buf.len() as u64 == MAX_LOG_LINE;
            if in_long || long {
                if !in_long {
                    eprintln!("chaperone: withheld an over-long server log line");
                }
                in_long = !complete;
                continue;
            }
            let line = String::from_utf8_lossy(&buf);
            let line = line.trim_end();
            if line.contains("-----BEGIN ") && line.contains("PRIVATE KEY") {
                in_key = true;
                eprintln!("[REDACTED:private-key]");
            }
            if in_key {
                in_key = !line.contains("-----END ");
                continue;
            }
            eprintln!("{}", scrub::redact(line));
        }
        let _ = done.send(());
    });
    finished
}

/// Syncs the receipts, then sends what was waiting on them. Nothing leaves if
/// the sync fails.
fn release<A: Approver>(
    gate: &mut Gate<A>,
    held: &mut Vec<Send>,
    queues: &Queues,
    stdout: &mut impl Write,
) -> Result<(), String> {
    gate.commit()?;
    for out in held.drain(..) {
        match out {
            Send::Server(line) => {
                if !queues.send_to_server(line) {
                    eprintln!("chaperone: cannot send to the server; dropped a message");
                }
            }
            Send::Client(line) => {
                writeln!(stdout, "{line}")
                    .and_then(|()| stdout.flush())
                    .map_err(|e| format!("cannot write to the client: {e}"))?;
            }
            Send::Log(line) => eprintln!("chaperone: {line}"),
        }
    }
    Ok(())
}

/// Asks on the controlling terminal; stdin and stdout belong to the protocol.
/// With no terminal, every answer is no.
#[derive(Default)]
pub(crate) struct Terminal {
    tty: Option<(File, Receiver<String>)>,
}

impl Terminal {
    fn open() -> Option<(File, Receiver<String>)> {
        let tty = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .ok()?;
        let input = BufReader::new(tty.try_clone().ok()?);
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for line in input.lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Some((tty, receive))
    }
}

impl Approver for Terminal {
    fn approve(&mut self, card: &Approval) -> bool {
        if self.tty.is_none() {
            self.tty = Self::open();
        }
        let Some((tty, answers)) = &mut self.tty else {
            eprintln!("chaperone: no terminal to ask for approval; denied");
            return false;
        };
        // Anything typed before the question is not an answer to it.
        while answers.try_recv().is_ok() {}
        if tty.write_all(card.terminal().as_bytes()).is_err() {
            return false;
        }
        match answers.recv_timeout(Duration::from_secs(APPROVAL_SECONDS)) {
            Ok(answer) => answer.trim() == "yes",
            Err(_) => {
                let _ = tty.write_all(b"\nchaperone: no answer; denied\n");
                false
            }
        }
    }
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| "HOME is not set".into())
}

pub(crate) fn default_policy() -> Result<PathBuf, String> {
    let dir = if cfg!(target_os = "macos") {
        "Library/Application Support/ac.zeo/chaperone"
    } else {
        ".config/chaperone"
    };
    Ok(home()?.join(dir).join("chaperone.yaml"))
}

fn state_dir() -> Result<PathBuf, String> {
    let dir = home()?.join(if cfg!(target_os = "macos") {
        "Library/Logs/ac.zeo/chaperone"
    } else {
        ".local/state/chaperone"
    });
    receipt::create_dir_durably(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// Where the caps of one policy are counted across processes.
pub(crate) fn shared_caps(policy: &Path) -> Result<PathBuf, String> {
    let policy = policy
        .canonicalize()
        .map_err(|e| format!("{}: {e}", policy.display()))?;
    let name = sha256::hex(policy.as_os_str().as_encoded_bytes());
    Ok(state_dir()?.join(format!("caps-{name}")))
}

/// One log per run: a log has one writer at a time.
pub(crate) fn default_receipts() -> Result<PathBuf, String> {
    let dir = state_dir()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock is before 1970")?;
    Ok(dir.join(format!(
        "receipts-{}-{}.jsonl",
        now.as_secs(),
        std::process::id()
    )))
}

pub fn run(args: &[&str], usage: &str) -> Result<(), String> {
    let mut policy = None;
    let mut receipts = None;
    let (mut pass_stderr, mut pass_media, mut v2) = (false, false, false);
    let mut share_caps = false;
    let mut rest = args;
    let command = loop {
        match rest {
            ["--policy", path, more @ ..] if policy.is_none() => {
                policy = Some(PathBuf::from(path));
                rest = more;
            }
            ["--receipts", path, more @ ..] if receipts.is_none() => {
                receipts = Some(PathBuf::from(path));
                rest = more;
            }
            ["--share-caps", more @ ..] => {
                share_caps = true;
                rest = more;
            }
            ["--receipts-v2", more @ ..] => {
                v2 = true;
                rest = more;
            }
            ["--pass-server-stderr", more @ ..] => {
                pass_stderr = true;
                rest = more;
            }
            ["--pass-media", more @ ..] => {
                pass_media = true;
                rest = more;
            }
            ["--", command @ ..] if !command.is_empty() => break command,
            _ => return Err(usage.to_string()),
        }
    };

    // Both must be sound before the server is started at all.
    let policy = match policy {
        Some(path) => path,
        None => default_policy()?,
    };
    let caps_file = share_caps.then(|| shared_caps(&policy)).transpose()?;
    let policy = Policy::load(&policy).map_err(|e| e.to_string())?;
    let receipts = match receipts {
        Some(path) => path,
        None => default_receipts()?,
    };
    let writer = if v2 {
        ReceiptWriter::open_v2(&receipts)
    } else {
        ReceiptWriter::open(&receipts)
    };
    let writer = writer.map_err(|e| e.to_string())?;
    eprintln!("chaperone: receipts in {}", receipts.display());

    let mut child = Command::new(command[0])
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if pass_stderr {
            Stdio::inherit()
        } else {
            Stdio::piped()
        })
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", command[0]))?;
    let (mut child_in, child_out) = child
        .stdin
        .take()
        .zip(child.stdout.take())
        .ok_or("server pipes are missing")?;
    let log_done = child.stderr.take().map(scrub_log);

    let queues = Arc::new(Queues::default());
    pump(std::io::stdin(), queues.clone(), Peer::Client);
    pump(child_out, queues.clone(), Peer::Server);
    // A separate writer, so a busy server cannot stall reading its own output.
    let writing = queues.clone();
    let (written, all_written) = mpsc::channel();
    thread::spawn(move || {
        let mut ok = true;
        while let Some(line) = writing.outgoing() {
            if writeln!(child_in, "{line}").is_err() {
                writing.server_unwritable();
                ok = false;
                break;
            }
        }
        // Closes the server's stdin, then reports whether all of it went out.
        drop(child_in);
        let _ = written.send(ok);
    });

    let mut gate = Gate::new(policy, writer, Terminal::default()).group_commit();
    if pass_media {
        gate = gate.pass_media();
    }
    if let Some(file) = caps_file {
        gate = gate.shared_caps(file);
    }
    let mut deadline: Option<Instant> = None;
    let mut failure = None;
    let mut unwritable = false;
    let mut stdout = std::io::stdout().lock();

    loop {
        if deadline.is_some() && gate.waiting() == 0 {
            if unwritable {
                break;
            }
            queues.close_outgoing();
        }
        let mut next = match queues.next(deadline) {
            line @ (Event::Client(_) | Event::Server(_)) => Some(line),
            other => {
                match other {
                    Event::ClientEnd => {
                        deadline = Some(Instant::now() + GRACE);
                        continue;
                    }
                    Event::ServerUnwritable => {
                        // Give answers to what was already written a chance to arrive.
                        unwritable = true;
                        deadline.get_or_insert_with(|| Instant::now() + GRACE);
                        continue;
                    }
                    Event::Broken(why) => {
                        failure = Some(why.to_string());
                        break;
                    }
                    Event::ServerEnd => {
                        if deadline.is_none() || gate.waiting() > 0 {
                            failure = Some(match gate.unanswered().join(", ") {
                                calls if calls.is_empty() => "the server ended early".to_string(),
                                calls => format!("the server ended early, leaving: {calls}"),
                            });
                        }
                        break;
                    }
                    Event::Deadline => {
                        // The grace period ran out. A server that merely ignores the
                        // closed stdin is fine; an unanswered request is not.
                        if gate.waiting() > 0 {
                            failure = Some(format!(
                                "the server did not answer in time: {}",
                                gate.unanswered().join(", ")
                            ));
                        }
                        break;
                    }
                    Event::Client(_) | Event::Server(_) => {}
                }
                None
            }
        };
        let mut held = Vec::new();
        let mut batched = 0;
        let mut bytes = 0;
        let mut sent = Ok(());
        while let Some(event) = next.take() {
            let before;
            match event {
                Event::Client(line) => {
                    if gate.will_ask(&line) {
                        sent = release(&mut gate, &mut held, &queues, &mut stdout);
                        if sent.is_err() {
                            break;
                        }
                    }
                    before = held.len();
                    held.extend(gate.from_client(&line));
                }
                Event::Server(line) => {
                    before = held.len();
                    held.extend(gate.from_server(&line));
                }
                _ => before = held.len(),
            }
            // What will be sent, which can be larger than what arrived.
            bytes += held[before..]
                .iter()
                .map(|out| match out {
                    Send::Server(line) | Send::Client(line) | Send::Log(line) => line.len(),
                })
                .sum::<usize>();
            batched += 1;
            // The size limit keeps what is held within what the server's
            // queue accepts on release.
            if batched < MAX_BATCH && bytes < MAX_BYTES {
                next = queues.try_next();
            }
        }
        if let Err(why) = sent.and_then(|()| release(&mut gate, &mut held, &queues, &mut stdout)) {
            failure = Some(why);
            break;
        }
    }

    if unwritable {
        failure = Some(match gate.unanswered().join(", ") {
            calls if calls.is_empty() => "cannot write to the server".to_string(),
            calls => format!("cannot write to the server, leaving: {calls}"),
        });
    }

    // Let queued lines reach the server, and know whether they did, before
    // stopping it.
    queues.close_outgoing();
    if all_written.recv_timeout(GRACE) != Ok(true) && failure.is_none() {
        failure = Some("queued messages were not delivered to the server".to_string());
    }

    // No answer can reach a call still waiting now.
    if let Err(why) = gate.abandon() {
        failure.get_or_insert(why);
    }

    // The server is our own child; do not leave it running.
    let until = Instant::now() + Duration::from_secs(1);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
    if matches!(child.try_wait(), Ok(None)) {
        let _ = child.kill();
    }
    let _ = child.wait();
    // Bounded: something the server started may still hold its stderr.
    if let Some(done) = log_done {
        let _ = done.recv_timeout(Duration::from_millis(500));
    }
    failure.map_or(Ok(()), Err)
}
