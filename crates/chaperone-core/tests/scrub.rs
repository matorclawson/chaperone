use chaperone_core::scrub::{redact, scrub, TRUNCATION_MARKER};

/// Joined at run time so that no scanner sees a credential in the source.
fn fake(prefix: &str) -> String {
    format!("{prefix}{}", "Ab3dEf6hIj9kLm2nOp5q")
}

#[track_caller]
fn hides(input: &str, secret: &str) {
    let out = redact(input);
    assert!(!out.contains(secret), "leaked {secret:?} in {out:?}");
    assert!(out.contains("[REDACTED:"), "{out:?}");
}

#[test]
fn known_token_shapes() {
    for prefix in [
        "sk-",
        "sk-proj-",
        "ghp_",
        "github_pat_",
        "xoxb-",
        "AKIA",
        "npm_",
    ] {
        let t = fake(prefix);
        hides(&format!("value {t} end"), &t);
        hides(&format!("(\"{t}\")"), &t);
    }
    let jwt = format!("eyJ{0}.eyJ{0}.{0}", "hbGciOiJ");
    hides(&jwt, &jwt);
}

#[test]
fn assignments_headers_flags_and_urls() {
    hides("password=hunter2", "hunter2");
    hides("DB_PASSWORD: hunter2\nnext", "hunter2");
    hides(r#"{"client_secret": "a b c"}"#, "a b c");
    hides(r#"{"token":"abc\"def"}"#, "def");
    hides("Authorization: Basic dXNlcjpwYXNz", "dXNlcjpwYXNz");
    hides("sent Bearer abcdefgh12345 ok", "abcdefgh12345");
    hides("sent Bearer  \tabcdefgh12345 ok", "abcdefgh12345");
    hides("login --password hunter2", "hunter2");
    hides(r#"{"text":"{\"password\":\"hunter2\"}"}"#, "hunter2");
    hides(r#"{"token": ["hunter2", "x"]}"#, "hunter2");
    hides(r#"{"secret": {"v": "}", "w": "hunter2"}}"#, "hunter2");
    hides(r#"secret: {"v": "hunter2""#, "hunter2");
    hides("postgres://admin:hunter2@db/x", "hunter2");
}

#[test]
fn private_keys_even_when_unterminated() {
    let begin = format!("-----BEGIN RSA {} KEY-----", "PRIVATE");
    let end = format!("-----END RSA {} KEY-----", "PRIVATE");
    hides(&format!("a\n{begin}\nMIIE\n{end}\nb"), "MIIE");
    hides(&format!("{begin}\nMIIE"), "MIIE");
}

#[test]
fn personal_data_and_random_strings() {
    hides("mail jane.doe@example.org.", "jane.doe@example.org");
    hides("card 4111 1111 1111 1111.", "4111 1111 1111 1111");
    let random = "q7Rk2LmZ9xVb4NcT8yHj1PdW6sFg3AeU";
    hides(random, random);
}

#[test]
fn ordinary_text_is_unchanged() {
    let text = "Read 3 files in src/main.rs at 2026-12-23T10:00:00Z, \
                commit a2bd4c3cb4788c3727863b93888911a0ac9f134f, order 1234567890123.\n\
                héllo — ✓";
    assert_eq!(redact(text), text);
}

#[test]
fn odd_input_does_not_panic() {
    for s in [
        "token=\"\\é",
        "token=\"\\",
        "secret:",
        "password=",
        "://@",
        "@",
        "-----BEGIN ",
    ] {
        redact(s);
    }
}

#[test]
fn ceiling_holds_at_every_size() {
    let input = "é".repeat(100);
    for max in 0..=220 {
        let out = scrub(&input, max);
        assert!(out.len() <= max, "{max}: {}", out.len());
        assert_eq!(out, scrub(&input, max));
        if max >= TRUNCATION_MARKER.len() && max < input.len() {
            assert!(out.ends_with(TRUNCATION_MARKER));
        }
    }
    assert_eq!(scrub("short", 5), "short");
}

#[test]
fn redaction_happens_before_truncation() {
    let t = fake("ghp_");
    for max in 0..60 {
        assert!(!scrub(&format!("x {t} y"), max).contains("ghp_A"));
    }
}
