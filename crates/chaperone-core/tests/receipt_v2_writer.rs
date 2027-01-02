//! Appending receipt v2 logs.

use std::path::PathBuf;

use chaperone_core::policy::Decision;
use chaperone_core::receipt::{
    self, new_attempt_id, Event, Outcome, ReceiptError, ReceiptWriter, Step,
};

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("chaperone-{}-w2-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn step<'a>(attempt: &'a str, outcome: Outcome<'a>) -> Step<'a> {
    Step {
        attempt,
        tool: "echo",
        input: b"{}",
        outcome,
        duration_ms: 1,
    }
}

#[test]
fn every_outcome_writes_a_log_that_verifies() {
    let log = Temp::new("outcomes");
    let ids: Vec<String> = (0..7).map(|_| new_attempt_id().unwrap()).collect();
    let mut w = ReceiptWriter::open_v2(&log.0).unwrap();
    let mut add = |id: &str, outcome| w.append_step(&step(id, outcome)).unwrap();
    add(&ids[0], Outcome::AwaitingConfirmation);
    add(&ids[1], Outcome::Denied);
    add(&ids[2], Outcome::DryRun);
    add(&ids[0], Outcome::Authorized);
    for id in &ids[3..] {
        add(id, Outcome::Authorized);
    }
    add(&ids[0], Outcome::Completed(b"out"));
    add(&ids[3], Outcome::ToolError(b"err"));
    add(&ids[4], Outcome::NotDispatched);
    let head = add(&ids[5], Outcome::Uncertain);
    w.commit().unwrap();

    let report = receipt::inspect(&log.0).unwrap();
    assert_eq!((report.version, &report.head), (2, &head));
    assert_eq!(report.unresolved, [ids[6].clone()]);
    assert_eq!(report.uncertain, [ids[5].clone()]);
}

#[test]
fn a_reopened_log_keeps_each_attempt_where_it_was() {
    let log = Temp::new("reopen");
    let id = new_attempt_id().unwrap();
    let mut w = ReceiptWriter::open_v2(&log.0).unwrap();
    w.append_step(&step(&id, Outcome::Authorized)).unwrap();
    w.commit().unwrap();
    drop(w);

    let mut w = ReceiptWriter::open_v2(&log.0).unwrap();
    // It was authorized, so it cannot be authorized again.
    assert!(matches!(
        w.append_step(&step(&id, Outcome::Authorized)),
        Err(ReceiptError::Refused(_))
    ));
    w.append_step(&step(&id, Outcome::Completed(b"out")))
        .unwrap();
    w.commit().unwrap();
    assert_eq!(receipt::verify(&log.0).unwrap().count, 2);
}

#[test]
fn the_writer_extends_the_contract_fixture_without_changing_its_attempts() {
    let fixture = include_bytes!("../../../contracts/chaperone-v2/fixtures/interleaved.jsonl");
    let log = Temp::new("contract");
    std::fs::write(&log.0, fixture).unwrap();
    let original = receipt::inspect(&log.0).unwrap();
    let id = new_attempt_id().unwrap();

    let mut writer = ReceiptWriter::open_v2(&log.0).unwrap();
    assert_eq!(writer.head(), &original.head);
    assert!(!writer.uncommitted());
    let intent = writer.append_step(&step(&id, Outcome::Authorized)).unwrap();
    assert_eq!(intent.count, original.head.count + 1);
    assert!(writer.uncommitted());
    writer.commit().unwrap();
    assert!(!writer.uncommitted());
    drop(writer);

    let mut writer = ReceiptWriter::open_v2(&log.0).unwrap();
    assert_eq!(writer.head(), &intent);
    let result = writer
        .append_step(&step(&id, Outcome::NotDispatched))
        .unwrap();
    writer.commit().unwrap();

    let bytes = std::fs::read(&log.0).unwrap();
    assert!(bytes.starts_with(fixture));
    let report = receipt::inspect(&log.0).unwrap();
    assert_eq!(report.head, result);
    assert_eq!(report.head.count, original.head.count + 2);
    assert_eq!(report.unresolved, original.unresolved);
    assert_eq!(report.uncertain, original.uncertain);
}

#[test]
fn refused_records_leave_the_log_and_writer_usable() {
    let log = Temp::new("refused");
    let id = new_attempt_id().unwrap();
    let mut w = ReceiptWriter::open_v2(&log.0).unwrap();
    let other_tool = Step {
        tool: "other",
        ..step(&id, Outcome::Completed(b""))
    };
    let refused = [
        step(&id, Outcome::Completed(b"")),
        step("not-a-uuid", Outcome::Authorized),
    ];
    for bad in refused {
        assert!(w.append_step(&bad).is_err());
    }
    w.append_step(&step(&id, Outcome::Authorized)).unwrap();
    assert!(w.append_step(&other_tool).is_err());
    w.append_step(&step(&id, Outcome::Uncertain)).unwrap();
    assert!(w.append_step(&step(&id, Outcome::Completed(b""))).is_err());
    w.commit().unwrap();
    assert_eq!(receipt::verify(&log.0).unwrap().count, 2);
}

#[test]
fn a_log_takes_one_version() {
    let event = Event {
        tool: "echo",
        input: b"{}",
        output: None,
        decision: Decision::Allow,
        duration_ms: 0,
    };
    let log = Temp::new("versions");
    let id = new_attempt_id().unwrap();
    let mut w = ReceiptWriter::open_v2(&log.0).unwrap();
    assert!(matches!(w.append(&event), Err(ReceiptError::Refused(_))));
    w.append_step(&step(&id, Outcome::DryRun)).unwrap();
    w.commit().unwrap();
    drop(w);
    assert!(ReceiptWriter::open(&log.0).is_err());

    let old = Temp::new("versions-v1");
    let mut w = ReceiptWriter::open(&old.0).unwrap();
    assert!(matches!(
        w.append_step(&step(&id, Outcome::DryRun)),
        Err(ReceiptError::Refused(_))
    ));
    w.append(&event).unwrap();
    drop(w);
    assert!(ReceiptWriter::open_v2(&old.0).is_err());
}

#[test]
fn attempt_ids_differ() {
    assert_ne!(new_attempt_id().unwrap(), new_attempt_id().unwrap());
}

#[test]
fn a_refused_step_says_why_and_writes_nothing() {
    let log = Temp::new("step-reasons");
    let id = new_attempt_id().unwrap();
    let mut w = ReceiptWriter::open_v2(&log.0).unwrap();
    w.append_step(&step(&id, Outcome::Denied)).unwrap();
    let head = w.head().clone();
    let before = std::fs::read(&log.0).unwrap();

    let fresh = new_attempt_id().unwrap();
    let mut unnamed = step(&fresh, Outcome::Denied);
    unnamed.tool = "";
    for (bad, reason) in [
        (step(&id, Outcome::Authorized), "invalid attempt transition"),
        (
            step(&fresh, Outcome::Completed(b"out")),
            "fields do not match the outcome",
        ),
        (step("x", Outcome::Denied), "invalid attempt_id"),
        (unnamed, "invalid tool"),
    ] {
        assert_eq!(
            w.append_step(&bad).unwrap_err().to_string(),
            format!("receipt refused: {reason}")
        );
    }
    assert_eq!(w.head(), &head);
    assert_eq!(std::fs::read(&log.0).unwrap(), before);
}
