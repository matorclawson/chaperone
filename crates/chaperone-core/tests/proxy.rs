use std::fs;
use std::path::PathBuf;

use chaperone_core::card::Approval;
use chaperone_core::policy::Policy;
use chaperone_core::proxy::{Approver, Gate, Send, MAX_PENDING};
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
        r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"password=hunter2"}],"structuredContent":{"api_key":"zzz"}}}"#,
    ));
    assert!(!out.contains("hunter2") && !out.contains("zzz"), "{out}");

    g.from_client(&call(2, "read", r#"{"n":2}"#));
    let big = "word ".repeat(200);
    let out = to_client(&g.from_server(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"result":{{"content":[{{"type":"text","text":"{big}"}}]}}}}"#
    )));
    let text = Json::parse(&out).unwrap();
    let Some(Json::Array(content)) = text.get("result").and_then(|r| r.get("content")) else {
        panic!("{out}");
    };
    assert!(content[0].get("text").and_then(Json::as_str).unwrap().len() <= 200);

    // A second answer to the same id, or one nobody asked for, goes nowhere.
    let out = g.from_server(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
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
fn server_requests_never_reach_the_client() {
    let path = log("server-request");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    for method in ["sampling/createMessage", "roots/list", "elicitation/create"] {
        let out = g.from_server(&format!(
            r#"{{"jsonrpc":"2.0","id":9,"method":"{method}","params":{{}}}}"#
        ));
        assert!(
            matches!(&out[..], [Send::Server(no), Send::Log(_)] if no.contains("-32601")),
            "{out:?}"
        );
    }
    for line in [
        r#"{"jsonrpc":"2.0","method":{"k":"hunter2"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/evil","params":{}}"#,
        r#"{"jsonrpc":"2.0","method":"sampling/createMessage"}"#,
        r#"{"jsonrpc":"2.0","id":{"k":"hunter2"},"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":"password=hunter2","method":"ping"}"#,
        r#"{"id":9,"method":"ping"}"#,
    ] {
        let out = g.from_server(line);
        assert!(matches!(out[..], [Send::Log(_)]), "{line}: {out:?}");
    }
    let out = to_client(&g.from_server(
        r#"{"jsonrpc":"2.0","method":"notifications/message","params":{"data":"password=hunter2"},"extra":"password=hunter3"}"#,
    ));
    assert!(!out.contains("hunter"), "{out}");
}

#[test]
fn client_responses_must_answer_a_real_ping() {
    let path = log("client-response");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    let pong = r#"{"jsonrpc":"2.0","id":"s1","result":{}}"#;
    assert!(!forwarded(&g.from_client(pong)));
    g.from_server(r#"{"jsonrpc":"2.0","id":"s1","method":"ping"}"#);
    assert!(forwarded(&g.from_client(pong)));
    assert!(!forwarded(&g.from_client(pong)), "answered twice");
}

#[test]
fn server_request_features_are_not_advertised() {
    let path = log("capabilities");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    let out = g.from_client(
        r#"{"id":1,"method":"initialize","params":{"capabilities":{"elicitation":{},"roots":{},"sampling":{},"other":{}}}}"#,
    );
    assert!(
        matches!(&out[..], [Send::Server(s)] if s.contains(r#""capabilities":{"other":{}}"#)),
        "{out:?}"
    );
}

#[test]
fn the_ceiling_counts_the_bytes_actually_sent() {
    let path = log("ceiling");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    g.from_client(&call(1, "read", "{}"));
    let quotes = r#"\"\\"#.repeat(300);
    let out = to_client(&g.from_server(&format!(
        r#"{{"jsonrpc":"2.0","id":1,"result":{{"content":[{{"type":"text","text":"{quotes}"}}]}}}}"#
    )));
    let result = Json::parse(&out).unwrap().get("result").unwrap().encode();
    assert!(result.len() <= 200, "{}", result.len());
}

#[test]
fn pending_requests_are_bounded() {
    let path = log("bounded");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    for id in 0..MAX_PENDING {
        assert!(forwarded(
            &g.from_client(&format!(r#"{{"id":{id},"method":"ping"}}"#))
        ));
    }
    let out = g.from_client(r#"{"id":"more","method":"ping"}"#);
    let reply = Json::parse(&to_client(&out)).unwrap();
    let error = reply.get("error").unwrap();
    assert_eq!(error.get("code"), Some(&Json::Number("-32603".into())));
    let message = error.get("message").and_then(Json::as_str).unwrap();
    assert!(
        message.contains("too many requests are waiting"),
        "{message}"
    );
}

#[test]
fn only_real_cursors_and_media_skip_redaction() {
    let path = log("exempt");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    g.from_client(r#"{"id":1,"method":"tools/list"}"#);
    let out = to_client(&g.from_server(
        r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"nextCursor":"password=hunter2"}]}}"#,
    ));
    assert!(!out.contains("hunter2"), "{out}");
    g.from_client(&call(2, "read", "{}"));
    let out = to_client(&g.from_server(
        r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"image","mimeType":"image/png","data":"password=hunter3"}]}}"#,
    ));
    assert!(!out.contains("hunter3"), "{out}");
}

