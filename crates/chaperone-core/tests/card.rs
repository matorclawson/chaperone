use chaperone_core::card::{visible, Approval, MAX_PREVIEW_CHARS};

#[test]
fn characters_that_would_hide_or_reorder_text_are_written_out() {
    for c in [
        '\0',
        '\r',
        '\t',
        '\x1b',
        '\u{7f}',
        '\u{9b}',
        '\u{ad}',
        '\u{200b}',
        '\u{200f}',
        '\u{2028}',
        '\u{202e}',
        '\u{2066}',
        '\u{3164}',
        '\u{fe0f}',
        '\u{feff}',
        '\u{e0041}',
    ] {
        let shown = visible(&format!("a{c}b"));
        assert_eq!(shown, format!("a\\u{{{:x}}}b", u32::from(c)));
    }
    let plain = "two\nlines, é, 漢, 🙂";
    assert_eq!(visible(plain), plain);
}

#[test]
fn a_call_that_cannot_be_shown_whole_gets_no_card() {
    let card = |arguments: &str| Approval::new("send", arguments, "0", 1);
    let room = MAX_PREVIEW_CHARS - card("").unwrap().preview.chars().count();
    // Characters are counted, not bytes.
    let full = card(&"é".repeat(room)).unwrap();
    assert_eq!(full.preview.chars().count(), MAX_PREVIEW_CHARS);
    assert!(card(&"é".repeat(room + 1)).is_none());
    // The limit is on what is shown, which an escape makes longer.
    assert!(card(&"\u{202e}".repeat(room / 2)).is_none());
}

#[test]
fn neither_the_tool_name_nor_the_arguments_reach_the_terminal_raw() {
    let card = Approval::new("send\x1b[2J", "{\"to\":\"\u{202e}\"}\r\nyes", "abc", 1).unwrap();
    assert_eq!(card.operation_id, "send\\u{1b}[2J");
    assert_eq!(card.request_digest, "sha256:abc");
    let terminal = card.terminal();
    assert!(!terminal.contains("\x1b[2J"));
    assert!(!terminal.contains('\u{202e}') && !terminal.contains('\r'));
    // A new line in the arguments stays inside the card's frame.
    assert!(terminal.contains("\x1b[33m│\x1b[0m yes\n"), "{terminal:?}");
}
