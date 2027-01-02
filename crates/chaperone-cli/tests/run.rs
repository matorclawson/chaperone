//! `chaperone run`, end to end.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("chaperone-{}-run-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("chaperone.yaml"),
            "version: 1\ntools:\n  ok:\n    mode: allow-write\n  no:\n    mode: deny\n  rehearse:\n    mode: dry-run\n",
        )
        .unwrap();
        Self(dir)
    }

    fn run(&self, tool: &str, extra: &[&str], script: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(["run", "--tool", tool, "--policy"])
            .arg(self.0.join("chaperone.yaml"))
            .arg("--receipts")
            .arg(self.0.join("receipts.jsonl"))
            .args(extra)
            .args(["--", "/bin/sh", "-c", script])
            .current_dir(&self.0)
            // The counts that runs share are kept under here.
            .env("HOME", &self.0)
            .output()
            .unwrap()
    }

    fn receipts(&self) -> u64 {
        chaperone_core::receipt::verify(&self.0.join("receipts.jsonl"))
            .unwrap()
            .count
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn output_is_redacted_and_the_exit_code_kept() {
    let dir = Dir::new("redact");
    let out = dir.run("ok", &[], "echo password=hunter2; echo oops >&2; exit 3");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(
        !stdout.contains("hunter2") && stdout.contains("REDACTED"),
        "{stdout}"
    );
    assert!(String::from_utf8(out.stderr).unwrap().contains("oops"));
    assert_eq!(dir.receipts(), 2);
}

#[test]
fn a_gate_error_after_execution_is_only_on_stderr() {
    let dir = Dir::new("ceiling");
    std::fs::write(
        dir.0.join("chaperone.yaml"),
        "version: 1\ntools:\n  ok:\n    mode: allow-write\n    max_output_bytes: 1\n",
    )
    .unwrap();
    let out = dir.run("ok", &[], "printf 'command output'");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        out.stdout.is_empty(),
        "unexpected stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("response is over the output ceiling"));
    assert_eq!(dir.receipts(), 2);
}

/// Whatever the ceiling, success means that some of the command's own text
/// arrived, not only the truncation marker or a piece of it.
#[test]
fn no_small_ceiling_loses_output_and_reports_success() {
    let dir = Dir::new("sweep");
    let long = "abcdefghij".repeat(20);
    for payload in ["data", long.as_str()] {
        let mut succeeded = false;
        for max in 60..=160 {
            std::fs::write(
                dir.0.join("chaperone.yaml"),
                // The same command many times, so the caps are raised.
                format!("version: 1\nlimits:\n  max_repeats: 1000\n  max_calls: 1000\ntools:\n  ok:\n    mode: allow-write\n    max_output_bytes: {max}\n"),
            )
            .unwrap();
            // A fresh log each time, so the loop breaker and the chain stay small.
            let _ = std::fs::remove_file(dir.0.join("receipts.jsonl"));
            let out = dir.run("ok", &[], &format!("printf {payload}"));
            let stdout = String::from_utf8(out.stdout).unwrap();
            match out.status.code() {
                Some(0) => assert!(stdout.starts_with(&payload[..1]), "{max}: {stdout:?}"),
                code => assert_eq!((code, stdout.as_str()), (Some(1), ""), "{max}"),
            }
            succeeded |= out.status.success();
        }
        assert!(succeeded, "no ceiling let {payload} through");
    }
}

#[test]
fn truncation_without_two_streams_is_a_delivery_failure() {
    let dir = Dir::new("tiny-ceiling");
    std::fs::write(
        dir.0.join("chaperone.yaml"),
        "version: 1\ntools:\n  ok:\n    mode: allow-write\n    max_output_bytes: 75\n",
    )
    .unwrap();
    let out = dir.run("ok", &[], "printf 'command output'");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("could not deliver both command output streams"));
    assert_eq!(dir.receipts(), 2);
}