#[test]
fn media_is_withheld_unless_passed() {
    let image = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"image","mimeType":"image/png","data":"c2VjcmV0"}]}}"#;
    for pass in [false, true] {
        let path = log(if pass { "media-on" } else { "media-off" });
        let mut answer = Answer {
            yes: true,
            asked: 0,
        };
        let mut g = gate(&path, &mut answer);
        if pass {
            g = g.pass_media();
        }
        g.from_client(&call(1, "read", "{}"));
        let out = to_client(&g.from_server(image));
        assert_eq!(out.contains("c2VjcmV0"), pass, "{out}");
    }
}

#[test]
fn a_malformed_reply_does_not_settle_the_call() {
    let path = log("malformed");
    let mut answer = Answer {
        yes: true,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    g.from_client(&call(1, "read", "{}"));
    for bad in [
        r#"{"jsonrpc":"2.0","id":1}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{}}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":"no"}"#,
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":1.5,"message":"no"}}"#,
    ] {
        assert!(matches!(g.from_server(bad)[..], [Send::Log(_)]));
    }
    assert_eq!(g.waiting(), 1);
    to_client(&g.from_server(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#));
    assert_eq!(g.waiting(), 0);
    drop(g);
    assert_eq!(receipt::verify(&path).unwrap().count, 2);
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

#[test]
fn media_over_the_ceiling_is_named_not_cut_into_text() {
    let path = log("oversize-media");
    let writer = ReceiptWriter::open(&path).unwrap();
    let mut answer = Answer {
        yes: false,
        asked: 0,
    };
    let mut gate = Gate::new(Policy::parse(POLICY).unwrap(), writer, &mut answer).pass_media();
    let image = format!(
        r#"{{"type":"image","mimeType":"image/png","data":"{}"}}"#,
        "AAAA".repeat(200)
    );
    gate.from_client(&call(1, "read", "{}"));
    // Data about an image, shaped like a block, is not one.
    let about = r#"{"mimeType":"image/png","type":"image","width":8}"#;
    let out = gate.from_server(&format!(
        r#"{{"jsonrpc":"2.0","id":1,"result":{{"content":[{{"type":"text","text":"made"}},{image}],"structuredContent":{about}}}}}"#
    ));
    let shown = to_client(&out);
    assert!(shown.contains("media over the output ceiling"), "{shown}");
    assert!(shown.contains("made") && !shown.contains("AAAA"), "{shown}");
    assert!(shown.contains(about), "{shown}");
    assert_eq!(receipt::verify(&path).unwrap().count, 2);
}

#[test]
fn signed_urls_pass_only_for_the_tool_that_lists_the_host() {
    let url = "https://cdn.example.com/a.png?sig=aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zAcFiLoRu";
    let policy = "version: 1\ntools:\n  make:\n    mode: allow-write\n    signed_url_hosts: cdn.example.com\n  other:\n    mode: allow-write\n";
    let path = log("signed-url");
    let writer = ReceiptWriter::open(&path).unwrap();
    let mut answer = Answer {
        yes: false,
        asked: 0,
    };
    let mut gate = Gate::new(Policy::parse(policy).unwrap(), writer, &mut answer);
    for (id, tool, passes) in [(1, "make", true), (2, "other", false)] {
        gate.from_client(&call(id, tool, "{}"));
        let out = to_client(&gate.from_server(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[{{"type":"text","text":"{url}"}}]}}}}"#
        )));
        assert_eq!(out.contains(url), passes, "{out}");
    }
    gate.from_client(&call(3, "make", "{}"));
    let out = to_client(&gate.from_server(&format!(
        r#"{{"jsonrpc":"2.0","id":3,"error":{{"code":-1,"message":"{url}"}}}}"#
    )));
    assert!(out.contains("REDACTED") && !out.contains(url), "{out}");
    for bad in [
        "*.example.com",
        "https://cdn.example.com",
        "cdn.example.com:443",
        "cdn.example.com/a",
        "CDN.example.com",
        "localhost",
        "a.example.com,",
    ] {
        let text = policy.replace("cdn.example.com", bad);
        assert!(Policy::parse(&text).is_err(), "{bad}");
    }
}

