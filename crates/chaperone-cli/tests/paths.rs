//! The default policy, counts and receipts under `HOME`, old places and new.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MACOS: bool = cfg!(target_os = "macos");
const OLD_CONFIG: &str = if MACOS {
    "Library/Application Support/ac.zeo/chaperone"
} else {
    ".config/chaperone"
};
const OLD_STATE: &str = if MACOS {
    "Library/Logs/ac.zeo/chaperone"
} else {
    ".local/state/chaperone"
};
const NEW_CONFIG: &str = ".config/ac.zeo/chaperone";
const NEW_STATE: &str = if MACOS {
    "Library/Application Support/ac.zeo.chaperone"
} else {
    ".local/share/ac.zeo/chaperone"
};
const NEW_LOGS: &str = if MACOS {
    "Library/Logs/ac.zeo/chaperone"
} else {
    ".local/state/ac.zeo/chaperone/logs"
};
/// One call of `say` in an hour, so a second one shows whether it was counted.
const POLICY: &str = "version: 1\ndefault: deny\nlimits:\n  max_calls: 1\n  \
                      window_seconds: 3600\ntools:\n  say:\n    mode: allow-write\n";

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir =
            std::env::temp_dir().join(format!("chaperone-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Home(dir.canonicalize().unwrap())
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.0.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn chaperone(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_chaperone"))
            .args(args)
            .env("HOME", &self.0)
            .output()
            .unwrap()
    }

    /// Whether `say` ran, and what was said about it.
    fn say(&self, argument: &str) -> (bool, String) {
        let out = self.chaperone(&["run", "--tool", "say", "--", "/bin/echo", argument]);
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn counts(&self, dir: &str) -> usize {
        std::fs::read_dir(self.0.join(dir)).map_or(0, |entries| {
            entries
                .filter(|e| {
                    let name = e.as_ref().unwrap().file_name();
                    let name = name.to_str().unwrap();
                    name.starts_with("caps-") && name.len() == 69
                })
                .count()
        })
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn policy_in(home: &Home, dir: &str) -> PathBuf {
    home.0.join(Path::new(dir)).join("chaperone.yaml")
}

#[test]
fn the_new_places_are_used_when_nothing_is_old() {
    let home = Home::new("new");
    home.write(&format!("{NEW_CONFIG}/chaperone.yaml"), POLICY);
    let (ran, said) = home.say("a");
    assert!(ran, "{said}");
    assert!(!said.contains("deprecated"), "{said}");
    assert_eq!(home.counts(NEW_STATE), 1);
    assert_eq!(home.counts(OLD_STATE), 0);
}

#[test]
fn an_old_policy_still_applies_and_is_named_as_deprecated() {
    let home = Home::new("old");
    home.write(&format!("{OLD_CONFIG}/chaperone.yaml"), POLICY);
    let (ran, said) = home.say("a");
    assert!(ran, "{said}");
    assert!(said.contains("chaperone migrate-paths"), "{said}");
}

#[test]
fn a_new_policy_that_cannot_be_read_does_not_fall_back() {
    let home = Home::new("broken");
    home.write(&format!("{OLD_CONFIG}/chaperone.yaml"), POLICY);
    home.write(&format!("{NEW_CONFIG}/chaperone.yaml"), "not a policy");
    let (ran, said) = home.say("a");
    assert!(!ran, "{said}");
}

#[test]
fn migrating_copies_the_policy_and_keeps_what_was_counted() {
    let home = Home::new("migrate");
    home.write(&format!("{OLD_CONFIG}/chaperone.yaml"), POLICY);
    assert!(home.say("a").0);
    let out = home.chaperone(&["migrate-paths"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(policy_in(&home, NEW_CONFIG)).unwrap(),
        POLICY
    );
    assert!(policy_in(&home, OLD_CONFIG).exists());
    let (ran, said) = home.say("b");
    assert!(!ran, "the cap was started again: {said}");
    assert!(!said.contains("deprecated"), "{said}");

    let again = home.chaperone(&["migrate-paths"]);
    assert_eq!(
        String::from_utf8_lossy(&again.stdout),
        "nothing to migrate\n"
    );
}

#[test]
fn counts_from_an_earlier_version_still_count_and_are_migrated() {
    let home = Home::new("counts");
    home.write(&format!("{OLD_CONFIG}/chaperone.yaml"), POLICY);
    assert!(home.say("a").0);
    // Put them where v0.0.3 kept them.
    std::fs::create_dir_all(home.0.join(OLD_STATE)).unwrap();
    for entry in std::fs::read_dir(home.0.join(NEW_STATE)).unwrap() {
        let entry = entry.unwrap();
        let to = home.0.join(OLD_STATE).join(entry.file_name());
        std::fs::rename(entry.path(), to).unwrap();
    }
    let (ran, said) = home.say("b");
    assert!(!ran, "the cap was started again: {said}");
    assert_eq!(home.counts(NEW_STATE), 0);

    assert!(home.chaperone(&["migrate-paths"]).status.success());
    let (ran, said) = home.say("c");
    assert!(!ran, "the cap was started again: {said}");
}

#[test]
fn every_way_of_naming_the_default_policy_counts_in_one_place() {
    for migrate_first in [false, true] {
        let home = Home::new(if migrate_first {
            "named-after"
        } else {
            "named"
        });
        home.write(&format!("{OLD_CONFIG}/chaperone.yaml"), POLICY);
        let old = policy_in(&home, OLD_CONFIG);
        let new = policy_in(&home, NEW_CONFIG);
        let named = |policy: &Path, argument: &str| {
            let policy = policy.to_str().unwrap();
            let args = [
                "run",
                "--tool",
                "say",
                "--policy",
                policy,
                "--",
                "/bin/echo",
                argument,
            ];
            home.chaperone(&args).status.success()
        };
        if migrate_first {
            assert!(home.chaperone(&["migrate-paths"]).status.success());
        }
        // A wrapper written before still names the old path.
        assert!(named(&old, "a"));
        if !migrate_first {
            assert!(home.chaperone(&["migrate-paths"]).status.success());
        }
        assert!(!home.say("b").0, "the default policy had its own count");
        assert!(!named(&new, "c"), "the new path had its own count");
        assert!(!named(&old, "d"));

        std::fs::remove_file(&old).unwrap();
        assert!(
            !home.say("e").0,
            "removing the old policy started the cap again"
        );
    }
}

#[test]
fn a_linked_old_policy_keeps_its_count_once_removed() {
    // The folder linked, which is copied, or the file, which is linked by hand.
    for folder in [true, false] {
        let home = Home::new(if folder {
            "linked-folder"
        } else {
            "linked-file"
        });
        home.write("real/chaperone.yaml", POLICY);
        let old = policy_in(&home, OLD_CONFIG);
        let (link, target) = if folder {
            (old.parent().unwrap().to_path_buf(), home.0.join("real"))
        } else {
            (old.clone(), home.0.join("real/chaperone.yaml"))
        };
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(home.say("a").0);

        let migrated = home.chaperone(&["migrate-paths"]);
        assert_eq!(migrated.status.success(), folder, "{migrated:?}");
        if !folder {
            let new = policy_in(&home, NEW_CONFIG);
            std::fs::create_dir_all(new.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&target, new).unwrap();
        }
        std::fs::remove_file(&link).unwrap();
        let (ran, said) = home.say("b");
        assert!(!ran, "the cap was started again: {said}");
    }
}

#[test]
fn migrating_never_replaces_a_new_policy() {
    let home = Home::new("keep");
    home.write(&format!("{OLD_CONFIG}/chaperone.yaml"), POLICY);
    home.write(&format!("{NEW_CONFIG}/chaperone.yaml"), "mine");
    assert!(home.chaperone(&["migrate-paths"]).status.success());
    assert_eq!(
        std::fs::read_to_string(policy_in(&home, NEW_CONFIG)).unwrap(),
        "mine"
    );
}

#[test]
fn migrating_refuses_a_linked_policy() {
    let home = Home::new("link");
    home.write("mine.yaml", POLICY);
    let old = policy_in(&home, OLD_CONFIG);
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(home.0.join("mine.yaml"), &old).unwrap();
    let out = home.chaperone(&["migrate-paths"]);
    assert!(!out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("run `chaperone migrate-paths` again"),
        "{said}"
    );
    assert!(!policy_in(&home, NEW_CONFIG).exists());
}

#[test]
fn migrating_copies_receipt_logs_and_replaces_none() {
    let home = Home::new("receipts");
    // Up to v0.0.3 the logs sat beside the counts.
    home.write(&format!("{OLD_STATE}/receipts-1-1.jsonl"), "one");
    home.write(&format!("{OLD_STATE}/receipts-2-2.jsonl"), "old two");
    // On macOS that is still where logs go, so there is nothing to copy.
    if !MACOS {
        home.write(&format!("{NEW_LOGS}/receipts-2-2.jsonl"), "new two");
    }

    let out = home.chaperone(&["migrate-paths"]);
    assert!(out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stdout);
    let read =
        |dir: &str, name: &str| std::fs::read_to_string(home.0.join(dir).join(name)).unwrap();
    assert_eq!(read(NEW_LOGS, "receipts-1-1.jsonl"), "one");
    assert_eq!(read(OLD_STATE, "receipts-1-1.jsonl"), "one");
    assert_eq!(read(OLD_STATE, "receipts-2-2.jsonl"), "old two");
    if MACOS {
        assert_eq!(said, "nothing to migrate\n");
    } else {
        assert_eq!(read(NEW_LOGS, "receipts-2-2.jsonl"), "new two");
        assert!(said.contains("The old files are still there"), "{said}");
    }
}

#[test]
fn a_copy_that_fails_is_reported_and_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;

    let home = Home::new("unwritable");
    let counts = format!("caps-{}", "a".repeat(64));
    home.write(&format!("{OLD_STATE}/{counts}"), "counted");
    let state = home.0.join(NEW_STATE);
    std::fs::create_dir_all(&state).unwrap();
    let mode = |mode| std::fs::set_permissions(&state, std::fs::Permissions::from_mode(mode));
    mode(0o500).unwrap();
    let out = home.chaperone(&["migrate-paths"]);
    mode(0o700).unwrap();

    assert!(!out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("cannot copy "), "{said}");
    assert!(said.contains(&counts), "{said}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(std::fs::read_dir(&state).unwrap().count(), 0);
    assert_eq!(
        std::fs::read_to_string(home.0.join(OLD_STATE).join(&counts)).unwrap(),
        "counted"
    );
}

#[test]
fn a_home_that_is_unset_or_relative_is_refused() {
    let dir = Home::new("no-home");
    for value in [None, Some("here")] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chaperone"));
        command
            .args(["run", "--tool", "say", "--", "/usr/bin/touch", "ran"])
            .current_dir(&dir.0);
        match value {
            Some(home) => command.env("HOME", home),
            None => command.env_remove("HOME"),
        };
        let out = command.output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{value:?}: {said}");
        assert!(said.contains("HOME is not set"), "{value:?}: {said}");
        assert!(!dir.0.join("ran").exists(), "{value:?}");
    }
}
