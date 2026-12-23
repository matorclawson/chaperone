use std::io::Write;
use std::process::{Command, Stdio};

fn chaperone() -> Command {
    Command::new(env!("CARGO_BIN_EXE_chaperone"))
}

#[test]
fn scrub_reads_stdin() {
    let mut child = chaperone()
        .arg("scrub")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"password=hunter2")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"password=[REDACTED:secret]");
}

#[test]
fn failures_exit_nonzero() {
    for args in [
        &["wrap-mcp", "--policy", "/nonexistent", "--", "true"][..],
        &["wrap-mcp"],
        &["policy", "check", "/nonexistent"],
        &["receipts", "verify", "/nonexistent"],
        &[],
    ] {
        let out = chaperone().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}
