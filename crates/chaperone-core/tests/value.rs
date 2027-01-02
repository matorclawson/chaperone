use chaperone_core::value::{Json, MAX_DEPTH};

fn refused(bad: &[&str]) {
    for text in bad {
        assert_eq!(Json::parse(text), None, "{text:?}");
    }
}

#[test]
fn a_key_cannot_be_given_twice_however_it_is_spelled() {
    refused(&[
        r#"{"a":1,"a":1}"#,
        r#"{"a":1,"\u0061":2}"#,
        r#"[{"x":{"a/":1,"a\/":2}}]"#,
    ]);
}

#[test]
fn nesting_stops_at_the_limit() {
    let nested = |open: &str, close: &str, n| format!("{}0{}", open.repeat(n), close.repeat(n));
    for (open, close) in [("[", "]"), (r#"{"a":"#, "}")] {
        assert!(Json::parse(&nested(open, close, MAX_DEPTH)).is_some());
        assert!(Json::parse(&nested(open, close, MAX_DEPTH + 1)).is_none());
    }
}

#[test]
fn strings_hold_no_raw_controls_and_no_half_characters() {
    refused(&[
        "\"a\nb\"",
        "\"a\0b\"",
        "{\"a\tb\":1}",
        r#""\x41""#,
        r#""\u41""#,
        r#""\u+041""#,
        r#""\udc00""#,
        r#""\ud800a""#,
        r#""\ud800\u0041""#,
        r#""open"#,
        r#""open\"#,
    ]);
}

#[test]
fn only_json_numbers_words_and_spaces_are_read() {
    refused(&[
        "-",
        "+1",
        ".5",
        "-01",
        "1e",
        "1e+",
        "0x1",
        "NaN",
        "Infinity",
        "True",
        "nul",
        "nullx",
        "'a'",
        "{a:1}",
        "{\"a\" 1}",
        "[1 2]",
        "[",
        "{",
        "\u{feff}1",
        "\u{a0}1",
        "1\u{c}",
    ]);
    // Kept as written, so what is forwarded is what was judged.
    for number in ["-0", "1.50", "1E400", "123456789012345678901234567890"] {
        assert_eq!(Json::parse(number).unwrap().encode(), number);
    }
}