#[test]
fn refused_and_rehearsed_commands_do_not_run() {
    let dir = Dir::new("refuse");
    let denied = dir.run("no", &[], "touch ran");
    assert_eq!(denied.status.code(), Some(126));
    let rehearsed = dir.run("rehearse", &[], "touch ran");
    assert_eq!(rehearsed.status.code(), Some(0));
    assert!(!dir.0.join("ran").exists());
    assert_eq!(dir.receipts(), 2);
}

#[test]
fn a_slow_command_is_stopped_and_recorded() {
    let dir = Dir::new("slow");
    let started = std::time::Instant::now();
    let out = dir.run("ok", &["--timeout", "1"], "exec sleep 30");
    assert_eq!(out.status.code(), Some(124));
    assert!(started.elapsed().as_secs() < 10);
    assert_eq!(dir.receipts(), 2);
}

#[test]
fn truncated_output_of_a_failed_command_stays_on_stdout() {
    let dir = Dir::new("truncated");
    std::fs::write(
        dir.0.join("chaperone.yaml"),
        "version: 1\ntools:\n  ok:\n    mode: allow-write\n    max_output_bytes: 500\n",
    )
    .unwrap();
    let out = dir.run(
        "ok",
        &[],
        "i=0; while [ $i -lt 200 ]; do echo line; i=$((i+1)); done; exit 3",
    );
    assert_eq!(out.status.code(), Some(3));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("line"), "{stdout}");
}

#[test]
fn truncation_keeps_the_two_streams_apart() {
    let dir = Dir::new("streams");
    std::fs::write(
        dir.0.join("chaperone.yaml"),
        "version: 1\ntools:\n  ok:\n    mode: allow-write\n    max_output_bytes: 500\n",
    )
    .unwrap();
    let noisy = "i=0; while [ $i -lt 100 ]; do echo 'password=hunter2 \"note\"'; i=$((i+1)); done";
    let out = dir.run("ok", &[], &format!("echo data; {{ {noisy}; }} >&2"));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "data\n");
    assert!(
        stderr.contains("note") && !stderr.contains("hunter2"),
        "{stderr}"
    );
    assert!(!stderr.contains("\"content\""), "{stderr}");
    assert!(stderr.len() < 700, "{}", stderr.len());

    let out = dir.run("ok", &[], &format!("{noisy}; echo oops >&2"));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("note") && !stdout.contains("oops"),
        "{stdout}"
    );
    assert!(stdout.len() < 500, "{}", stdout.len());
    assert!(String::from_utf8(out.stderr).unwrap().contains("oops\n"));
}

#[test]
fn repeat_caps_carry_from_one_run_to_the_next() {
    let dir = Dir::new("caps");
    // The default cap is three identical calls a minute.
    for _ in 0..3 {
        assert!(dir.run("ok", &[], "echo same").status.success());
    }
    let out = dir.run("ok", &[], "echo same");
    assert_eq!(out.status.code(), Some(126));
    assert!(String::from_utf8_lossy(&out.stderr).contains("too many calls"));
    assert!(dir.run("ok", &[], "echo other").status.success());
}

#[test]
fn a_run_that_cannot_be_counted_does_not_happen() {
    let dir = Dir::new("damaged");
    assert!(dir.run("ok", &[], "true").status.success());
    fn find(dir: &std::path::Path) -> Option<PathBuf> {
        std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
            let name = e.file_name().into_string().ok()?;
            match e.path() {
                p if p.is_dir() => find(&p),
                p if name.starts_with("caps-") && !name.contains('.') => Some(p),
                _ => None,
            }
        })
    }
    let counts = find(&dir.0).unwrap();
    let good = std::fs::read_to_string(&counts).unwrap();
    let fields: Vec<&str> = good.split_whitespace().collect();
    let (at, tool, key) = (fields[0], fields[1], fields[2]);
    for bad in [
        String::new(),
        "not a count\n".to_string(),
        format!("{at} x {key}\n"),
        format!("{at} {tool} x\n"),
        format!("{at} {tool} {}\n", key.to_uppercase()),
        format!("x {tool} {key}\n"),
        good.trim_end().to_string(),
        good[..good.len() - 2].to_string() + "\n",
    ] {
        std::fs::write(&counts, &bad).unwrap();
        let out = dir.run("ok", &[], "touch ran");
        assert_eq!(out.status.code(), Some(126), "{bad:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("damaged"),
            "{bad:?}"
        );
        assert!(!dir.0.join("ran").exists(), "{bad:?}");
    }
}

