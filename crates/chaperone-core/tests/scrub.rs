use chaperone_core::scrub::{redact, redact_allowing, scrub, UrlHosts, TRUNCATION_MARKER};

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

#[test]
fn a_listed_host_keeps_only_its_random_looking_query() {
    let hosts = UrlHosts {
        signed_query: vec!["cdn.example.com".to_string()],
        path: Vec::new(),
    };
    let random = "aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zAcFiLoRu";
    let kept = |text: String| assert_eq!(redact_allowing(&text, &hosts), text);
    let cut = |text: String| {
        let out = redact_allowing(&text, &hosts);
        assert!(out.contains("[REDACTED:"), "{out}");
    };
    let signed = format!("https://cdn.example.com/a.png?sig={random}&w=8");
    assert!(redact(&signed).contains("[REDACTED:"));
    assert_eq!(
        redact_allowing(&signed, &UrlHosts::default()),
        redact(&signed)
    );
    kept(signed.clone());
    kept(format!("see ({signed}) and \"{signed}\""));
    // The host must be exactly the one listed, over https.
    for url in [
        "http://cdn.example.com/a",
        "https://example.com/a",
        "https://x.cdn.example.com/a",
        "https://cdn.example.com.evil.test/a",
        "https://cdn.example.com@evil.test/a",
        "https://user@cdn.example.com/a",
        "https://cdn.example.com:8443/a",
        "https://evil.test/a?u=https://cdn.example.com/a",
    ] {
        cut(format!("{url}?sig={random}"));
    }
    // Only the query: not the path, the fragment or text after the URL.
    cut(format!("https://cdn.example.com/{random}"));
    cut(format!("https://cdn.example.com/a?w=8#{random}"));
    cut(format!("https://cdn.example.com/a?w=8 {random}"));
    for close in [")", "]", "}", "'", "`", "|", ",", ";"] {
        cut(format!("(https://cdn.example.com/a?w=8{close}{random}"));
        cut(format!("(https://cdn.example.com/a{close}?{random}"));
    }
    // A wider random-looking run around a JWT is still redacted whole.
    let wide = format!("{random}=eyJhbGci.eyJzdWIi.c2ln");
    assert_eq!(redact(&wide), "[REDACTED:high-entropy]");
    // Every other detector still applies inside the query.
    for secret in [
        "token=abc123",
        "k=ghp_abcdefgh12345678",
        "k=eyJhbGci.eyJzdWIi.c2ln",
        "to=someone@example.com",
        "card=4111111111111111",
    ] {
        cut(format!("https://cdn.example.com/a?{secret}"));
    }
}

#[test]
fn a_listed_host_keeps_only_its_random_looking_path() {
    let hosts = UrlHosts {
        signed_query: Vec::new(),
        path: vec!["www.instagram.com".to_string()],
    };
    let link = "https://www.instagram.com/reel/DEaB3xYz9Qk/";
    assert!(redact(link).contains("[REDACTED:"));
    assert_eq!(redact_allowing(link, &hosts), link);
    let random = "aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zAcFiLoRu";
    for text in [
        format!("http://www.instagram.com/{random}"),
        format!("https://instagram.com/{random}"),
        format!("https://www.instagram.com.evil.example/{random}"),
        format!("https://user@www.instagram.com/{random}"),
        format!("https://evil.example/?u=https://www.instagram.com/{random}"),
        // The query and the fragment are not the path.
        format!("https://www.instagram.com/p?k={random}"),
        format!("https://www.instagram.com/p#{random}"),
        // Other rules still apply inside a path.
        "https://www.instagram.com/token=hunter2".to_string(),
        "https://www.instagram.com/ghp_abcdefghijklmnop".to_string(),
    ] {
        let out = redact_allowing(&text, &hosts);
        assert!(out.contains("[REDACTED:"), "{out}");
    }
}

#[test]
fn a_listed_path_runs_through_semicolons_and_commas() {
    let hosts = UrlHosts {
        signed_query: Vec::new(),
        path: vec!["example.com".to_string()],
    };
    let random = "aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zAcFiLoRu";
    for mark in [";", ",", "@", "!", "$", "*"] {
        let link = format!("https://example.com/a{mark}{random}");
        assert_eq!(redact_allowing(&link, &hosts), link);
    }
    for text in [
        // Another host's URL joined on is not this path.
        format!("https://example.com/a,https://evil.example/{random}"),
        format!("https://example.com/a;http://evil.example/{random}"),
        // What closes a link or a sentence's quote still ends it.
        format!("(https://example.com/a){random}"),
        format!("\"https://example.com/a\"{random}"),
        format!("https://example.com/a,b?k={random}"),
    ] {
        let out = redact_allowing(&text, &hosts);
        assert!(out.contains("[REDACTED:"), "{out}");
    }
}
