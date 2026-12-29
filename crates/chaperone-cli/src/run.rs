//! `run`: one command under the gate. It is presented to the gate as a single
//! tool call whose arguments are the command line, so policy, approval,
//! redaction and receipts are those of `wrap-mcp`.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Gate, Send};
use chaperone_core::receipt::ReceiptWriter;
use chaperone_core::scrub::{self, TRUNCATION_MARKER};
use chaperone_core::value::Json;

use crate::paths::{default_policy, shared_caps};
use crate::wrap::{default_receipts, Terminal};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Most kept from each of the command's output streams.
const MAX_CAPTURE: usize = 8 * 1024 * 1024;
const REFUSED: u8 = 126;
const TIMED_OUT: u8 = 124;

/// Reads a stream to its end, keeping it only if it fits.
fn capture(mut from: impl Read + std::marker::Send + 'static) -> Receiver<String> {
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut over = false;
        let mut chunk = [0; 8192];
        loop {
            match from.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) if !over && kept.len() + n <= MAX_CAPTURE => {
                    kept.extend_from_slice(&chunk[..n]);
                }
                // A cut could split a secret past recognition, so keep none.
                Ok(_) => over = true,
            }
        }
        let text = if over {
            "[chaperone: output over 8 MiB withheld]\n".to_string()
        } else {
            String::from_utf8_lossy(&kept).into_owned()
        };
        let _ = done.send(text);
    });
    result
}

struct Ran {
    stdout: String,
    stderr: String,
    code: u8,
    /// Set when this is not a result of the command: whether it had started.
    no_result: Option<bool>,
}

fn execute(command: &[&str], timeout: Duration) -> Ran {
    let failed = |stderr: String, code, started| Ran {
        stdout: String::new(),
        stderr,
        code,
        no_result: Some(started),
    };
    let child = Command::new(command[0])
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) => return failed(format!("cannot start {}: {e}\n", command[0]), 127, false),
    };
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return failed("command pipes are missing\n".into(), 127, true);
    };
    let (out, err) = (capture(out), capture(err));
    let deadline = Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(Instant::now());
    // Both streams close when the command and whatever it started are done.
    let stdout = out.recv_timeout(left());
    let stderr = err.recv_timeout(left());
    let status = loop {
        match child.try_wait() {
            Ok(None) if !left().is_zero() => thread::sleep(Duration::from_millis(5)),
            Ok(status) => break status,
            Err(_) => break None,
        }
    };
    let (Ok(stdout), Ok(stderr), Some(status)) = (stdout, stderr, status) else {
        let _ = child.kill();
        let _ = child.wait();
        return failed(
            format!("timed out after {}s\n", timeout.as_secs()),
            TIMED_OUT,
            true,
        );
    };
    Ran {
        stdout,
        stderr,
        // A command ended by a signal has no exit code.
        code: status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .unwrap_or(1),
        // Ended by a signal: how far it got is unknown.
        no_result: status.code().is_none().then_some(true),
    }
}

fn text(content: &str) -> Json {
    Json::object([("type", Json::str("text")), ("text", Json::str(content))])
}

fn result(stdout: &str, stderr: &str, failed: bool) -> Json {
    Json::object([
        ("content", Json::Array(vec![text(stdout), text(stderr)])),
        ("isError", Json::Bool(failed)),
    ])
}

/// Whether cutting `stream` to `max` bytes leaves some of its own text, and
/// not just the truncation marker or a piece of it.
fn keeps_text(stream: &str, max: usize) -> bool {
    let full = scrub::redact(stream);
    full.len() <= max
        || full
            .chars()
            .next()
            .is_some_and(|c| c.len_utf8() + TRUNCATION_MARKER.len() <= max)
}

/// The command's result, redacted and then cut so that both streams together
/// fit under the output ceiling. The gate can then pass it on as two blocks.
/// A stream that needs less than half the room leaves the rest to the other.
/// The flag says whether each stream that had any text still has some of it.
fn fitted(ran: &Ran, max: usize) -> (Json, bool) {
    let failed = ran.code != 0;
    let (out, err) = (scrub::redact(&ran.stdout), scrub::redact(&ran.stderr));
    let mut room = max.saturating_sub(result("", "", failed).encode().len());
    let mut body = result(&out, &err, failed);
    let mut survived = true;
    loop {
        let over = body.encode().len().saturating_sub(max);
        if over == 0 {
            return (body, survived);
        }
        let for_err = err
            .len()
            .min((room / 2).max(room.saturating_sub(out.len())));
        // Redacted once more, as the gate will, so that the size is the same.
        let cut = |stream: &str, to| scrub::redact(&scrub::scrub(stream, to));
        let (cut_out, cut_err) = (cut(&out, room - for_err), cut(&err, for_err));
        survived = keeps_text(&out, room - for_err) && keeps_text(&err, for_err);
        body = result(&cut_out, &cut_err, failed);
        if room == 0 {
            // The ceiling is too small for both blocks; the gate will apply its fallback.
            return (body, survived);
        }
        // Escaping adds bytes, so shrink by what is over.
        room = room.saturating_sub(body.encode().len().saturating_sub(max));
    }
}