#[test]
fn repeat_caps_carry_from_one_gate_to_the_next() {
    let dir = Dir::new("gate-caps");
    let ask = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ok","arguments":{}}}"#,
        "\n"
    );
    let gate = |receipts: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(["gate", "--policy"])
            .arg(dir.0.join("chaperone.yaml"))
            .arg("--receipts")
            .arg(dir.0.join(receipts))
            .env("HOME", &dir.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(ask.as_bytes())
            .unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    for n in 0..3 {
        let answer = gate(&format!("{n}.jsonl"));
        assert!(answer.contains(r#""method":"tools/call""#), "{answer}");
    }
    let answer = gate("last.jsonl");
    assert!(!answer.contains(r#""method""#), "{answer}");
}

#[test]
fn v2_receipts_come_from_run_and_gate_when_asked_for() {
    let dir = Dir::new("v2");
    let report = |log: &str| chaperone_core::receipt::inspect(&dir.0.join(log)).unwrap();

    let out = dir.run("ok", &["--receipts-v2"], "true");
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let log = std::fs::read_to_string(dir.0.join("receipts.jsonl")).unwrap();
    assert!(log.contains("side-effect-receipt/v2"), "{log}");
    assert!(report("receipts.jsonl").unresolved.is_empty());

    // A host that goes away without the answer.
    let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["gate", "--receipts-v2", "--policy"])
        .arg(dir.0.join("chaperone.yaml"))
        .arg("--receipts")
        .arg(dir.0.join("gate.jsonl"))
        .env("HOME", &dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let ask = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ok","arguments":{}}}"#,
        "\n"
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(ask.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    let gate = report("gate.jsonl");
    assert_eq!((gate.unresolved.len(), gate.uncertain.len()), (0, 1));
}

#[test]
fn v2_receipts_do_not_call_a_missing_result_a_result() {
    let dir = Dir::new("v2-lost");
    let last = |log: &str| {
        let text = std::fs::read_to_string(dir.0.join(log)).unwrap();
        text.lines().last().unwrap().to_string()
    };
    let out = dir.run("ok", &["--receipts-v2", "--timeout", "1"], "sleep 5");
    assert_eq!(out.status.code(), Some(124), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("timed out"));
    assert!(last("receipts.jsonl").contains(r#""outcome":"uncertain""#));
    let report = chaperone_core::receipt::inspect(&dir.0.join("receipts.jsonl")).unwrap();
    assert_eq!(report.uncertain.len(), 1);

    let out = dir.run("ok", &["--receipts-v2"], "kill -9 $$");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(last("receipts.jsonl").contains(r#""outcome":"uncertain""#));

    let out = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["run", "--tool", "ok", "--receipts-v2", "--policy"])
        .arg(dir.0.join("chaperone.yaml"))
        .arg("--receipts")
        .arg(dir.0.join("spawn.jsonl"))
        .args(["--", "/nonexistent-command"])
        .env("HOME", &dir.0)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(127), "{out:?}");
    assert!(last("spawn.jsonl").contains(r#""outcome":"not-dispatched""#));
}

#[test]
fn a_signed_approval_stays_used_across_restarts() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new("signed");
    let at = |name: &str| dir.0.join(name);
    let mode = |name: &str, mode| {
        std::fs::set_permissions(at(name), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let keygen = |args: &[&str]| {
        let out = Command::new("/usr/bin/ssh-keygen")
            .args(args)
            .current_dir(&dir.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    std::fs::create_dir(at("approvals")).unwrap();
    mode("approvals", 0o700);
    keygen(&["-q", "-t", "ed25519", "-N", "", "-f", "key"]);
    let public = std::fs::read_to_string(at("key.pub")).unwrap();
    std::fs::write(at("signers"), format!("operator {public}")).unwrap();
    mode("signers", 0o600);
    std::fs::write(
        at("chaperone.yaml"),
        format!(
            "version: 1\ntools:\n  send:\n    mode: confirm\n    approval_signers: {}\n    approval_dir: {}\n",
            at("signers").display(),
            at("approvals").display()
        ),
    )
    .unwrap();
    let hash = chaperone_core::sha256::hex(b"{}");
    let statement = format!("approvals/{hash}.json");
    std::fs::write(
        at(&statement),
        format!(
            r#"{{"approval_id":"a","input_sha256":"{hash}","not_after":"2999-01-01T00:00:00Z","not_before":"2000-01-01T00:00:00Z","schema":"chaperone.approval/v1","signer_id":"operator","tool":"send"}}"#
        ),
    )
    .unwrap();
    keygen(&[
        "-q",
        "-Y",
        "sign",
        "-f",
        "key",
        "-n",
        "chaperone-approval-v1",
        &statement,
    ]);

    let gate = |log: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(["gate", "--receipts-v2", "--policy"])
            .arg(at("chaperone.yaml"))
            .arg("--receipts")
            .arg(at(log))
            .env("HOME", &dir.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let ask = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"send","arguments":{}}}"#,
            "\n"
        );
        child
            .stdin
            .take()
            .unwrap()
            .write_all(ask.as_bytes())
            .unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    let first = gate("first.jsonl");
    assert!(first.contains(r#""method":"tools/call""#), "{first}");
    let second = gate("second.jsonl");
    assert!(second.contains("has been used"), "{second}");
}

#[test]
fn a_command_that_cannot_be_started_exits_127() {
    let dir = Dir::new("no-command");
    let out = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["run", "--tool", "ok", "--receipts-v2", "--policy"])
        .arg(dir.0.join("chaperone.yaml"))
        .arg("--receipts")
        .arg(dir.0.join("receipts.jsonl"))
        .args(["--", "/nonexistent/command"])
        .env("HOME", &dir.0)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(127), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot start /nonexistent/command"));
    let log = std::fs::read_to_string(dir.0.join("receipts.jsonl")).unwrap();
    let last = log.lines().last().unwrap();
    assert!(last.contains(r#""outcome":"not-dispatched""#), "{last}");
}

/// A stream over 8 MiB is withheld whole: a cut could split a secret past
/// recognition.
#[test]
fn a_stream_over_the_capture_limit_is_withheld_whole() {
    const MAX: usize = 8 * 1024 * 1024;
    let dir = Dir::new("capture");
    // `bytes` of `a` on one stream, then a short line on the other.
    let flood = |bytes: usize, to: &str, other: &str| {
        let script = format!("head -c {bytes} /dev/zero | tr '\\0' a {to}; echo short {other}");
        let out = dir.run("ok", &[], &script);
        assert_eq!(out.status.code(), Some(0), "{bytes} {to}");
        (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let withheld = "[chaperone: output over 8 MiB withheld]\n";
    // `run` says where its receipts are, ahead of the command's stderr.
    let notice = format!(
        "chaperone: receipts in {}\n",
        dir.0.join("receipts.jsonl").display()
    );

    // At the limit the command's own text is still there, cut by the policy.
    let (stdout, _) = flood(MAX, "", ">&2");
    assert!(stdout.starts_with("aaaa") && !stdout.contains(withheld.trim_end()));

    // One byte over, the line saying so is all there is of that stream.
    let (stdout, stderr) = flood(MAX + 1, "", ">&2");
    assert_eq!(stdout, withheld);
    assert_eq!(stderr, format!("{notice}short\n"));

    let (stdout, stderr) = flood(MAX + 1, ">&2", "");
    assert_eq!(stderr, format!("{notice}{withheld}"));
    assert_eq!(stdout, "short\n");
}
