use chaperone_core::policy::{Decision, Effect, Policy};

const GOOD: &str = "# example
version: 1
limits:
  max_output_bytes: 1000
tools:
  read_file:
    mode: read-only   # trailing comment
    max_output_bytes: 10
  send_email:
    mode: confirm
  preview:
    mode: dry-run
  write_note:
    mode: allow-write
  drop_table:
    mode: deny
";

#[test]
fn decisions_per_mode() {
    let p = Policy::parse(GOOD).unwrap();
    use Decision::*;
    assert_eq!(p.decide("read_file", Effect::Read), Allow);
    assert_eq!(p.decide("read_file", Effect::Write), Deny);
    assert_eq!(p.decide("read_file", Effect::Unknown), Deny);
    assert_eq!(p.decide("send_email", Effect::Write), RequireConfirmation);
    assert_eq!(p.decide("preview", Effect::Write), DryRun);
    assert_eq!(p.decide("write_note", Effect::Write), Allow);
    assert_eq!(p.decide("drop_table", Effect::Read), Deny);
    assert_eq!(p.for_tool("read_file").max_output_bytes, 10);
    assert_eq!(p.for_tool("send_email").max_output_bytes, 1000);
}

#[test]
fn unknown_tools_are_denied() {
    for p in [Policy::parse(GOOD).unwrap(), Policy::deny_all()] {
        for name in ["other", "Send_Email", "send_email ", ""] {
            assert_eq!(p.decide(name, Effect::Read), Decision::Deny);
        }
    }
}

#[test]
fn default_can_relax_only_to_read_only_or_confirm() {
    let p = Policy::parse("version: 1\ndefault: read-only\n").unwrap();
    assert_eq!(p.decide("x", Effect::Read), Decision::Allow);
    assert_eq!(p.decide("x", Effect::Write), Decision::Deny);
    for mode in ["allow-write", "dry-run", "yes"] {
        assert!(Policy::parse(&format!("version: 1\ndefault: {mode}\n")).is_err());
    }
}

#[test]
fn anything_unclear_rejects_the_whole_file() {
    let t = "version: 1\ntools:\n  a:\n";
    let bad = [
        String::new(),
        "tools:\n  a:\n    mode: deny\n".into(),
        "version: 2\n".into(),
        "version: \"1\"\n".into(),
        "version: 1\nversion: 1\n".into(),
        "version: 1\nextra: x\n".into(),
        "version: 1\ntools:\n".into(),
        "version: 1\nlimits:\n".into(),
        "version: 1\ntools: {}\n".into(),
        "version: 1\n---\n".into(),
        "version: 1\n\tdefault: deny\n".into(),
        "version: 1\n  mode: allow-write\n".into(),
        "version: 1\nlimits:\n  max_output_bytes: 0\n".into(),
        "version: 1\nlimits:\n  max_output_bytes: +5\n".into(),
        "version: 1\nlimits:\n  max_output_bytes: 999999999999\n".into(),
        t.into(),
        format!("{t}    mode: Allow-Write\n"),
        format!("{t}    mode: allow-write#x\n"),
        format!("{t}    mode: deny\n    mode: allow-write\n"),
        format!("{t}    mode: deny\n  a:\n    mode: allow-write\n"),
        format!("{t}    mode: deny\n    mod: x\n"),
        format!("{t}      mode: allow-write\n"),
        format!("{t}    mode: &m allow-write\n"),
        "version: 1\ntools:\n  \"a\":\n    mode: deny\n".into(),
        "version: 1\ntools:\n    mode: allow-write\n".into(),
    ];
    for text in bad {
        assert!(Policy::parse(&text).is_err(), "accepted: {text:?}");
    }
}

#[test]
fn missing_file_is_an_error() {
    assert!(Policy::load("/nonexistent/chaperone.yaml".as_ref()).is_err());
}

#[test]
fn shipped_example_loads() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/chaperone.yaml");
    Policy::load(path.as_ref()).unwrap();
}
