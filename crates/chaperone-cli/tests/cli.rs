use std::io::Write;
use std::path::Path;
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

#[test]
fn v2_reconciliation_is_reported_on_stderr() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/chaperone-v2/fixtures/interleaved.jsonl");
    let out = chaperone()
        .args(["receipts", "verify"])
        .arg(fixture)
        .output()
        .unwrap();

    assert!(out.status.success());
    assert_eq!(
        out.stdout,
        b"ok: 7 receipt(s), head ff0dc12ce9250d99e44943d36c284bb216cc36ef92e48d88ae602669c6103e10\n"
    );
    assert_eq!(
        out.stderr,
        concat!(
            "unresolved: attempt 00000000-0000-4000-8000-000000000004 was authorized and has no result\n",
            "uncertain: attempt 00000000-0000-4000-8000-000000000001 may or may not have taken effect\n",
        )
        .as_bytes()
    );
}
