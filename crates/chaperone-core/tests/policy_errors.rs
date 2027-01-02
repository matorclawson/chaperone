//! A refused policy says which line is at fault and why.

use std::fs;

use chaperone_core::policy::{Policy, MAX_POLICY_BYTES};

fn refused(text: &str, said: &str) {
    match Policy::parse(text) {
        Ok(_) => panic!("accepted: {text:?}"),
        Err(e) => assert_eq!(e.to_string(), said, "{text:?}"),
    }
}

#[test]
fn a_bad_limit_is_named_with_its_line() {
    for (setting, why) in [
        ("max_repeats: 0", "max_repeats must be 1..=10000"),
        ("max_calls: 10001", "max_calls must be 1..=10000"),
        ("window_seconds: 86401", "window_seconds must be 1..=86400"),
        ("max_output: 1", "unknown limit `max_output`"),
    ] {
        refused(
            &format!("version: 1\nlimits:\n  {setting}\n"),
            &format!("policy line 3: {why}"),
        );
    }
    refused(
        "version: 1\nlimits:\n  max_calls: 1\n  max_calls: 2\n",
        "policy line 4: duplicate key `max_calls`",
    );
}

#[test]
fn a_bad_tool_setting_is_named_with_its_line() {
    let hosts = "signed_url_hosts takes lowercase host names";
    let mut cases = vec![
        ("effect: delete", "effect must be read or write"),
        ("colour: red", "unknown tool setting `colour`"),
        (
            "allowed_url_path_hosts: example",
            "allowed_url_path_hosts takes lowercase host names",
        ),
        (
            "approval_dir: here",
            "approval_dir must be an absolute path",
        ),
    ];
    let bad_hosts: Vec<String> = [
        "localhost",
        "Example.com",
        "*.example.com",
        "https://example.com",
        "example.com:443",
        "example.com/a",
        "-a.example.com",
        "a-.example.com",
        "a..example.com",
        "example.com,",
    ]
    .iter()
    .map(|host| format!("signed_url_hosts: {host}"))
    .collect();
    cases.extend(bad_hosts.iter().map(|setting| (setting.as_str(), hosts)));
    for (setting, why) in cases {
        refused(
            &format!("version: 1\ntools:\n  t:\n    {setting}\n"),
            &format!("policy line 4: {why}"),
        );
    }
    refused(
        "version: 1\ntools:\n  t:\n    effect: read\n    effect: write\n",
        "policy line 5: duplicate key `effect`",
    );
    refused(
        "version: 1\ntools:\n  t:\n    effect: read\n",
        "policy line 3: tool `t` has no mode",
    );
}

#[test]
fn a_file_that_is_too_large_or_not_text_is_not_loaded() {
    let path = std::env::temp_dir().join(format!("chaperone-{}-policy.yaml", std::process::id()));
    let said = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        Policy::load(&path).map(drop).map_err(|e| e.to_string())
    };
    // Comments are valid, so only the size can refuse the larger file.
    let mut large = b"version: 1\n".to_vec();
    large.resize(MAX_POLICY_BYTES + 1, b'#');
    let large_said = said(&large);
    let binary_said = said(b"version: 1\n\xff\n");
    fs::remove_file(&path).unwrap();
    assert_eq!(large_said, Err("policy line 0: file is too large".into()));
    assert_eq!(binary_said, Err("policy line 0: file is not UTF-8".into()));
}

#[test]
fn a_badly_formed_line_is_named_with_its_number() {
    for (line, why) in [
        (
            "\tdefault: deny",
            "control characters and tabs are not allowed",
        ),
        ("default", "expected `key: value` or `key:`"),
        ("a key: 1", "keys may use letters, digits and _ . - /"),
        ("default:deny", "expected a space after `:`"),
        (
            "default: allow-write",
            "default must be deny, read-only or confirm",
        ),
        (
            "default: dry-run",
            "default must be deny, read-only or confirm",
        ),
        ("colour: red", "unknown or malformed key `colour`"),
        ("tools: t", "unknown or malformed key `tools`"),
        ("version: 1", "duplicate key `version`"),
        ("  mode: deny", "unexpected indentation, key or value"),
    ] {
        refused(
            &format!("version: 1\n{line}\n"),
            &format!("policy line 2: {why}"),
        );
    }
    refused(
        "version: 2\n",
        "policy line 1: only `version: 1` is supported",
    );
}

#[test]
fn a_bad_tool_entry_is_named_with_its_line() {
    for (tools, line, why) in [
        ("    mode: deny\n", 3, "setting outside a tool"),
        ("  t:\n    mode: allow\n", 4, "unknown mode `allow`"),
        ("  t:\n  t:\n", 4, "duplicate tool `t`"),
        (
            "  t:\n      mode: deny\n",
            4,
            "unexpected indentation, key or value",
        ),
        (
            "  t:\n    mode: confirm\n    approval_dir: /a\n",
            3,
            "tool `t` needs mode confirm, approval_signers and approval_dir together",
        ),
    ] {
        refused(
            &format!("version: 1\ntools:\n{tools}"),
            &format!("policy line {line}: {why}"),
        );
    }
}

#[test]
fn a_policy_that_is_missing_a_part_says_which() {
    for (text, why) in [
        ("default: deny\n", "missing `version: 1`"),
        ("version: 1\nlimits:\n", "`limits:` is empty"),
        ("version: 1\ntools:\n", "`tools:` is empty"),
    ] {
        refused(text, &format!("policy line 0: {why}"));
    }
    let gone = std::env::temp_dir().join(format!("chaperone-{}-no-policy", std::process::id()));
    let why = Policy::load(&gone).map(drop).unwrap_err().to_string();
    let said = format!("policy line 0: cannot read {}: ", gone.display());
    assert!(why.starts_with(&said), "{why}");
}
