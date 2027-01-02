//! End-to-end tests with local MCP server fixtures.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Starts one process at a time. macOS makes a pipe and marks it close-on-exec
/// in two steps, so a process started in between by a test running alongside
/// inherits it, and then the pipe's reader does not see it end. Every process
/// here must be started this way.
trait Start {
    fn start(&mut self) -> Child;
}

impl Start for Command {
    fn start(&mut self) -> Child {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
        self.spawn().unwrap()
    }
}

const SERVER: &str = r#"
while IFS= read -r line; do
  case $line in
    *'"name":"echo"'*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"token=abc123"}]}}' ;;
    *) echo "server saw: $line" >&2 ;;
  esac
done
"#;

#[test]
fn proxies_a_server_process() {
    let dir = std::env::temp_dir().join(format!("chaperone-{}-wrap", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let policy = dir.join("chaperone.yaml");
    let receipts = dir.join("receipts.jsonl");
    let _ = std::fs::remove_file(&receipts);
    std::fs::write(
        &policy,
        "version: 1\ntools:\n  echo:\n    mode: allow-write\n",
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["wrap-mcp", "--policy"])
        .arg(&policy)
        .arg("--receipts")
        .arg(&receipts)
        .args(["--", "/bin/sh", "-c", SERVER])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .start();
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"echo"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"rm"}}"#,
        "\n",
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();

    assert!(out.status.success(), "{stderr}");
    assert!(stdout.contains("token=[REDACTED:secret]"), "{stdout}");
    assert!(stdout.contains("policy denies `rm`"), "{stdout}");
    assert!(
        !stderr.contains(r#""name":"rm""#),
        "denied call reached the server"
    );
    assert_eq!(chaperone_core::receipt::verify(&receipts).unwrap().count, 3);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_unanswered_call_is_a_failure() {
    // One server stays silent and alive, the other exits without answering.
    for (name, server, why) in [
        (
            "silent",
            "cat >/dev/null; exec sleep 30",
            "did not answer in time",
        ),
        ("gone", "read -r line", "ended early"),
    ] {
        let dir = std::env::temp_dir().join(format!("chaperone-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let policy = dir.join("chaperone.yaml");
        let receipts = dir.join("receipts.jsonl");
        let _ = std::fs::remove_file(&receipts);
        std::fs::write(
            &policy,
            "version: 1\ntools:\n  report:\n    mode: allow-write\n",
        )
        .unwrap();

        let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(["wrap-mcp", "--policy"])
            .arg(&policy)
            .arg("--receipts")
            .arg(&receipts)
            .args(["--", "/bin/sh", "-c", server])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .start();
        let call = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"report"}}"#;
        writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();

        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(stderr.contains(why), "{name}: {stderr}");
        assert!(
            stderr.contains("tools/call `report` (id 7)"),
            "{name}: {stderr}"
        );
        assert_eq!(chaperone_core::receipt::verify(&receipts).unwrap().count, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn server_stderr_is_scrubbed_unless_passed() {
    let server = "echo 'password=hunter2' >&2; cat >/dev/null";
    for (pass, name) in [(false, "scrubbed"), (true, "raw")] {
        let dir = std::env::temp_dir().join(format!("chaperone-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let policy = dir.join("chaperone.yaml");
        std::fs::write(&policy, "version: 1\n").unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_chaperone"));
        command.args(["wrap-mcp", "--policy"]).arg(&policy);
        command.arg("--receipts").arg(dir.join("receipts.jsonl"));
        if pass {
            command.arg("--pass-server-stderr");
        }
        let out = command
            .args(["--", "/bin/sh", "-c", server])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .start()
            .wait_with_output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        assert_eq!(stderr.contains("hunter2"), pass, "{stderr}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn a_server_that_stops_accepting_input_ends_the_session() {
    let dir = std::env::temp_dir().join(format!("chaperone-{}-epipe", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let policy = dir.join("chaperone.yaml");
    std::fs::write(
        &policy,
        "version: 1\ntools:\n  report:\n    mode: allow-write\n",
    )
    .unwrap();
    // Closes its stdin, says so, and stays alive with stdout open.
    let server = r#"exec 0<&-; echo '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'; exec sleep 30"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["wrap-mcp", "--policy"])
        .arg(&policy)
        .arg("--receipts")
        .arg(dir.join("receipts.jsonl"))
        .args(["--", "/bin/sh", "-c", server])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .start();
    let mut ready = String::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    stdout.read_line(&mut ready).unwrap();

    // The client keeps its end open throughout.
    let mut stdin = child.stdin.take().unwrap();
    let call = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"report"}}"#;
    writeln!(stdin, "{call}").unwrap();
    let limit = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() && Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(50));
    }
    let exited = child.try_wait().unwrap().is_some();
    if !exited {
        child.kill().unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(exited, "still running: {stderr}");
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("cannot write to the server"), "{stderr}");
    assert!(stderr.contains("tools/call `report` (id 7)"), "{stderr}");
    drop(stdin);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn queued_lines_are_delivered_or_the_exit_says_so() {
    // Both servers close stdout first and only later deal with their stdin,
    // while a notification too big for the pipe is still being written. They
    // first wait for the client to have sent it and closed: a server that ends
    // before that has ended early.
    for (name, server, delivered) in [
        (
            "reads-late",
            r#"while [ ! -e "$1" ]; do sleep 0.1; done; sleep 1; exec 1>&-; sleep 2; cat > "$0""#,
            true,
        ),
        (
            "never-reads",
            r#"while [ ! -e "$1" ]; do sleep 0.1; done; sleep 1; exec 1>&-; sleep 1"#,
            false,
        ),
    ] {
        let dir = std::env::temp_dir().join(format!("chaperone-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let policy = dir.join("chaperone.yaml");
        let seen = dir.join("seen");
        let sent = dir.join("sent");
        let _ = std::fs::remove_file(&sent);
        std::fs::write(&policy, "version: 1\n").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(["wrap-mcp", "--policy"])
            .arg(&policy)
            .arg("--receipts")
            .arg(dir.join("receipts.jsonl"))
            .args(["--", "/bin/sh", "-c", server])
            .arg(&seen)
            .arg(&sent)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .start();
        let big = "x".repeat(1024 * 1024);
        let note = format!(
            r#"{{"jsonrpc":"2.0","method":"notifications/progress","params":{{"m":"{big}"}}}}"#
        );
        writeln!(child.stdin.take().unwrap(), "{note}").unwrap();
        std::fs::write(&sent, "").unwrap();
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        if delivered {
            assert!(out.status.success(), "{stderr}");
            let got = std::fs::read(&seen).unwrap_or_default();
            assert!(got.len() > big.len(), "{name}: {} bytes arrived", got.len());
        } else {
            assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
            assert!(stderr.contains("not delivered"), "{stderr}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn many_waiting_calls_all_get_both_receipts() {
    const CALLS: usize = 200;
    let dir = std::env::temp_dir().join(format!("chaperone-{}-group", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let policy = dir.join("chaperone.yaml");
    let receipts = dir.join("receipts.jsonl");
    let _ = std::fs::remove_file(&receipts);
    std::fs::write(
        &policy,
        "version: 1\nlimits:\n  max_calls: 1000\ntools:\n  echo:\n    mode: allow-write\n",
    )
    .unwrap();
    let server = r#"while IFS= read -r line; do id=${line#*'"id":'}; printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "${id%%,*}"; done"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["wrap-mcp", "--policy"])
        .arg(&policy)
        .arg("--receipts")
        .arg(&receipts)
        .args(["--", "/bin/sh", "-c", server])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .start();
    let input: String = (0..CALLS)
        .map(|i| {
            format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{i},\"method\":\"tools/call\",\"params\":{{\"name\":\"echo\",\"arguments\":{{\"n\":{i}}}}}}}\n"
            )
        })
        .collect();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().lines().count(),
        CALLS
    );
    assert_eq!(
        chaperone_core::receipt::verify(&receipts).unwrap().count,
        2 * CALLS as u64
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_batch_of_large_calls_drops_nothing() {
    large_calls_all_arrive("large", &"a ".repeat(1024 * 1024));
}

/// Each two-byte `\\b` is forwarded as the six-byte `\\u0008`.
#[test]
fn a_batch_of_calls_that_grow_when_forwarded_drops_nothing() {
    large_calls_all_arrive("grow", &"\\b".repeat(1024 * 1024));
}

fn large_calls_all_arrive(name: &str, filler: &str) {
    const CALLS: usize = 24;
    let dir = std::env::temp_dir().join(format!("chaperone-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let policy = dir.join("chaperone.yaml");
    let receipts = dir.join("receipts.jsonl");
    let _ = std::fs::remove_file(&receipts);
    std::fs::write(
        &policy,
        "version: 1\nlimits:\n  max_calls: 1000\ntools:\n  echo:\n    mode: allow-write\n",
    )
    .unwrap();
    // Wait before reading to build up backpressure, then drain the large lines
    // promptly so the fixture tests queueing within the wrapper's EOF grace.
    let server = r#"
import json
import sys
import time

time.sleep(1)
for line in sys.stdin.buffer:
    request = json.loads(line)
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": {}}), flush=True)
"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["wrap-mcp", "--policy"])
        .arg(&policy)
        .arg("--receipts")
        .arg(&receipts)
        .args(["--", "python3", "-I", "-c", server])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .start();
    let filler = filler.to_string();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        (0..CALLS).try_for_each(|i| {
            writeln!(
                stdin,
                "{{\"jsonrpc\":\"2.0\",\"id\":{i},\"method\":\"tools/call\",\"params\":{{\"name\":\"echo\",\"arguments\":{{\"n\":{i},\"text\":\"{filler}\"}}}}}}"
            )
        })
    });
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("dropped"), "{stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), CALLS);
    assert!(!stdout.contains("isError"), "a call was refused");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_v2_log_names_the_call_the_server_never_answered() {
    let dir = std::env::temp_dir().join(format!("chaperone-{}-v2", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let policy = dir.join("chaperone.yaml");
    let receipts = dir.join("receipts.jsonl");
    let _ = std::fs::remove_file(&receipts);
    std::fs::write(
        &policy,
        "version: 1\ntools:\n  echo:\n    mode: allow-write\n",
    )
    .unwrap();
    // Answers the first call and exits on the second.
    let server = r#"read -r a; printf '{"jsonrpc":"2.0","id":1,"result":{}}\n'; read -r b"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["wrap-mcp", "--receipts-v2", "--policy"])
        .arg(&policy)
        .arg("--receipts")
        .arg(&receipts)
        .args(["--", "/bin/sh", "-c", server])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .start();
    let mut stdin = child.stdin.take().unwrap();
    for id in [1, 2] {
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"echo","arguments":{{}}}}}}"#
        )
        .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    assert_eq!(out.status.code(), Some(2));
    let report = chaperone_core::receipt::inspect(&receipts).unwrap();
    assert_eq!((report.version, report.head.count), (2, 4));
    assert_eq!((report.uncertain.len(), report.unresolved.len()), (1, 0));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A directory holding a policy that allows nothing.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("chaperone-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("chaperone.yaml"), "version: 1\n").unwrap();
    dir
}

fn wrap(dir: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_chaperone"));
    command
        .args(["wrap-mcp", "--policy"])
        .arg(dir.join("chaperone.yaml"))
        .arg("--receipts")
        .arg(dir.join("receipts.jsonl"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[test]
fn nothing_is_started_when_the_arguments_or_policy_are_refused() {
    // Starting this fails before `spawn` returns and is reported, so the error
    // tells whether a start was attempted, with nothing to wait for.
    const SERVER: &str = "/nonexistent/server";
    let dir = scratch("unstarted");
    let broken = dir.join("broken.yaml");
    std::fs::write(&broken, "version: 2\n").unwrap();
    let broken = broken.to_str().unwrap();
    let policy = dir.join("chaperone.yaml");
    let policy = policy.to_str().unwrap();
    let absent = dir.join("absent.yaml");
    let absent = absent.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .arg("wrap-mcp")
            .args(args)
            .arg("--receipts")
            .arg(dir.join("receipts.jsonl"))
            .args(["--", SERVER])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .start()
            .wait_with_output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        stderr
    };
    let cases: [(&[&str], &str); 4] = [
        (&["--policy", broken], "version"),
        (&["--policy", absent], "absent.yaml"),
        (&["--policy", policy, "--policy", policy], "usage"),
        (&["--policy", policy, "--unknown"], "usage"),
    ];
    for (args, why) in cases {
        let stderr = run(args);
        assert!(stderr.contains(why), "{args:?}: {stderr}");
        assert!(!stderr.contains("cannot start"), "{args:?}: {stderr}");
    }

    // A start is attempted, and reported, when nothing is refused.
    let stderr = run(&["--policy", policy]);
    assert!(
        stderr.contains("cannot start /nonexistent/server"),
        "{stderr}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_message_over_the_limit_ends_the_session() {
    const LIMIT: usize = 16 * 1024 * 1024;
    let oversized = format!("head -c {} /dev/zero; exec sleep 30", LIMIT + 1);
    for (name, server, from_client) in [
        ("big-client", "exec sleep 30", LIMIT + 1),
        ("big-server", oversized.as_str(), 0),
    ] {
        let dir = scratch(name);
        let mut child = wrap(&dir).args(["--", "/bin/sh", "-c", server]).start();
        let mut stdin = child.stdin.take().unwrap();
        // Held open until the exit, so that only the limit can end the session.
        let writer = std::thread::spawn(move || {
            // The process may stop reading before all of it is written.
            let _ = stdin.write_all(&vec![b'a'; from_client]);
            stdin
        });
        let out = child.wait_with_output().unwrap();
        drop(writer.join().unwrap());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            stderr.contains("a message is larger than 16 MiB"),
            "{name}: {stderr}"
        );
        assert!(out.stdout.is_empty(), "{name}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn private_keys_and_over_long_server_log_lines_are_withheld() {
    let server = r#"
echo before >&2
echo '-----BEGIN OPENSSH PRIVATE KEY-----' >&2
echo c2VjcmV0LWtleS1ib2R5 >&2
echo '-----END OPENSSH PRIVATE KEY-----' >&2
echo between >&2
{ head -c 70000 /dev/zero | tr '\0' x; echo long-tail; } >&2
echo after >&2
cat >/dev/null
"#;
    let dir = scratch("withheld");
    let mut child = wrap(&dir).args(["--", "/bin/sh", "-c", server]).start();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    for shown in [
        "before",
        "[REDACTED:private-key]",
        "between",
        "chaperone: withheld an over-long server log line",
        "after",
    ] {
        assert!(
            stderr.lines().any(|line| line == shown),
            "{shown}: {stderr}"
        );
    }
    for hidden in ["c2VjcmV0", "PRIVATE KEY-----", "xxxx", "long-tail"] {
        assert!(!stderr.contains(hidden), "{hidden}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
