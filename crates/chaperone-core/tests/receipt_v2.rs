//! Verification of receipt v2 logs.

use std::path::PathBuf;

use chaperone_core::json::{self, Object, Value};
use chaperone_core::receipt::{self, ReceiptError, ReceiptWriter, GENESIS};
use chaperone_core::sha256;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/chaperone-v2/fixtures/interleaved.jsonl"
);

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str, text: &str) -> Self {
        let path = std::env::temp_dir().join(format!("chaperone-{}-v2-{name}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn records() -> Vec<Object> {
    std::fs::read_to_string(FIXTURE)
        .unwrap()
        .lines()
        .map(|line| json::decode_canonical(line).unwrap())
        .collect()
}

/// A correctly chained log, so that only the rule under test is broken.
fn chained(records: &[Object]) -> String {
    let mut previous = GENESIS.to_string();
    let mut log = String::new();
    for (seq, record) in records.iter().enumerate() {
        let mut record = record.clone();
        record.remove("receipt_sha256");
        record.insert("seq".into(), Value::Int(seq as u64));
        record.insert("prev_sha256".into(), Value::Str(previous));
        previous = sha256::hex(json::encode(&record).as_bytes());
        record.insert("receipt_sha256".into(), Value::Str(previous.clone()));
        log.push_str(&json::encode(&record));
        log.push('\n');
    }
    log
}

#[test]
fn the_contract_fixture_verifies_and_names_what_to_reconcile() {
    let report = receipt::inspect(FIXTURE.as_ref()).unwrap();
    let attempt = |n| format!("00000000-0000-4000-8000-00000000000{n}");
    assert_eq!((report.version, report.head.count), (2, 7));
    assert_eq!(report.unresolved, [attempt(4)]);
    assert_eq!(report.uncertain, [attempt(1)]);
    assert_eq!(
        chained(&records()),
        std::fs::read_to_string(FIXTURE).unwrap()
    );
}

#[test]
fn tool_errors_and_not_dispatched_results_close_their_attempts() {
    let mut log_records = records();
    let completed = log_records
        .iter_mut()
        .find(|record| record["outcome"] == Value::Str("completed".into()))
        .unwrap();
    completed.insert("outcome".into(), Value::Str("tool-error".into()));
    let uncertain = log_records
        .iter_mut()
        .find(|record| record["outcome"] == Value::Str("uncertain".into()))
        .unwrap();
    uncertain.insert("outcome".into(), Value::Str("not-dispatched".into()));

    let log = Temp::new("terminal-results", &chained(&log_records));
    let report = receipt::inspect(&log.0).unwrap();
    assert!(report.uncertain.is_empty());
    assert_eq!(report.unresolved, ["00000000-0000-4000-8000-000000000004"]);
}

#[test]
fn broken_attempts_are_refused() {
    let good = records();
    let done = good
        .iter()
        .position(|r| r.get("outcome") == Some(&Value::Str("completed".into())))
        .unwrap();
    let changed = |index: usize, key: &str, value: Value| {
        let mut copy = good.clone();
        copy[index].insert(key.into(), value);
        copy
    };
    let without = |index: usize, key: &str| {
        let mut copy = good.clone();
        copy[index].remove(key);
        copy
    };
    let fields = "wrong set of fields";
    let mismatch = "fields do not match the outcome";
    let transition = "invalid attempt transition";
    let cases = [
        ("extra field", changed(0, "note", text("x")), fields),
        ("missing field", without(0, "phase"), fields),
        ("empty tool", changed(0, "tool", text("")), "invalid tool"),
        (
            "bad input hash",
            changed(0, "input_sha256", text(&"A".repeat(64))),
            "invalid input_sha256",
        ),
        (
            "bad key",
            changed(0, "idempotency_key", Value::Null),
            "invalid idempotency_key",
        ),
        (
            "bad output hash",
            changed(done, "output_sha256", text("short")),
            "invalid output_sha256",
        ),
        (
            "bad attempt id",
            changed(0, "attempt_id", text("x")),
            "invalid attempt_id",
        ),
        (
            "bad duration",
            changed(0, "duration_ms", text("1")),
            "invalid duration_ms",
        ),
        (
            "year zero",
            changed(0, "timestamp", text("0000-01-01T00:00:00Z")),
            "invalid timestamp",
        ),
        (
            "impossible date",
            changed(0, "timestamp", text("2026-02-29T00:00:00Z")),
            "invalid timestamp",
        ),
        (
            "bad intent number",
            changed(done, "intent_seq", text("0")),
            "invalid intent_seq",
        ),
        (
            "phase type",
            changed(0, "phase", Value::Int(1)),
            "invalid phase",
        ),
        (
            "outcome type",
            changed(0, "outcome", Value::Int(1)),
            "invalid outcome",
        ),
        (
            "decision type",
            changed(0, "policy_decision", Value::Int(1)),
            "invalid policy_decision",
        ),
        (
            "unknown phase",
            changed(0, "phase", text("other")),
            "invalid phase and outcome",
        ),
        (
            "wrong decision",
            changed(done, "policy_decision", text("deny")),
            mismatch,
        ),
        (
            "missing output",
            changed(done, "output_sha256", Value::Null),
            mismatch,
        ),
        ("unnamed intent", without(done, "intent_seq"), mismatch),
        (
            "wrong intent",
            changed(done, "intent_seq", Value::Int(0)),
            transition,
        ),
        (
            "tool changed",
            changed(done, "tool", text("other")),
            "attempt identity changed",
        ),
        (
            "mixed versions",
            changed(1, "schema", text(receipt::SCHEMA)),
            "mixed schema versions",
        ),
        (
            "second result",
            [&good[..], &good[done..=done]].concat(),
            transition,
        ),
        (
            "result without intent",
            vec![good[done].clone()],
            transition,
        ),
    ];
    for (label, bad, reason) in cases {
        assert_eq!(refusal(&label.replace(' ', "-"), &bad), reason, "{label}");
    }
}

#[test]
fn the_v1_writer_will_not_append_to_a_v2_log() {
    let log = Temp::new("writer", &chained(&records()));
    let before = std::fs::read(&log.0).unwrap();
    assert!(matches!(
        ReceiptWriter::open(&log.0),
        Err(ReceiptError::Corrupt { .. })
    ));
    assert_eq!(std::fs::read(&log.0).unwrap(), before);
}

/// Why `records`, correctly chained, are refused.
fn refusal(name: &str, records: &[Object]) -> String {
    let log = Temp::new(name, &chained(records));
    match receipt::verify(&log.0) {
        Err(ReceiptError::Corrupt { reason, .. }) => reason.to_string(),
        other => panic!("{name}: {other:?}"),
    }
}

fn text(s: &str) -> Value {
    Value::Str(s.into())
}

fn signed(record: &Object) -> Object {
    let mut record = record.clone();
    for (key, value) in [
        ("approval_id", "a".to_string()),
        ("signer_id", "operator".to_string()),
        ("namespace", "chaperone-approval-v1".to_string()),
        (
            "key_fingerprint_sha256",
            format!("SHA256:{}", "A".repeat(43)),
        ),
        ("signed_payload_sha256", "0".repeat(64)),
        ("verified_at_utc", "2026-01-01T00:00:00Z".to_string()),
    ] {
        record.insert(key.into(), Value::Str(value));
    }
    record
}

fn find(records: &[Object], key: &str, value: &str) -> Object {
    records
        .iter()
        .find(|record| record.get(key) == Some(&text(value)))
        .unwrap()
        .clone()
}

#[test]
fn approval_fields_are_all_or_none_and_only_on_an_intent() {
    let records = records();
    let intent = find(&records, "phase", "intent");
    let approved = signed(&intent);
    let log = Temp::new("signed", &chained(std::slice::from_ref(&approved)));
    assert_eq!(receipt::verify(&log.0).unwrap().count, 1);

    let changed = |key: &str, value: &str| {
        let mut record = approved.clone();
        record.insert(key.into(), text(value));
        record
    };
    let mut partial = approved.clone();
    partial.remove("signer_id");
    for (name, bad) in [
        ("partial", partial),
        ("namespace", changed("namespace", "other")),
        ("fingerprint", changed("key_fingerprint_sha256", "SHA256:A")),
        ("payload", changed("signed_payload_sha256", "0")),
        ("verified", changed("verified_at_utc", "yesterday")),
        ("gate", signed(&find(&records, "phase", "gate"))),
    ] {
        assert_eq!(refusal(name, &[bad]), "invalid approval fields", "{name}");
    }
}

#[test]
fn only_a_denial_or_an_unsigned_intent_answers_a_question() {
    let records = records();
    let asked = find(&records, "outcome", "awaiting-confirmation");
    // The next record of the attempt that was asked about.
    let mut intent = find(&records, "phase", "intent");
    for key in ["attempt_id", "tool", "input_sha256", "idempotency_key"] {
        intent.insert(key.into(), asked[key].clone());
    }
    let answer = |outcome: &str, decision: &str| {
        let mut record = asked.clone();
        record.insert("outcome".into(), text(outcome));
        record.insert("policy_decision".into(), text(decision));
        record
    };

    for (name, good) in [
        ("denied", answer("denied", "deny")),
        ("authorized", intent.clone()),
    ] {
        let log = Temp::new(name, &chained(&[asked.clone(), good]));
        assert_eq!(receipt::verify(&log.0).unwrap().count, 2, "{name}");
    }
    assert_eq!(
        refusal("signed-late", &[asked.clone(), signed(&intent)]),
        "a signed approval must start its attempt"
    );
    for (name, bad) in [
        ("dry-run", answer("dry-run", "dry-run")),
        ("asked-twice", asked.clone()),
    ] {
        assert_eq!(
            refusal(name, &[asked.clone(), bad]),
            "invalid attempt transition",
            "{name}"
        );
    }
}
