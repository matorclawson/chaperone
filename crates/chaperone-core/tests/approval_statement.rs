//! What is refused before any signature is checked.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use chaperone_core::approval::verify_and_consume;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("chaperone-{}-statement-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join("signers"), "").unwrap();
        fs::set_permissions(dir.join("signers"), fs::Permissions::from_mode(0o600)).unwrap();
        Self(dir)
    }

    /// The refusal for tool `publish` and the hash `h`.
    fn refusal(&self) -> String {
        verify_and_consume(&self.0.join("signers"), &self.0, "publish", "h").unwrap_err()
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        fs::write(self.0.join(name), bytes).unwrap();
    }

    fn used_nothing(&self) -> bool {
        fs::read_dir(&self.0)
            .unwrap()
            .all(|e| !e.unwrap().path().to_string_lossy().ends_with(".used"))
    }
}

const GOOD: &str = r#"{"approval_id":"ep-1","input_sha256":"h","not_after":"2999-01-01T00:00:00Z","not_before":"2000-01-01T00:00:00Z","schema":"chaperone.approval/v1","signer_id":"operator","tool":"publish"}"#;

#[test]
fn both_files_must_be_there_and_small() {
    let dir = Dir::new("files");
    fs::create_dir(dir.0.join("h.json")).unwrap();
    assert_eq!(dir.refusal(), "the statement is missing or not a file");
    fs::remove_dir(dir.0.join("h.json")).unwrap();

    dir.write("h.json", GOOD.as_bytes());
    assert_eq!(dir.refusal(), "the signature is missing or not a file");
    dir.write("h.json.sig", &vec![b'a'; 16 * 1024 + 1]);
    assert_eq!(dir.refusal(), "the signature is too large");
    dir.write("h.json.sig", b"x");
    dir.write("h.json", &vec![b'a'; 4097]);
    assert_eq!(dir.refusal(), "the statement is too large");
    assert!(dir.used_nothing());
}

#[test]
fn a_statement_must_say_exactly_this_call() {
    let dir = Dir::new("fields");
    dir.write("h.json.sig", b"x");
    let refused = |bytes: &[u8], why: &str| {
        dir.write("h.json", bytes);
        let said = dir.refusal();
        assert!(said.contains(why), "{why}: {said}");
    };
    let changed = |from: &str, to: &str, why: &str| {
        assert!(GOOD.contains(from), "{from}");
        refused(GOOD.replacen(from, to, 1).as_bytes(), why);
    };

    // The unchanged statement gets as far as the signature.
    refused(GOOD.as_bytes(), "does not verify");
    refused(b"\xff", "not UTF-8");
    refused(b"{}", "seven fields");
    changed("{", "{ ", "not canonical");
    changed(r#","tool":"publish""#, "", "seven fields");
    changed(r#""tool":"#, r#""tooz":"#, "has no `tool`");
    changed(r#""publish""#, "1", "has no `tool`");
    changed("approval/v1", "approval/v2", "another schema");
    changed(r#""publish""#, r#""delete""#, "another call");
    changed(r#""h""#, r#""i""#, "another call");
    changed("ep-1", "-ep", "malformed id");
    changed("operator", "two words", "malformed id");
    changed("2999-01-01T00:00:00Z", "2999-01-01", "malformed time");
    changed("2000-01-01T00:00:00Z", "soon", "malformed time");
    changed("2000-01-01", "2998-01-01", "not valid at this time");
    assert!(dir.used_nothing());
}
