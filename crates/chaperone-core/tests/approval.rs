//! Signed approval, with the system's own `ssh-keygen`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use chaperone_core::card::Approval;
use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Approver, Gate, Send};
use chaperone_core::receipt::{self, ReceiptWriter};
use chaperone_core::sha256;

/// Fails the test if anyone is asked.
struct Nobody;

impl Approver for Nobody {
    fn approve(&mut self, _: &Approval) -> bool {
        panic!("a tool with signed approval asked at the terminal");
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn keygen(args: &[&str]) {
    let out = Command::new("/usr/bin/ssh-keygen")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chaperone-{}-approval-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("approvals")).unwrap();
        let dir = Self(dir);
        for key in ["operator", "stranger"] {
            keygen(&["-q", "-t", "ed25519", "-N", "", "-f", &dir.path(key)]);
        }
        let public = fs::read_to_string(dir.0.join("operator.pub")).unwrap();
        fs::write(dir.0.join("signers"), format!("operator {public}")).unwrap();
        dir
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }

    /// Signs a statement for `arguments`; returns the input hash.
    fn sign(&self, arguments: &str, key: &str, namespace: &str, until: &str) -> String {
        let hash = sha256::hex(arguments.as_bytes());
        let file = self.path(&format!("approvals/{hash}.json"));
        let _ = fs::remove_file(format!("{file}.sig"));
        fs::write(
            &file,
            format!(
                "{{\"approval_id\":\"ep-1\",\"input_sha256\":\"{hash}\",\"not_after\":\"{until}\",\"not_before\":\"2000-01-01T00:00:00Z\",\"schema\":\"chaperone.approval/v1\",\"signer_id\":\"operator\",\"tool\":\"publish\"}}\n"
            ),
        )
        .unwrap();
        keygen(&[
            "-q",
            "-Y",
            "sign",
            "-f",
            &self.path(key),
            "-n",
            namespace,
            &file,
        ]);
        hash
    }

    fn gate(&self, log: &str, v2: bool) -> Gate<Nobody> {
        let policy = format!(
            "version: 1\ntools:\n  publish:\n    mode: confirm\n    approval_signers: {}\n    approval_dir: {}\n",
            self.path("signers"),
            self.path("approvals")
        );
        let path = self.0.join(log);
        let writer = if v2 {
            ReceiptWriter::open_v2(&path)
        } else {
            ReceiptWriter::open(&path)
        };
        Gate::new(Policy::parse(&policy).unwrap(), writer.unwrap(), Nobody)
    }
}

/// Whether the call reached the server, and what was said.
fn publish(gate: &mut Gate<Nobody>, id: u32, arguments: &str) -> (bool, String) {
    let sends = gate.from_client(&format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"publish","arguments":{arguments}}}}}"#
    ));
    match &sends[..] {
        [Send::Server(out)] => (true, out.clone()),
        [Send::Client(out)] => (false, out.clone()),
        other => panic!("{other:?}"),
    }
}

const LATER: &str = "2999-01-01T00:00:00Z";
const OURS: &str = "chaperone-approval-v1";

#[test]
fn a_signed_statement_runs_its_call_once() {
    let dir = Dir::new("once");
    // Far longer than a terminal card can show.
    let arguments = format!(r#"{{"text":"{}"}}"#, "word ".repeat(900));
    let hash = dir.sign(&arguments, "operator", OURS, LATER);
    let mut gate = dir.gate("a.jsonl", true);
    assert!(!gate.will_ask(r#"{"method":"tools/call","params":{"name":"publish"}}"#));
    assert!(publish(&mut gate, 1, &arguments).0);
    let (ran, said) = publish(&mut gate, 2, &arguments);
    assert!(!ran && said.contains("has been used"), "{said}");
    // Another process, with its own log, finds it used too.
    let (ran, said) = publish(&mut dir.gate("b.jsonl", true), 1, &arguments);
    assert!(!ran && said.contains("has been used"), "{said}");

    let log = fs::read_to_string(dir.0.join("a.jsonl")).unwrap();
    let intent = log.lines().next().unwrap();
    for part in [
        r#""phase":"intent""#,
        r#""approval_id":"ep-1""#,
        r#""signer_id":"operator""#,
        r#""namespace":"chaperone-approval-v1""#,
        r#""key_fingerprint_sha256":"SHA256:"#,
        &format!(r#""input_sha256":"{hash}""#),
    ] {
        assert!(intent.contains(part), "{intent}");
    }
    assert_eq!(log.matches("approval_id").count(), 1);
    receipt::inspect(&dir.0.join("a.jsonl")).unwrap();
}

#[test]
fn anything_doubtful_is_denied_and_uses_nothing() {
    let dir = Dir::new("denied");
    let arguments = r#"{"text":"hello"}"#;
    let mut gate = dir.gate("a.jsonl", true);
    let mut id = 0;
    let mut denied = |arguments: &str, why: &str| {
        id += 1;
        // A fresh gate each time, so that the repeat cap is not what refuses.
        let (ran, said) = publish(&mut dir.gate(&format!("{id}.jsonl"), true), id, arguments);
        assert!(!ran && said.contains(why), "{why}: {said}");
    };
    denied(arguments, "is missing");
    dir.sign(arguments, "stranger", OURS, LATER);
    denied(arguments, "does not verify");
    dir.sign(arguments, "operator", "file", LATER);
    denied(arguments, "does not verify");
    dir.sign(arguments, "operator", OURS, "2000-01-02T00:00:00Z");
    denied(arguments, "not valid at this time");
    let hash = dir.sign(arguments, "operator", OURS, LATER);
    let file = dir.0.join(format!("approvals/{hash}.json"));
    let signed = fs::read_to_string(&file).unwrap();
    fs::write(&file, signed.replace("ep-1", "ep-2")).unwrap();
    denied(arguments, "does not verify");
    denied(r#"{"text":"hello!"}"#, "is missing");

    // A v1 log cannot say who approved.
    let (ran, said) = publish(&mut dir.gate("v1.jsonl", false), 1, arguments);
    assert!(!ran && said.contains("--receipts-v2"), "{said}");

    fs::write(&file, signed).unwrap();
    assert!(publish(&mut gate, 1, arguments).0);
}

#[test]
fn signed_approval_is_only_for_a_confirm_tool_with_both_files() {
    for rule in [
        "mode: allow-write\n    approval_signers: /a\n    approval_dir: /b",
        "mode: confirm\n    approval_signers: /a",
        "mode: confirm\n    approval_dir: /b",
        "mode: confirm\n    approval_signers: a\n    approval_dir: /b",
    ] {
        let text = format!("version: 1\ntools:\n  t:\n    {rule}\n");
        assert!(Policy::parse(&text).is_err(), "{rule}");
    }
}
