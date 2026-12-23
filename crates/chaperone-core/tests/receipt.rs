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
    for tool in [String::new(), "x".repeat(257)] {
        assert!(w.append(&event(&tool)).is_err());
    }
    assert_eq!(fs::metadata(&log.0).unwrap().len(), 0);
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