#[test]
fn a_permalink_passes_only_for_the_tool_that_lists_its_host() {
    let url = "https://www.instagram.com/reel/DEaB3xYz9Qk/";
    let policy = "version: 1\ntools:\n  post:\n    mode: allow-write\n    allowed_url_path_hosts: www.instagram.com\n  other:\n    mode: allow-write\n";
    let path = log("permalink");
    let writer = ReceiptWriter::open(&path).unwrap();
    let mut answer = Answer {
        yes: false,
        asked: 0,
    };
    let mut gate = Gate::new(Policy::parse(policy).unwrap(), writer, &mut answer);
    for (id, tool, passes) in [(1, "post", true), (2, "other", false)] {
        gate.from_client(&call(id, tool, "{}"));
        let out = to_client(&gate.from_server(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[{{"type":"text","text":"{url}"}}]}}}}"#
        )));
        assert_eq!(out.contains(url), passes, "{out}");
    }
}

fn logged(out: &[Send]) -> &str {
    match out {
        [Send::Log(line)] => line,
        other => panic!("expected one log line, got {other:?}"),
    }
}

#[test]
fn a_dropped_server_message_says_why() {
    let path = log("server-reasons");
    let mut answer = Answer {
        yes: false,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    let long_id = format!(
        r#"{{"jsonrpc":"2.0","id":"{}","method":"ping"}}"#,
        "a ".repeat(129)
    );
    for (line, why) in [
        ("nonsense", "dropped invalid JSON from the server"),
        ("[]", "dropped invalid JSON from the server"),
        (
            r#"{"id":1,"result":{}}"#,
            "dropped a server message that is not 2.0",
        ),
        (
            r#"{"jsonrpc":"2.0","result":{}}"#,
            "dropped a server response with no id",
        ),
        (
            r#"{"jsonrpc":"2.0","id":1}"#,
            "dropped a malformed server response",
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":1.5,"message":"x"}}"#,
            "dropped a malformed server response",
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            "dropped an unrequested server response",
        ),
        (
            r#"{"jsonrpc":"2.0","method":"ping","result":{}}"#,
            "dropped a server message: it is both a request and a response",
        ),
        (
            r#"{"jsonrpc":"2.0","method":7}"#,
            "dropped a server message: its method is not a string",
        ),
        (
            r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
            "dropped a server message: its id is not acceptable",
        ),
        (
            long_id.as_str(),
            "dropped a server message: its id is not acceptable",
        ),
        (
            r#"{"jsonrpc":"2.0","id":"token=abc123","method":"ping"}"#,
            "dropped a server message: its id is not acceptable",
        ),
        (
            r#"{"jsonrpc":"2.0","method":"notifications/unknown"}"#,
            "dropped a server message: its notification is not allowed",
        ),
    ] {
        assert_eq!(logged(&g.from_server(line)), why, "{line}");
    }

    let ping = |id: usize| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);
    for id in 0..MAX_PENDING {
        assert!(matches!(g.from_server(&ping(id))[..], [Send::Client(_)]));
    }
    assert_eq!(
        logged(&g.from_server(&ping(MAX_PENDING))),
        "dropped a server message: too many pings are unanswered"
    );
}

