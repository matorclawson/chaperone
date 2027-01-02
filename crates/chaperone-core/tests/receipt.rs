use std::fs;
use std::path::PathBuf;

use chaperone_core::policy::Decision;
use chaperone_core::receipt::{self, Event, ReceiptError, ReceiptWriter, GENESIS};

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("chaperone-{}-{name}.jsonl", std::process::id()));
        let _ = fs::remove_file(&path);
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn event(tool: &str) -> Event<'_> {
    Event {
        tool,
        input: b"{\"to\":\"x\"}",
        output: None,
        decision: Decision::Deny,
        duration_ms: 3,
    }
}

fn write_three(log: &Temp) -> receipt::Head {
    let mut w = ReceiptWriter::open(&log.0).unwrap();
    for tool in ["a", "b\"\\\n\u{1}é", "c"] {
        w.append(&event(tool)).unwrap();
    }
    w.head().clone()
}

#[test]
fn appends_verify_and_continue_after_reopen() {
    let log = Temp::new("chain");
    assert_eq!(ReceiptWriter::open(&log.0).unwrap().head().sha256, GENESIS);
    let head = write_three(&log);
    assert_eq!(head.count, 3);
    assert_eq!(receipt::verify(&log.0).unwrap(), head);
    ReceiptWriter::open(&log.0)
        .unwrap()
        .append(&event("d"))
        .unwrap();
    assert_eq!(receipt::verify(&log.0).unwrap().count, 4);
}

#[test]
fn tampering_is_detected_and_blocks_writing() {
    let log = Temp::new("tamper");
    write_three(&log);
    let good = fs::read_to_string(&log.0).unwrap();
    let lines: Vec<&str> = good.split_inclusive('\n').collect();
    let cases = [
        good.replacen("\"deny\"", "\"allow\"", 1),
        format!("{}{}", lines[0], lines[2]),
        format!("{}{}{}", lines[1], lines[0], lines[2]),
        good.trim_end().to_string(),
        format!("{good}\n"),
        good.replacen("{", "{ ", 1),
    ];
    for bad in cases {
        fs::write(&log.0, &bad).unwrap();
        assert!(receipt::verify(&log.0).is_err(), "accepted: {bad}");
        assert!(matches!(
            ReceiptWriter::open(&log.0),
            Err(ReceiptError::Corrupt { .. })
        ));
        assert_eq!(fs::read_to_string(&log.0).unwrap(), bad);
    }
}

#[test]
fn deferred_receipts_are_uncommitted_until_one_commit() {
    let log = Temp::new("deferred");
    let mut w = ReceiptWriter::open(&log.0).unwrap();
    for tool in ["a", "b", "c"] {
        w.append_deferred(&event(tool)).unwrap();
        assert!(w.uncommitted());
    }
    w.commit().unwrap();
    assert!(!w.uncommitted());
    w.append(&event("d")).unwrap();
    assert!(!w.uncommitted());
    assert_eq!(receipt::verify(&log.0).unwrap().count, 4);
}

#[test]
fn second_writer_is_refused() {
    let log = Temp::new("lock");
    let _first = ReceiptWriter::open(&log.0).unwrap();
    assert!(matches!(
        ReceiptWriter::open(&log.0),
        Err(ReceiptError::Locked)
    ));
}

#[test]
fn bad_tool_names_write_nothing() {
    let log = Temp::new("name");
    let mut w = ReceiptWriter::open(&log.0).unwrap();
    for tool in [String::new(), "x".repeat(257), "é".repeat(257)] {
        assert!(w.append(&event(&tool)).is_err());
    }
    assert_eq!(fs::metadata(&log.0).unwrap().len(), 0);
}

#[test]
fn tool_length_is_counted_in_characters() {
    let log = Temp::new("multibyte");
    let mut w = ReceiptWriter::open(&log.0).unwrap();
    for tool in ["é".repeat(129), "😀".repeat(256)] {
        w.append(&event(&tool)).unwrap();
    }
    assert_eq!(receipt::verify(&log.0).unwrap().count, 2);
}

