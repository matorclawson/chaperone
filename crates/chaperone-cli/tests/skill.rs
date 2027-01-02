//! `chaperone wrap-skill`, end to end.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chaperone-{}-skill-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("it's a skill/scripts")).unwrap();
        fs::write(
            dir.join("chaperone.yaml"),
            "version: 1\ntools:\n  mail_say.sh:\n    mode: allow-write\n  mail_drop.sh:\n    mode: deny\n",
        )
        .unwrap();
        Self(dir)
    }

    fn script(&self, name: &str, body: &str, mode: u32) {
        let path = self.0.join("it's a skill/scripts").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn wrap(&self, out: &Path) -> Output {
        Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(["wrap-skill", "it's a skill", "--name", "mail", "--policy"])
            .args(["chaperone.yaml", "--out"])
            .arg(out)
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .output()
            .unwrap()
    }

    fn call(&self, args: &[&str]) -> Output {
        Command::new(self.0.join("out/skill"))
            .args(args)
            // Not where it was wrapped from.
            .current_dir("/")
            .env("HOME", &self.0)
            .output()
            .unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_script_is_run_through_the_gate_with_its_arguments_unchanged() {
    let dir = Dir::new("run");
    dir.script(
        "say.sh",
        "printf '<%s>' \"$@\"; echo password=hunter2; exit 3",
        0o755,
    );
    dir.script("drop.sh", "touch \"$HOME/dropped\"", 0o755);
    dir.script("notes.txt", "", 0o644);
    let made = dir.wrap(Path::new("out"));
    assert!(made.status.success(), "{:?}", made);
    let guide = fs::read_to_string(dir.0.join("out/SKILL.md")).unwrap();
    assert!(guide.contains("`mail_say.sh`") && !guide.contains("notes"));

    let out = dir.call(&["say.sh", "", "a b", "-n", "'\"$HOME`;\n", "é"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(
        stdout.starts_with("<><a b><-n><'\"$HOME`;\n><é>"),
        "{stdout}"
    );
    assert!(!stdout.contains("hunter2"), "{stdout}");

    assert_eq!(dir.call(&["drop.sh"]).status.code(), Some(126));
    assert!(!dir.0.join("dropped").exists());
    assert_eq!(dir.call(&["notes.txt"]).status.code(), Some(2));
    assert_eq!(dir.call(&[]).status.code(), Some(2));
}

#[test]
fn nothing_is_written_over_or_left_behind() {
    let dir = Dir::new("refused");
    let refused = |out: &str| {
        let made = dir.wrap(Path::new(out));
        assert_eq!(made.status.code(), Some(2), "{made:?}");
    };
    // No scripts yet.
    refused("out");
    dir.script("say.sh", "true", 0o755);
    fs::create_dir(dir.0.join("out")).unwrap();
    fs::write(dir.0.join("out/SKILL.md"), "mine").unwrap();
    refused("out");
    assert_eq!(
        fs::read_to_string(dir.0.join("out/SKILL.md")).unwrap(),
        "mine"
    );
    assert!(!dir.0.join("out/skill").exists());
    symlink(dir.0.join("elsewhere"), dir.0.join("link")).unwrap();
    refused("link");
    assert!(!dir.0.join("elsewhere").exists());
    refused("it's a skill/out");
    refused("it's a skill/scripts/out");

    for bad in ["x`y.sh", "a b.sh", "-n.sh", "x\ny.sh"] {
        dir.script(bad, "true", 0o755);
        refused("new");
        fs::remove_file(dir.0.join("it's a skill/scripts").join(bad)).unwrap();
    }
    symlink("/bin/ls", dir.0.join("it's a skill/scripts/ls")).unwrap();
    refused("new");
    assert!(!dir.0.join("new").exists());
}

#[test]
fn approval_caps_and_receipts_hold_through_the_command() {
    let dir = Dir::new("caps");
    dir.script("say.sh", "true", 0o755);
    dir.script("ask.sh", "touch \"$HOME/asked\"", 0o755);
    fs::write(
        dir.0.join("chaperone.yaml"),
        "version: 1\ntools:\n  mail_say.sh:\n    mode: allow-write\n  mail_ask.sh:\n    mode: confirm\n",
    )
    .unwrap();
    assert!(dir.wrap(Path::new("out")).status.success());

    // A new session has no terminal to ask at.
    let asked = Command::new("python3")
        .args([
            "-I",
            "-c",
            "import os, sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])",
        ])
        .arg(dir.0.join("out/skill"))
        .arg("ask.sh")
        .env("HOME", &dir.0)
        .output()
        .unwrap();
    assert_eq!(asked.status.code(), Some(126), "{asked:?}");
    assert!(!dir.0.join("asked").exists());

    for _ in 0..3 {
        assert_eq!(dir.call(&["say.sh", "same"]).status.code(), Some(0));
    }
    let out = dir.call(&["say.sh", "same"]);
    assert_eq!(out.status.code(), Some(126), "{out:?}");

    let logs = dir.0.join(if cfg!(target_os = "macos") {
        "Library/Logs/ac.zeo/chaperone"
    } else {
        ".local/state/ac.zeo/chaperone/logs"
    });
    let written: String = fs::read_dir(logs)
        .unwrap()
        .filter_map(|entry| fs::read_to_string(entry.unwrap().path()).ok())
        .collect();
    assert!(written.contains("\"mail_say.sh\""), "{written}");
}

#[test]
fn a_name_that_reads_as_another_type_stays_a_string() {
    let dir = Dir::new("name");
    dir.script("say.sh", "true", 0o755);
    let made = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args([
            "wrap-skill",
            "it's a skill",
            "--name",
            "null",
            "--out",
            "out",
        ])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let guide = fs::read_to_string(dir.0.join("out/SKILL.md")).unwrap();
    assert!(guide.starts_with("---\nname: \"null\"\n"), "{guide}");
}

#[test]
fn v2_receipts_are_written_when_the_command_asks_for_them() {
    let dir = Dir::new("v2");
    dir.script("say.sh", "true", 0o755);
    let made = Command::new(env!("CARGO_BIN_EXE_chaperone"))
        .args([
            "wrap-skill",
            "it's a skill",
            "--name",
            "mail",
            "--receipts-v2",
        ])
        .args(["--policy", "chaperone.yaml", "--out", "out"])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let out = dir.call(&["say.sh"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("receipts in"));
    let logs = dir.0.join(if cfg!(target_os = "macos") {
        "Library/Logs/ac.zeo/chaperone"
    } else {
        ".local/state/ac.zeo/chaperone/logs"
    });
    let written: String = fs::read_dir(logs)
        .unwrap()
        .filter_map(|entry| fs::read_to_string(entry.unwrap().path()).ok())
        .collect();
    assert!(written.contains("side-effect-receipt/v2"), "{written}");
}

#[test]
fn only_names_every_harness_takes_are_written() {
    let dir = Dir::new("harness");
    dir.script("say.sh", "true", 0o755);
    let wrap = |name: &str, out: &str| {
        Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(["wrap-skill", "it's a skill", "--name", name, "--out", out])
            .current_dir(&dir.0)
            .output()
            .unwrap()
    };
    let long = "a".repeat(65);
    for bad in [
        "Mail", "my_mail", "mail.v2", "-mail", "mail-", "a--b", &long,
    ] {
        let made = wrap(bad, "refused");
        assert_eq!(made.status.code(), Some(2), "{bad}: {made:?}");
        let stderr = String::from_utf8_lossy(&made.stderr);
        assert!(stderr.contains("is not a skill name"), "{bad}: {stderr}");
    }
    assert!(!dir.0.join("refused").exists());

    let made = wrap("mail-2", "mail-2");
    assert!(made.status.success() && made.stderr.is_empty(), "{made:?}");
    let guide = fs::read_to_string(dir.0.join("mail-2/SKILL.md")).unwrap();
    // The two fields every harness reads, and nothing else.
    let front: Vec<&str> = guide
        .strip_prefix("---\n")
        .and_then(|g| g.split_once("\n---\n"))
        .unwrap()
        .0
        .lines()
        .collect();
    assert_eq!(front.len(), 2, "{front:?}");
    assert_eq!(front[0], "name: \"mail-2\"");
    let about = front[1].strip_prefix("description: ").unwrap();
    assert!((1..=1024).contains(&about.len()) && !about.contains(": "));

    let made = wrap("mail", "elsewhere");
    assert!(made.status.success(), "{made:?}");
    assert!(String::from_utf8_lossy(&made.stderr).contains("should be named `mail`"));
}

#[test]
fn a_refused_skill_says_why() {
    let dir = Dir::new("why");
    let scripts = dir.0.join("it's a skill/scripts");
    let says = |out: &str, why: &str| {
        let made = dir.wrap(Path::new(out));
        let stderr = String::from_utf8_lossy(&made.stderr);
        assert_eq!(made.status.code(), Some(2), "{why}: {stderr}");
        assert!(stderr.contains(why), "{why}: {stderr}");
    };

    says("new", "scripts: no executable scripts");

    // A file that cannot be run is left out, and said to be.
    dir.script("notes.txt", "", 0o644);
    says("new", "notes.txt: not an executable file");

    symlink("/bin/ls", scripts.join("ls")).unwrap();
    says("new", "ls: a link or special file is not wrapped");
    fs::remove_file(scripts.join("ls")).unwrap();

    dir.script("a b.sh", "true", 0o755);
    says("new", "a script name must be letters, digits, _ . -");
    fs::remove_file(scripts.join("a b.sh")).unwrap();

    // `mail_` and 124 bytes make a tool name one byte over the limit.
    let long = "a".repeat(124);
    dir.script(&long, "true", 0o755);
    says("new", &format!("mail_{long}: the tool name is too long"));
    fs::remove_file(scripts.join(&long)).unwrap();

    dir.script("say.sh", "true", 0o755);
    says("it's a skill/out", "--out must be outside the skill");

    // A scripts folder that is a link is not followed.
    fs::rename(&scripts, dir.0.join("real")).unwrap();
    symlink(dir.0.join("real"), &scripts).unwrap();
    says("new", "scripts: not a directory");

    assert!(!dir.0.join("new").exists());
}

#[test]
fn a_repeated_or_missing_argument_prints_the_usage() {
    let dir = Dir::new("usage");
    dir.script("say.sh", "true", 0o755);
    let skill = "it's a skill";
    for args in [
        &[skill][..],
        &["--out", "new"],
        &[skill, "--out", "new", "--out", "other"],
        &[skill, "--out", "new", "--name", "a", "--name", "b"],
        &[skill, "--out", "new", "--receipts-v2", "--receipts-v2"],
        &[skill, "--out", "new", "--policy", "p", "--policy", "p"],
        &[skill, skill, "--out", "new"],
        &[skill, "--out", "new", "--unknown"],
        // An option is never taken for the skill's path.
        &["--unknown", "--out", "new"],
    ] {
        let made = Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .arg("wrap-skill")
            .args(args)
            .current_dir(&dir.0)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&made.stderr);
        assert_eq!(made.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(
            stderr.contains("chaperone wrap-skill"),
            "{args:?}: {stderr}"
        );
    }
    assert!(!dir.0.join("new").exists() && !dir.0.join("other").exists());
}