#[test]
fn a_refused_client_message_says_why() {
    let path = log("client-reasons");
    let mut answer = Answer {
        yes: false,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    assert!(forwarded(&g.from_client(
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/list"}"#
    )));
    for (line, code, why) in [
        ("nonsense", "-32700", "not one strict JSON object"),
        (r#"{"id":{},"method":"ping"}"#, "-32600", "invalid id"),
        (r#"{"id":1,"method":7}"#, "-32600", "invalid method"),
        (
            r#"{"id":9,"method":"ping"}"#,
            "-32600",
            "id is already in use",
        ),
        (
            r#"{"id":1,"method":"unknown/method"}"#,
            "-32601",
            "method is not allowed through",
        ),
        (
            r#"{"id":1,"method":"tools/call","params":{"name":""}}"#,
            "-32602",
            "tools/call needs a tool name",
        ),
        (
            r#"{"id":1,"method":"tools/call","params":{"name":"read","arguments":[]}}"#,
            "-32602",
            "arguments must be an object",
        ),
    ] {
        let out = g.from_client(line);
        let reply = Json::parse(&to_client(&out)).unwrap();
        let error = reply.get("error").unwrap();
        assert_eq!(
            error.get("code"),
            Some(&Json::Number(code.into())),
            "{line}: {out:?}"
        );
        let message = error.get("message").and_then(Json::as_str).unwrap();
        assert!(message.contains(why), "{line}: {message}");
    }
    assert_eq!(
        logged(&g.from_client(r#"{"id":1,"result":{}}"#)),
        "dropped an unrequested client response"
    );
    assert_eq!(
        logged(&g.from_client(r#"{"method":"tools/call"}"#)),
        "dropped `tools/call` sent as a notification"
    );
}

#[test]
fn a_call_the_gate_stops_says_why() {
    let path = log("why");
    let mut answer = Answer {
        yes: false,
        asked: 0,
    };
    let mut g = gate(&path, &mut answer);
    let bob = r#"{"to":"bob@example.org"}"#;
    // The reply, and whether it is marked as an error.
    let mut stopped = |id, tool: &str, arguments: &str| {
        let out = to_client(&g.from_client(&call(id, tool, arguments)));
        let failed = out.contains(r#""isError":true"#);
        (out, failed)
    };
    let long = format!(
        r#"{{"to":"bob@example.org","text":"{}"}}"#,
        "a".repeat(20_000)
    );
    for (id, tool, arguments, why, is_error) in [
        (1, "unlisted", "{}", "policy denies `unlisted`", true),
        (
            2,
            "preview",
            "{}",
            "dry run: `preview` was not executed",
            false,
        ),
        (3, "send", bob, "`send` was not approved (after ", true),
        (
            4,
            "send",
            &long,
            "`send` arguments are too large to show for approval",
            true,
        ),
    ] {
        let (out, failed) = stopped(id, tool, arguments);
        assert!(out.contains(why), "{why}: {out}");
        assert_eq!(failed, is_error, "{out}");
    }
    drop(g);
    // Nobody is asked about what cannot be shown.
    assert_eq!(answer.asked, 1);

    // A counts file that cannot be read admits nothing, and says so.
    let counts = log("why-counts");
    fs::write(&counts, "damaged").unwrap();
    let path = log("why-shared");
    let mut g = gate(&path, &mut answer).shared_caps(counts.clone());
    let out = to_client(&g.from_client(&call(1, "read", "{}")));
    assert!(
        out.contains("cannot count calls to `read`: the counts file is damaged"),
        "{out}"
    );
    assert!(out.contains(r#""isError":true"#), "{out}");
}