/// The text blocks of the gate's reply, and whether it reports a failure.
fn blocks(sends: &[Send]) -> (Vec<String>, bool) {
    let mut texts = Vec::new();
    let mut failed = false;
    for send in sends {
        let Send::Client(line) = send else { continue };
        let Some(reply) = Json::parse(line) else {
            continue;
        };
        if let Some(message) = reply
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Json::as_str)
        {
            texts.push(message.to_string());
            failed = true;
        }
        let Some(result) = reply.get("result") else {
            continue;
        };
        failed |= result.get("isError") == Some(&Json::Bool(true));
        if let Some(Json::Array(content)) = result.get("content") {
            texts.extend(
                content
                    .iter()
                    .filter_map(|block| block.get("text").and_then(Json::as_str))
                    .map(str::to_string),
            );
        }
    }
    (texts, failed)
}

/// What goes to stdout and to stderr after a command ran. Two blocks are its
/// two streams. Anything else is the gate speaking in place of the output.
fn route(texts: &[String]) -> (&str, String) {
    match texts {
        [stdout, stderr] => (stdout, stderr.clone()),
        other => ("", other.iter().map(|m| format!("{m}\n")).collect()),
    }
}

fn show(to: &mut impl Write, content: &str) -> Result<(), String> {
    to.write_all(content.as_bytes())
        .and_then(|()| to.flush())
        .map_err(|e| format!("cannot write output: {e}"))
}

pub fn run(args: &[&str], usage: &str) -> Result<ExitCode, String> {
    let mut policy = None;
    let mut receipts = None;
    let mut v2 = false;
    let mut tool = None;
    let mut timeout = None;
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
            ["--receipts-v2", more @ ..] if !v2 => {
                v2 = true;
                rest = more;
            }
            ["--tool", name, more @ ..] if tool.is_none() => {
                tool = Some(*name);
                rest = more;
            }
            ["--timeout", seconds, more @ ..] if timeout.is_none() => {
                let seconds = seconds.parse().ok().filter(|s| (1..=86_400).contains(s));
                timeout = Some(Duration::from_secs(seconds.ok_or(usage)?));
                rest = more;
            }
            ["--", command @ ..] if !command.is_empty() => break command,
            _ => return Err(usage.to_string()),
        }
    };
    let tool = tool.ok_or(usage)?;

    // Both must be sound before anything is run.
    let policy = match policy {
        Some(path) => path,
        None => default_policy()?,
    };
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
    let max_output = policy.for_tool(tool).max_output_bytes;
    let mut gate = Gate::new(policy, writer, Terminal::default()).shared_caps(caps_file);

    let argv = Json::Array(command.iter().map(|a| Json::str(*a)).collect());
    let request = Json::object([
        ("jsonrpc", Json::str("2.0")),
        ("id", Json::Number("1".into())),
        ("method", Json::str("tools/call")),
        (
            "params",
            Json::object([
                ("name", Json::str(tool)),
                ("arguments", Json::object([("argv", argv)])),
            ]),
        ),
    ]);
    let sends = gate.from_client(&request.encode());
    let allowed = sends.iter().any(|s| matches!(s, Send::Server(_)));

    // Whether the command's own text made it under the ceiling.
    let mut survived = true;
    let (sends, code) = if allowed {
        let ran = execute(command, timeout.unwrap_or(DEFAULT_TIMEOUT));
        let (body, kept) = fitted(&ran, max_output);
        survived = kept;
        if let Some(started) = ran.no_result {
            gate.no_result(started);
        }
        let response = Json::object([
            ("jsonrpc", Json::str("2.0")),
            ("id", Json::Number("1".into())),
            ("result", body),
        ]);
        (gate.from_server(&response.encode()), ran.code)
    } else {
        (sends, REFUSED)
    };

    let (texts, failed) = blocks(&sends);
    if allowed {
        // Both blocks, each still holding some of what the command wrote.
        let delivered = texts.len() == 2 && survived;
        let (stdout, stderr) = if delivered || failed {
            route(&texts)
        } else {
            (
                "",
                "chaperone: could not deliver both command output streams\n".into(),
            )
        };
        show(&mut std::io::stdout(), stdout)?;
        show(&mut std::io::stderr(), &stderr)?;
        // A successful command can still fail to deliver its output.
        let code = if code == 0 && (failed || !delivered) {
            1
        } else {
            code
        };
        return Ok(ExitCode::from(code));
    }
    for message in &texts {
        eprintln!("{message}");
    }
    // A dry run is answered without running and is not a failure.
    Ok(ExitCode::from(if failed { code } else { 0 }))
}

#[cfg(test)]
mod tests {
    use super::{blocks, route, Send};

    #[test]
    fn a_receipt_failure_reply_goes_to_stderr() {
        let response = concat!(
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":["#,
            r#"{"type":"text","text":"chaperone: the call ran, but could not write the receipt"}"#,
            r#"],"isError":true}}"#,
        );
        let (texts, failed) = blocks(&[Send::Client(response.into())]);
        assert!(failed);
        let (stdout, stderr) = route(&texts);
        assert!(stdout.is_empty() && stderr.contains("receipt"), "{stderr}");
    }
}
