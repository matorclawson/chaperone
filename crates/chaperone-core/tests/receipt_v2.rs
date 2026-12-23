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
    let text = |s: &str| Value::Str(s.into());
    let cases = [
        ("extra field", changed(0, "note", text("x"))),
        ("bad attempt id", changed(0, "attempt_id", text("x"))),
        (
            "year zero",
            changed(0, "timestamp", text("0000-01-01T00:00:00Z")),
        ),
        (
            "impossible date",
            changed(0, "timestamp", text("2026-02-29T00:00:00Z")),
        ),
        (
            "missing output",
            changed(done, "output_sha256", Value::Null),
        ),
        ("wrong intent", changed(done, "intent_seq", Value::Int(0))),
        ("tool changed", changed(done, "tool", text("other"))),
        (
            "mixed versions",
            changed(1, "schema", text(receipt::SCHEMA)),
        ),
        ("second result", [&good[..], &good[done..=done]].concat()),
        ("result without intent", vec![good[done].clone()]),
    ];
    for (label, bad) in cases {
        let log = Temp::new(&label.replace(' ', "-"), &chained(&bad));
        assert!(
            matches!(receipt::verify(&log.0), Err(ReceiptError::Corrupt { .. })),
            "{label}"
        );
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