#[test]
fn new_log_directories_are_created_and_synced() {
    let root = std::env::temp_dir().join(format!("chaperone-{}-dirs", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("a/b");
    receipt::create_dir_durably(&dir).unwrap();
    receipt::create_dir_durably(&dir).unwrap();
    ReceiptWriter::open(&dir.join("r.jsonl")).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn independent_fixture_verifies() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/chaperone-v1/fixtures/receipts.jsonl"
    );
    assert_eq!(receipt::verify(path.as_ref()).unwrap().count, 3);
}

#[test]
fn a_correct_hash_does_not_excuse_a_broken_schema() {
    use chaperone_core::json::{decode_canonical, encode, Value};

    let log = Temp::new("schema");
    ReceiptWriter::open(&log.0)
        .unwrap()
        .append(&event("a"))
        .unwrap();
    let line = fs::read_to_string(&log.0).unwrap();
    let mut good = decode_canonical(line.trim_end()).unwrap();
    good.remove("receipt_sha256");

    let mut bad = Vec::new();
    for key in good.keys() {
        let mut missing = good.clone();
        missing.remove(key);
        bad.push(missing);
    }
    let text = |s: &str| Value::Str(s.into());
    let reseal = |mut obj: chaperone_core::json::Object| {
        let hash = chaperone_core::sha256::hex(encode(&obj).as_bytes());
        obj.insert("receipt_sha256".into(), text(&hash));
        fs::write(&log.0, format!("{}\n", encode(&obj))).unwrap();
    };
    for obj in bad {
        reseal(obj.clone());
        assert!(receipt::verify(&log.0).is_err(), "accepted {obj:?}");
    }
    for (key, value, reason) in [
        ("extra", text("x"), "wrong set of fields"),
        ("schema", text("other"), "unknown schema"),
        ("seq", Value::Int(1), "sequence break"),
        ("prev_sha256", text(&"1".repeat(64)), "chain break"),
        ("tool", text(""), "invalid tool"),
        ("tool", Value::Int(1), "invalid tool"),
        (
            "input_sha256",
            text(&"A".repeat(64)),
            "invalid input_sha256",
        ),
        ("output_sha256", text("short"), "invalid output_sha256"),
        ("policy_decision", text("maybe"), "invalid policy_decision"),
        ("idempotency_key", Value::Null, "invalid idempotency_key"),
        ("duration_ms", text("3"), "invalid duration_ms"),
        (
            "timestamp",
            text("2026-12-23 16:00:00Z"),
            "invalid timestamp",
        ),
    ] {
        let mut changed = good.clone();
        changed.insert(key.into(), value);
        reseal(changed);
        assert_eq!(refusal(&log), (1, reason), "{key}");
    }
}

/// The line and reason for which the log is refused.
fn refusal(log: &Temp) -> (u64, &'static str) {
    match receipt::verify(&log.0) {
        Err(ReceiptError::Corrupt { line, reason }) => (line, reason),
        other => panic!("not refused as corrupt: {other:?}"),
    }
}

#[test]
fn a_refused_log_says_which_line_and_why() {
    let log = Temp::new("reasons");
    let head = write_three(&log);
    let good = fs::read(&log.0).unwrap();
    let first = good.split_inclusive(|&b| b == b'\n').next().unwrap();
    let text = String::from_utf8(good.clone()).unwrap();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();

    let after_first = |tail: &[u8]| [first, tail].concat();
    let long = [&[b'x'; 16 * 1024][..], b"\n"].concat();
    for (bad, reason) in [
        (after_first(b"\xff\n"), "not UTF-8"),
        (after_first(b"{ }\n"), "not a canonical receipt"),
        (after_first(b"{\"a\":1}\n"), "missing receipt_sha256"),
        (after_first(&long), "incomplete or oversized line"),
        (after_first(b"{}"), "incomplete or oversized line"),
        (after_first(lines[2].as_bytes()), "sequence break"),
        (
            after_first(lines[1].replacen("\"deny\"", "\"allow\"", 1).as_bytes()),
            "hash does not match content",
        ),
    ] {
        fs::write(&log.0, bad).unwrap();
        assert_eq!(refusal(&log), (2, reason));
    }

    // A second record that is sound but for following a different first one.
    let other = Temp::new("reasons-other");
    let mut w = ReceiptWriter::open(&other.0).unwrap();
    for tool in ["z", "y"] {
        w.append(&event(tool)).unwrap();
    }
    let foreign = fs::read_to_string(&other.0).unwrap();
    let second = foreign.split_inclusive('\n').nth(1).unwrap();
    fs::write(&log.0, after_first(second.as_bytes())).unwrap();
    assert_eq!(refusal(&log), (2, "chain break"));

    fs::write(&log.0, &good).unwrap();
    assert_eq!(receipt::verify(&log.0).unwrap(), head);
}

#[test]
fn a_log_keeps_one_schema_version() {
    use chaperone_core::json::{decode_canonical, encode, Value};
    use chaperone_core::receipt::{new_attempt_id, Outcome, Step};

    let v1 = Temp::new("version-1");
    write_three(&v1);
    let before = fs::read(&v1.0).unwrap();
    assert!(matches!(
        ReceiptWriter::open_v2(&v1.0),
        Err(ReceiptError::Corrupt {
            line: 1,
            reason: "the log has the other schema version",
        })
    ));

    let attempt = new_attempt_id().unwrap();
    let step = Step {
        attempt: &attempt,
        tool: "echo",
        input: b"{}",
        outcome: Outcome::Denied,
        duration_ms: 1,
    };
    let refused = ReceiptWriter::open(&v1.0).unwrap().append_step(&step);
    assert_eq!(
        refused.unwrap_err().to_string(),
        "receipt refused: a v2 record in a v1 log"
    );
    assert_eq!(fs::read(&v1.0).unwrap(), before);

    let v2 = Temp::new("version-2");
    let mut w = ReceiptWriter::open_v2(&v2.0).unwrap();
    w.append_step(&step).unwrap();
    let before = fs::read(&v2.0).unwrap();
    assert_eq!(
        w.append(&event("a")).unwrap_err().to_string(),
        "receipt refused: a v1 record in a v2 log"
    );
    assert_eq!(fs::read(&v2.0).unwrap(), before);
    drop(w);
    assert!(matches!(
        ReceiptWriter::open(&v2.0),
        Err(ReceiptError::Corrupt {
            line: 1,
            reason: "the log has the other schema version",
        })
    ));

    // A record that chains correctly onto the v1 log but names the other schema.
    let text = fs::read_to_string(&v1.0).unwrap();
    let mut next = decode_canonical(text.lines().last().unwrap()).unwrap();
    let last = next.remove("receipt_sha256").unwrap();
    next.insert("prev_sha256".into(), last);
    next.insert("seq".into(), Value::Int(3));
    next.insert(
        "schema".into(),
        Value::Str("chaperone.side-effect-receipt/v2".into()),
    );
    let hash = chaperone_core::sha256::hex(encode(&next).as_bytes());
    next.insert("receipt_sha256".into(), Value::Str(hash));
    fs::write(&v1.0, format!("{text}{}\n", encode(&next))).unwrap();
    assert_eq!(refusal(&v1), (4, "mixed schema versions"));
}

#[test]
fn written_fields_match_the_contract() {
    let log = Temp::new("contract");
    ReceiptWriter::open(&log.0)
        .unwrap()
        .append(&event("a"))
        .unwrap();
    let line = fs::read_to_string(&log.0).unwrap();
    let obj = chaperone_core::json::decode_canonical(line.trim_end()).unwrap();
    let schema = include_str!("../../../contracts/chaperone-v1/side-effect-receipt-v1.schema.json");
    let required = schema
        .split_once("\"required\": [")
        .and_then(|(_, rest)| rest.split_once(']'))
        .unwrap()
        .0;
    let mut required: Vec<&str> = required
        .split(',')
        .map(|s| s.trim().trim_matches('"'))
        .collect();
    required.sort_unstable();
    assert_eq!(required, obj.keys().map(String::as_str).collect::<Vec<_>>());
    assert!(!line.contains("\"to\""), "raw input must not be logged");
}
