//! What `chaperone gate` and `chaperone scrub` refuse, end to end.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const MAX: usize = 16 * 1024 * 1024;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chaperone-{}-gate-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("chaperone.yaml"),
            "version: 1\ntools:\n  ok:\n    mode: allow-write\n",
        )
        .unwrap();
        Self(dir)
    }

    fn gate(&self, input: &[u8]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chaperone"));
        command
            .args(["gate", "--policy"])
            .arg(self.0.join("chaperone.yaml"))
            .arg("--receipts")
            .arg(self.0.join("receipts.jsonl"))
            // The counts that runs share are kept under here.
            .env("HOME", &self.0);
        fed(command, input)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fed(mut command: Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A refusal may close the pipe before all of the input is taken.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn refused(out: &Output, why: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains(why), "{stderr}");
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn a_message_over_the_limit_ends_the_gate() {
    let dir = Dir::new("large");
    refused(&dir.gate(&vec![b'a'; MAX + 1]), "larger than 16 MiB");
}

#[test]
fn a_message_that_is_not_utf8_ends_the_gate() {
    let dir = Dir::new("utf8");
    refused(&dir.gate(b"\xff\n"), "not UTF-8");
}

#[test]
fn a_message_that_cannot_be_answered_ends_the_gate() {
    let dir = Dir::new("unanswered");
    refused(&dir.gate(b"not json\n"), "could not be answered");
}

#[test]
fn a_repeated_or_unknown_flag_is_a_usage_error() {
    for args in [
        &["--policy", "a", "--policy", "b"][..],
        &["--receipts", "a", "--receipts", "b"],
        &["--receipts-v2", "--receipts-v2"],
        &["--policy"],
        &["--share-caps"],
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chaperone"));
        command.arg("gate").args(args);
        refused(&fed(command, b""), "usage:");
    }
}

#[test]
fn scrub_refuses_a_bad_ceiling_and_too_much_input() {
    for (args, input, why) in [
        (&["--max-bytes", "many"][..], &b""[..], "usage:"),
        (&["--max-bytes", "-1"], b"", "usage:"),
        (&[], &vec![b'a'; MAX + 1], "input is larger than 16 MiB"),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chaperone"));
        command.arg("scrub").args(args);
        refused(&fed(command, input), why);
    }
}
