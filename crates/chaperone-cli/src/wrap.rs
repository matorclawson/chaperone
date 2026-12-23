//! `wrap-mcp`: run an MCP server as a child and stand between it and stdio.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chaperone_core::card::{Approval, APPROVAL_SECONDS};
use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Approver, Gate, Send};
use chaperone_core::receipt::ReceiptWriter;

const MAX_LINE: u64 = 16 * 1024 * 1024;
/// How long the server gets to answer and exit after the client leaves.
const GRACE: Duration = Duration::from_secs(5);

enum Line {
    Client(String),
    Server(String),
    ClientEnd,
    ServerEnd,
    Broken(&'static str),
}

/// Reads bounded lines into the channel until the stream ends.
fn pump(
    from: impl Read + std::marker::Send + 'static,
    to: Sender<Line>,
    wrap: fn(String) -> Line,
    end: Line,
) {
    thread::spawn(move || {
        let mut from = BufReader::new(from);
        loop {
            let mut buf = Vec::new();
            match (&mut from).take(MAX_LINE).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) if n as u64 == MAX_LINE && buf.last() != Some(&b'\n') => {
                    let _ = to.send(Line::Broken("a message is larger than 16 MiB"));
                    return;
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
            let line = String::from_utf8(buf).unwrap_or_default();
            if to.send(wrap(line)).is_err() {
                return;
            }
        }
        let _ = to.send(end);
    });
}

/// Asks on the controlling terminal; stdin and stdout belong to the protocol.
/// With no terminal, every answer is no.
#[derive(Default)]
struct Terminal {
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

fn default_policy() -> Result<PathBuf, String> {
    let dir = if cfg!(target_os = "macos") {
        "Library/Application Support/ac.zeo/chaperone"
    } else {
        ".config/chaperone"
    };
    Ok(home()?.join(dir).join("chaperone.yaml"))
}

/// One log per run: a log has one writer at a time.
fn default_receipts() -> Result<PathBuf, String> {
    let dir = home()?.join(if cfg!(target_os = "macos") {
        "Library/Logs/ac.zeo/chaperone"
    } else {
        ".local/state/chaperone"
    });
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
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
            ["--", command @ ..] if !command.is_empty() => break command,
            _ => return Err(usage.to_string()),
        }
    };

    // Both must be sound before the server is started at all.
    let policy = match policy {
        Some(path) => path,
        None => default_policy()?,
    };
    let policy = Policy::load(&policy).map_err(|e| e.to_string())?;
    let receipts = match receipts {
        Some(path) => path,
        None => default_receipts()?,
    };
    let writer = ReceiptWriter::open(&receipts).map_err(|e| e.to_string())?;
    eprintln!("chaperone: receipts in {}", receipts.display());

    let mut child = Command::new(command[0])
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", command[0]))?;
    let (mut child_in, child_out) = child
        .stdin
        .take()
        .zip(child.stdout.take())
        .ok_or("server pipes are missing")?;

    let (send, lines) = mpsc::channel();
    pump(
        std::io::stdin(),
        send.clone(),
        Line::Client,
        Line::ClientEnd,
    );
    pump(child_out, send, Line::Server, Line::ServerEnd);
    // A separate writer, so a busy server cannot stall reading its own output.
    let (to_server, outgoing) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in outgoing {
            if writeln!(child_in, "{line}").is_err() {
                break;
            }
        }
    });

    let mut gate = Gate::new(policy, writer, Terminal::default());
    let mut to_server = Some(to_server);
    let mut deadline: Option<Instant> = None;
    let mut failure = None;
    let mut stdout = std::io::stdout().lock();

    loop {
        if deadline.is_some() && gate.waiting() == 0 {
            to_server = None; // closes the server's stdin
        }
        let next = match deadline {
            None => lines.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => lines.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        let sends = match next {
            Ok(Line::Client(line)) => gate.from_client(&line),
            Ok(Line::Server(line)) => gate.from_server(&line),
            Ok(Line::ClientEnd) => {
                deadline = Some(Instant::now() + GRACE);
                continue;
            }
            Ok(Line::Broken(why)) => {
                failure = Some(why.to_string());
                break;
            }
            Ok(Line::ServerEnd) => {
                if deadline.is_none() || gate.waiting() > 0 {
                    failure = Some(match gate.unanswered().join(", ") {
                        calls if calls.is_empty() => "the server ended early".to_string(),
                        calls => format!("the server ended early, leaving: {calls}"),
                    });
                }
                break;
            }
            Err(_) => {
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
        };
        for out in sends {
            match out {
                Send::Server(line) => {
                    if let Some(s) = &to_server {
                        let _ = s.send(line);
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
    }

    // The server is our own child; do not leave it running.
    drop(to_server);
    let until = Instant::now() + Duration::from_secs(1);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
    if matches!(child.try_wait(), Ok(None)) {
        let _ = child.kill();
    }
    let _ = child.wait();
    failure.map_or(Ok(()), Err)
}
