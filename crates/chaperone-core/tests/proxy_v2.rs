//! The gate writing receipt v2.

use std::path::PathBuf;

use chaperone_core::card::Approval;
use chaperone_core::json::{self, Value};
use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Approver, Gate, Send};
use chaperone_core::receipt::{self, ReceiptWriter};
use chaperone_core::sha256;

const POLICY: &str = "version: 1
tools:
  go:
    mode: allow-write
  big:
    mode: allow-write
    max_output_bytes: 1
  ask:
    mode: confirm
  no:
    mode: deny
  rehearse:
    mode: dry-run
";

struct Answer(bool);

impl Approver for Answer {
    fn approve(&mut self, _: &Approval) -> bool {
        self.0
    }
}

struct Log(PathBuf);

impl Log {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("chaperone-{}-g2-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    fn gate(&self, yes: bool) -> Gate<Answer> {
        let writer = ReceiptWriter::open_v2(&self.0).unwrap();
        Gate::new(Policy::parse(POLICY).unwrap(), writer, Answer(yes))
    }

    /// The outcome of each record, in order.
    fn outcomes(&self) -> Vec<String> {
        self.field("outcome")
    }

    fn field(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(&self.0)
            .unwrap()
            .lines()
            .map(
                |line| match json::decode_canonical(line).unwrap().get(name) {
                    Some(Value::Str(s)) => s.clone(),
                    _ => String::new(),
                },
            )
            .collect()
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn call(id: u32, tool: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{{}}}}}}"#
    )
}

fn answer(id: u32, result: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#)
}

#[test]
fn results_and_refusals_are_recorded() {
    let log = Log::new("outcomes");
    let mut gate = log.gate(true);
    gate.from_client(&call(1, "go"));
    gate.from_client(&call(2, "go"));
    gate.from_server(&answer(2, r#"{"content":[],"isError":true}"#));
    gate.from_server(&answer(1, r#"{"content":[]}"#));
    gate.from_client(&call(3, "no"));
    gate.from_client(&call(4, "rehearse"));
    assert_eq!(
        log.outcomes(),
        [
            "authorized",
            "authorized",
            "tool-error",
            "completed",
            "denied",
            "dry-run"
        ]
    );
    // Each result belongs to its own call, whatever order they came back in.
    let ids = log.field("attempt_id");
    assert_eq!((&ids[2], &ids[3]), (&ids[1], &ids[0]));
    assert_ne!(ids[0], ids[1]);
    assert!(receipt::inspect(&log.0).unwrap().unresolved.is_empty());
}

#[test]
fn a_confirmation_leads_to_an_intent_or_a_denial() {
    for (yes, outcomes) in [
        (true, ["awaiting-confirmation", "authorized"]),
        (false, ["awaiting-confirmation", "denied"]),
    ] {
        let log = Log::new(&format!("confirm-{yes}"));
        log.gate(yes).from_client(&call(1, "ask"));
        assert_eq!(log.outcomes(), outcomes);
        let ids = log.field("attempt_id");
        assert_eq!(ids[0], ids[1]);
    }
}

#[test]
fn abandoned_calls_are_uncertain() {
    let log = Log::new("abandon");
    let mut gate = log.gate(true).group_commit();
    gate.from_client(&call(1, "go"));
    gate.commit().unwrap();
    gate.abandon().unwrap();
    assert_eq!(log.outcomes(), ["authorized", "uncertain"]);
    assert_eq!(gate.waiting(), 0);
    let report = receipt::inspect(&log.0).unwrap();
    assert_eq!((report.uncertain.len(), report.unresolved.len()), (1, 0));
}

#[test]
fn a_result_over_the_ceiling_hashes_what_was_delivered() {
    let log = Log::new("ceiling");
    let mut gate = log.gate(true);
    gate.from_client(&call(1, "big"));
    gate.from_server(&answer(1, r#"{"content":[]}"#));
    // The server succeeded; the caller got a refusal.
    assert_eq!(log.outcomes(), ["authorized", "completed"]);
    let refusal = r#"{"code":-32603,"message":"chaperone: response is over the output ceiling"}"#;
    assert_eq!(
        log.field("output_sha256")[1],
        sha256::hex(refusal.as_bytes())
    );
}

#[test]
fn a_result_names_its_attempt_and_the_hash_covers_the_name() {
    let log = Log::new("meta");
    let mut gate = log.gate(true);
    gate.from_client(&call(1, "go"));
    // The server cannot name an attempt of its own.
    let sends = gate.from_server(&answer(
        1,
        r#"{"content":[],"_meta":{"ac.zeo.chaperone/attempt_id":"forged","kept":1}}"#,
    ));
    let [Send::Client(reply)] = &sends[..] else {
        panic!("one reply");
    };
    let id = &log.field("attempt_id")[1];
    let body =
        format!(r#"{{"_meta":{{"ac.zeo.chaperone/attempt_id":"{id}","kept":1}},"content":[]}}"#);
    assert!(reply.contains(&body), "{reply}");
    assert_eq!(log.field("output_sha256")[1], sha256::hex(body.as_bytes()));
}
