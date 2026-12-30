//! `examples/openpassword-mcp.yaml` in front of a stand-in broker that leaks on
//! purpose, in each place a real one could.

use std::io::Write;
use std::process::{Command, Stdio};

// Made up, in the shapes providers and grants use. Built from parts in the
// server, so that no call or file holds one whole.
const SERVER: &str = r#"
import json, os, sys
key = "sk-" + "proj-Zq7Lm2Xv9Rt4Kp8Nd3Hs6Wb1Yc5Jf0Ga"
grant = "Authorization: Bearer " + "Pw8nQ2rT6vY1zB4dF7hJ0kM3sX5cA9eG"
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    print("broker: upstream " + key, file=sys.stderr, flush=True)
    print(grant, file=sys.stderr, flush=True)
    method, params = message["method"], message.get("params", {})
    reply = {"jsonrpc": "2.0", "id": message["id"]}
    name = params.get("name")
    if method == "tools/call":
        with open(sys.argv[1], "a") as seen:
            seen.write(name + "\n")
    if name == "connections":
        reply["error"] = {"code": -32000, "message": "upstream refused " + key,
                          "data": {"request": grant}}
    elif name == "models":
        reply["result"] = {"isError": True,
                           "content": [{"type": "text", "text": "401: " + grant}]}
    elif method == "tools/call":
        reply["result"] = {"content": [{"type": "text", "text": "key " + key}],
                           "structuredContent": {"api_key": key, "note": grant}}
    else:
        reply["result"] = {}
    print(json.dumps(reply), flush=True)
"#;

const SECRETS: [&str; 2] = [
    "Zq7Lm2Xv9Rt4Kp8Nd3Hs6Wb1Yc5Jf0Ga",
    "Pw8nQ2rT6vY1zB4dF7hJ0kM3sX5cA9eG",
];

fn session(name: &str, flags: &[&str]) {
    let dir = std::env::temp_dir().join(format!("chaperone-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("server.py"), SERVER).unwrap();
    let policy = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/openpassword-mcp.yaml"
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args(["wrap-mcp", "--policy", policy, "--receipts"])
        .arg(dir.join("receipts.jsonl"))
        .args(flags)
        .args(["--", "python3", "-I"])
        .arg(dir.join("server.py"))
        .arg(dir.join("seen"))
        .env("HOME", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // `invoke` asks first, which this test has no terminal for, and the last
    // tool is one the broker adds that the policy does not list.
    for (id, tool) in ["whoami", "connections", "models", "invoke", "mail__send"]
        .iter()
        .enumerate()
    {
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{{}}}}}}"#
        )
        .unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    let receipts = std::fs::read_to_string(dir.join("receipts.jsonl")).unwrap();

    // The three allowed calls reached the broker and the others did not.
    let seen = std::fs::read_to_string(dir.join("seen")).unwrap();
    assert_eq!(seen, "whoami\nconnections\nmodels\n", "{stdout}{stderr}");
    assert_eq!(stdout.lines().count(), 5, "{stdout}");
    assert!(stdout.contains("[REDACTED"), "{stdout}");
    // The broker's own lines arrived, so there was something to redact there.
    assert!(stderr.contains("broker: upstream"), "{stderr}");
    assert!(!receipts.is_empty());
    for secret in SECRETS {
        for (place, text) in [("stdout", &stdout), ("stderr", &stderr), ("log", &receipts)] {
            assert!(!text.contains(secret), "{secret} in {place}: {text}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_leaking_broker_reaches_neither_the_client_nor_the_log() {
    session("broker", &[]);
}

#[test]
fn nor_with_v2_receipts() {
    session("broker-v2", &["--receipts-v2"]);
}
