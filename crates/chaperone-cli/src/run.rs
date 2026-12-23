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
use chaperone_core::value::Json;

use crate::wrap::{default_policy, default_receipts, Terminal};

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
}

fn execute(command: &[&str], timeout: Duration) -> Ran {
    let failed = |stderr: String, code| Ran {
        stdout: String::new(),
        stderr,
        code,
    };
    let child = Command::new(command[0])
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) => return failed(format!("cannot start {}: {e}\n", command[0]), 127),
    };
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return failed("command pipes are missing\n".into(), 127);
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
    }
}

fn text(content: &str) -> Json {
    Json::object([("type", Json::str("text")), ("text", Json::str(content))])
}

/// The text blocks of the gate's reply, whether it reports a failure, and
/// whether it is the gate's own message rather than the command's output.
fn blocks(sends: &[Send]) -> (Vec<String>, bool, bool) {
    let mut texts = Vec::new();
    let mut failed = false;
    let mut own = false;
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
            own = true;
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
    // The other message of its own that the gate sends after a call ran.
    own |= failed
        && matches!(texts.as_slice(), [only] if only.starts_with("chaperone: the call ran, but "));
    (texts, failed, own)
}

fn show(to: &mut impl Write, content: &str) -> Result<(), String> {
    to.write_all(content.as_bytes())
        .and_then(|()| to.flush())
        .map_err(|e| format!("cannot write output: {e}"))
}

pub fn run(args: &[&str], usage: &str) -> Result<ExitCode, String> {
    let mut policy = None;
    let mut receipts = None;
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
    let policy = Policy::load(&policy).map_err(|e| e.to_string())?;
    let receipts = match receipts {
        Some(path) => path,
        None => default_receipts()?,
    };
    let writer = ReceiptWriter::open(&receipts).map_err(|e| e.to_string())?;
    eprintln!("chaperone: receipts in {}", receipts.display());
    let mut gate = Gate::new(policy, writer, Terminal::default());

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

    let (sends, code) = if allowed {
        let ran = execute(command, timeout.unwrap_or(DEFAULT_TIMEOUT));
        let response = Json::object([
            ("jsonrpc", Json::str("2.0")),
            ("id", Json::Number("1".into())),
            (
                "result",
                Json::object([
                    (
                        "content",
                        Json::Array(vec![text(&ran.stdout), text(&ran.stderr)]),
                    ),
                    ("isError", Json::Bool(ran.code != 0)),
                ]),
            ),
        ]);
        (gate.from_server(&response.encode()), ran.code)
    } else {
        (sends, REFUSED)
    };

    let (texts, failed, own) = blocks(&sends);
    if allowed {
        match texts.as_slice() {
            // Truncated output is also one block, so ask whose it is.
            [message] if own => show(&mut std::io::stderr(), message)?,
            [stdout, rest @ ..] => {
                show(&mut std::io::stdout(), stdout)?;
                if let Some(stderr) = rest.first() {
                    show(&mut std::io::stderr(), stderr)?;
                }
            }
            [] => {}
        }
        // The gate can fail a call that the command itself completed.
        let code = if failed && code == 0 { 1 } else { code };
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
    use super::{blocks, Send};

    #[test]
    fn receipt_write_failure_is_a_gate_diagnostic() {
        let response = concat!(
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":["#,
            r#"{"type":"text","text":"chaperone: the call ran, but could not write the receipt"}"#,
            r#"],"isError":true}}"#,
        );
        let (_, failed, own) = blocks(&[Send::Client(response.into())]);
        assert!(failed);
        assert!(own);
    }
}
