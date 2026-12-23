use std::fs;
use std::path::PathBuf;

use chaperone_core::card::Approval;
use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Approver, Gate, Send};
use chaperone_core::receipt::{self, ReceiptWriter};
use chaperone_core::value::Json;

const POLICY: &str = "version: 1
limits:
  max_output_bytes: 200
  max_repeats: 2
tools:
  read:
    mode: read-only
    effect: read
  untyped:
    mode: read-only
  send:
    mode: confirm
  preview:
    mode: dry-run
";

struct Answer {
    yes: bool,
    asked: usize,
}

impl Approver for &mut Answer {
    fn approve(&mut self, card: &Approval) -> bool {
        self.asked += 1;
        assert!(card.preview.contains("bob@example.org"), "{}", card.preview);
        self.yes
    }
}

fn log(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("chaperone-{}-proxy-{name}", std::process::id()));
    let _ = fs::remove_file(&path);
    path
}

fn gate<'a>(path: &std::path::Path, answer: &'a mut Answer) -> Gate<&'a mut Answer> {
    let writer = ReceiptWriter::open(path).unwrap();
    Gate::new(Policy::parse(POLICY).unwrap(), writer, answer)
}

fn call(id: u32, tool: &str, arguments: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
    )
}

fn forwarded(out: &[Send]) -> bool {
    out.iter().any(|s| matches!(s, Send::Server(_)))
}

fn to_client(out: &[Send]) -> String {
    match out {
        [Send::Client(line)] => line.clone(),
        other => panic!("expected one client line, got {other:?}"),
    }
}

#[test]
fn only_allowed_calls_reach_the_server() {
    let path = log("allow");
    let mut answer = Answer {
        yes: false,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    for (id, tool) in [(1, "unlisted"), (2, "untyped"), (3, "send"), (4, "preview")] {
        let out = g.from_client(&call(id, tool, r#"{"to":"bob@example.org"}"#));
        assert!(!forwarded(&out), "{tool}: {out:?}");
        assert!(to_client(&out).contains("chaperone:"));
    }
    assert!(forwarded(&g.from_client(&call(5, "read", "{}"))));
    drop(g);
    assert_eq!(answer.asked, 1);
    // One per refusal, two for the confirmation, one intent for the allowed call.
    assert_eq!(receipt::verify(&path).unwrap().count, 6);
}

#[test]
fn approval_forwards_once_per_yes() {
    let path = log("yes");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    let args = r#"{"to":"bob@example.org"}"#;
    assert!(forwarded(&g.from_client(&call(1, "send", args))));
    assert!(forwarded(&g.from_client(&call(2, "send", args))));
    // The third identical call trips the breaker without asking.
    assert!(!forwarded(&g.from_client(&call(3, "send", args))));
    drop(g);
    assert_eq!(answer.asked, 2);
}

#[test]
fn smuggled_or_unlisted_messages_are_stopped() {
    let path = log("smuggle");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    for line in [
        r#"{"id":1,"method":"ping","method":"tools/call","params":{"name":"x"}}"#,
        r#"[{"id":1,"method":"tools/call","params":{"name":"read"}}]"#,
        r#"{"method":"tools/call","params":{"name":"read"}}"#,
        r#"{"id":1,"method":"sampling/createMessage"}"#,
        r#"{"id":1,"method":"tools/Call","params":{"name":"read"}}"#,
        r#"{"id":1,"method":"tools/call","params":{"name":"read","arguments":[]}}"#,
        r#"{"id":{},"method":"ping"}"#,
        r#"{"id":1,"method":"tools/call","params":{"name":"send\nrun it"}}"#,
        "not json",
    ] {
        assert!(!forwarded(&g.from_client(line)), "{line}");
    }
    assert!(forwarded(&g.from_client(r#"{"id":1,"method":"ping"}"#)));
    assert!(
        !forwarded(&g.from_client(&call(1, "read", "{}"))),
        "id reuse"
    );
}

#[test]
fn output_is_scrubbed_capped_and_receipted() {
    let path = log("scrub");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    g.from_client(&call(1, "read", "{}"));
    let out = to_client(&g.from_server(
        r#"{"id":1,"result":{"content":[{"type":"text","text":"password=hunter2"}],"structuredContent":{"api_key":"zzz"}}}"#,
    ));
    assert!(!out.contains("hunter2") && !out.contains("zzz"), "{out}");

    g.from_client(&call(2, "read", r#"{"n":2}"#));
    let big = "word ".repeat(200);
    let out = to_client(&g.from_server(&format!(
        r#"{{"id":2,"result":{{"content":[{{"type":"text","text":"{big}"}}]}}}}"#
    )));
    let text = Json::parse(&out).unwrap();
    let Some(Json::Array(content)) = text.get("result").and_then(|r| r.get("content")) else {
        panic!("{out}");
    };
    assert!(content[0].get("text").and_then(Json::as_str).unwrap().len() <= 200);

    // A second answer to the same id, or one nobody asked for, goes nowhere.
    let out = g.from_server(r#"{"id":2,"result":{}}"#);
    assert!(matches!(out[..], [Send::Log(_)]), "{out:?}");
    drop(g);
    assert_eq!(receipt::verify(&path).unwrap().count, 4);
}

#[test]
fn schemas_and_cursors_survive_listing() {
    let path = log("list");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    g.from_client(r#"{"id":1,"method":"tools/list"}"#);
    let listed = r#"{"id":1,"jsonrpc":"2.0","result":{"nextCursor":"q7Rk2LmZ9xVb4NcT8yHj1PdW6sFg3AeU","tools":[{"inputSchema":{"properties":{"password":{"type":"string"}}},"name":"login"}]}}"#;
    assert_eq!(to_client(&g.from_server(listed)), listed);
}

#[test]
fn server_requests_are_scrubbed_in_every_field() {
    let path = log("server-request");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    let out = to_client(&g.from_server(
        r#"{"id":9,"method":"sampling/createMessage","params":{"a":"password=hunter2"},"extra":"password=hunter3"}"#,
    ));
    assert!(!out.contains("hunter"), "{out}");
}

#[test]
fn hidden_characters_cannot_reshape_the_card() {
    let card = Approval::new("send", "{\"a\":\"\u{1b}[2J\u{202e}\"}", "0", 1).unwrap();
    assert!(!card.preview.contains(['\u{1b}', '\u{202e}']));
    assert!(Approval::new("send", &"a".repeat(3000), "0", 2).is_none());
}

#[test]
fn json_round_trips_and_rejects() {
    let text = r#"{"a":[1,-2.5e+3,true,null,"é\n\u0001😀"]}"#;
    assert_eq!(Json::parse(text).unwrap().encode(), text);
    assert_eq!(Json::parse(r#""\ud83d\ude00""#).unwrap(), Json::str("😀"));
    let deep = "[".repeat(100_000);
    for bad in [
        "",
        "01",
        "1.",
        "[1,]",
        "{\"a\":1,}",
        r#""\ud800""#,
        "1 2",
        &deep,
    ] {
        assert!(Json::parse(bad).is_none());
    }
}
