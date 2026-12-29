//! `gate`: the policy gate for a host that runs its own tools. The host is
//! both ends of `wrap-mcp`: it writes a `tools/call` request and reads either
//! that request back, which means run it, or the reply that stands instead.
//! After running it writes the response and reads what may be shown.

use std::io::{BufRead, Read, Write};
use std::path::PathBuf;

use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Gate, Send};
use chaperone_core::receipt::ReceiptWriter;
use chaperone_core::value::Json;

use crate::paths::{default_policy, shared_caps};
use crate::wrap::{default_receipts, Terminal};

const MAX_LINE: u64 = 16 * 1024 * 1024;

pub fn run(args: &[&str], usage: &str) -> Result<(), String> {
    let mut policy = None;
    let mut receipts = None;
    let mut v2 = false;
    let mut rest = args;
    loop {
        match rest {
            ["--policy", path, more @ ..] if policy.is_none() => {
                policy = Some(PathBuf::from(path));
                rest = more;
            }
            ["--receipts", path, more @ ..] if receipts.is_none() => {
                receipts = Some(PathBuf::from(path));
                rest = more;
            }
            ["--receipts-v2", more @ ..] if !v2 => {
                v2 = true;
                rest = more;
            }
            [] => break,
            _ => return Err(usage.to_string()),
        }
    }
    let policy = match policy {
        Some(path) => path,
        None => default_policy()?,
    };
    // A host starts a gate for each of its runs, so the caps are counted on disk.
    let caps_file = shared_caps(&policy)?;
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
    let mut gate = Gate::new(policy, writer, Terminal::default()).shared_caps(caps_file);

    let served = serve(&mut gate);
    // No answer can reach a call still waiting now.
    let abandoned = gate.abandon();
    served.and(abandoned)
}

/// Answers the host until it closes its end.
fn serve(gate: &mut Gate<Terminal>) -> Result<(), String> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut input)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(());
        }
        if read as u64 > MAX_LINE {
            return Err("a message is larger than 16 MiB".into());
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| "a message is not UTF-8")?
            .trim_end();
        let asks = Json::parse(text).is_some_and(|m| m.get("method").is_some());
        let sends = if asks {
            gate.from_client(text)
        } else {
            gate.from_server(text)
        };
        let mut answered = false;
        for send in sends {
            match send {
                Send::Server(out) | Send::Client(out) => {
                    writeln!(output, "{out}")
                        .and_then(|()| output.flush())
                        .map_err(|e| format!("cannot write to the host: {e}"))?;
                    answered = true;
                }
                Send::Log(out) => eprintln!("chaperone: {out}"),
            }
        }
        // The host waits for one line; ending is better than leaving it there.
        if !answered {
            return Err("a message could not be answered".into());
        }
    }
}
