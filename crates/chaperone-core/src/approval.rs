//! Approval signed ahead of the call, for when nobody is at a terminal. The
//! operator signs a statement naming the tool and the hash of its arguments;
//! the system's `ssh-keygen` checks the signature; each statement runs one
//! call. Anything missing, unreadable or doubtful is an error, which denies.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Value};
use crate::receipt::{is_instant, timestamp};
use crate::sha256;

/// The signature namespace. A signature made for anything else does not count.
pub const NAMESPACE: &str = "chaperone-approval-v1";
/// The `schema` of a statement.
pub const SCHEMA: &str = "chaperone.approval/v1";
const SSH_KEYGEN: &str = "/usr/bin/ssh-keygen";
const MAX_STATEMENT: u64 = 4096;
const MAX_SIGNATURE: u64 = 16 * 1024;

/// What a receipt keeps of a verified approval. No signature and no key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub approval_id: String,
    pub signer_id: String,
    /// As `ssh-keygen -l` prints it: `SHA256:` and base64.
    pub key_fingerprint_sha256: String,
    pub signed_payload_sha256: String,
    pub verified_at_utc: String,
}

/// Whether `s` may be an approval or signer id.
pub(crate) fn is_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.@+-".contains(&b))
}

pub(crate) fn is_fingerprint(s: &str) -> bool {
    s.strip_prefix("SHA256:").is_some_and(|d| {
        d.len() == 43
            && d.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
    })
}

/// A regular file of at most `max` bytes. Anything else could block or swell.
fn read(path: &Path, max: u64) -> Result<Vec<u8>, &'static str> {
    if !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return Err("is missing or not a file");
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|_| "cannot be read")?;
    if bytes.len() as u64 > max {
        return Err("is too large");
    }
    Ok(bytes)
}

/// Checks the statement in `dir` for this call against the `signers` file and
/// uses it up. It is used up once this returns `Ok`, whatever happens next.
pub fn verify_and_consume(
    signers: &Path,
    dir: &Path,
    tool: &str,
    input_sha256: &str,
) -> Result<Signed, String> {
    let statement = dir.join(format!("{input_sha256}.json"));
    let signature = dir.join(format!("{input_sha256}.json.sig"));
    let bytes = read(&statement, MAX_STATEMENT).map_err(|why| format!("the statement {why}"))?;
    read(&signature, MAX_SIGNATURE).map_err(|why| format!("the signature {why}"))?;
    // Not proof that the agent cannot write them: see the README. It catches a
    // set-up that plainly lets others.
    match fs::metadata(signers) {
        Ok(m) if m.is_file() && m.permissions().mode() & 0o022 == 0 => {}
        _ => return Err("the signers file is missing or others can write it".into()),
    }
    if !fs::metadata(dir).is_ok_and(|m| m.is_dir() && m.permissions().mode() & 0o022 == 0) {
        return Err("the approval folder is missing or others can write it".into());
    }

    let text = std::str::from_utf8(&bytes).map_err(|_| "the statement is not UTF-8")?;
    let fields = json::decode_canonical(text.strip_suffix('\n').unwrap_or(text))
        .filter(|f| f.len() == 7)
        .ok_or("the statement is not canonical JSON with its seven fields")?;
    let field = |name: &str| match fields.get(name) {
        Some(Value::Str(s)) => Ok(s.as_str()),
        _ => Err(format!("the statement has no `{name}`")),
    };
    if field("schema")? != SCHEMA {
        return Err("the statement has another schema".into());
    }
    if field("tool")? != tool || field("input_sha256")? != input_sha256 {
        return Err("the statement is for another call".into());
    }
    let (approval_id, signer_id) = (field("approval_id")?, field("signer_id")?);
    if !is_id(approval_id) || !is_id(signer_id) {
        return Err("the statement has a malformed id".into());
    }
    let (from, until) = (field("not_before")?, field("not_after")?);
    if !is_instant(from) || !is_instant(until) {
        return Err("the statement has a malformed time".into());
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "the clock is before 1970")?;
    let now = timestamp(now.as_secs());
    // One fixed shape, so text order is time order.
    if now.as_str() < from || now.as_str() > until {
        return Err("the statement is not valid at this time".into());
    }

    let key_fingerprint_sha256 = verify(signers, signer_id, &signature, &bytes)?;
    let signed_payload_sha256 = sha256::hex(&bytes);
    consume(dir, &signed_payload_sha256, approval_id)?;
    Ok(Signed {
        approval_id: approval_id.to_string(),
        signer_id: signer_id.to_string(),
        key_fingerprint_sha256,
        signed_payload_sha256,
        verified_at_utc: now,
    })
}

/// The fingerprint of the key that signed `message` as `signer`.
fn verify(
    signers: &Path,
    signer: &str,
    signature: &Path,
    message: &[u8],
) -> Result<String, String> {
    let failed = |e| format!("cannot run {SSH_KEYGEN}: {e}");
    let mut child = Command::new(SSH_KEYGEN)
        .env_clear()
        .args(["-Y", "verify", "-n", NAMESPACE, "-I", signer, "-f"])
        .arg(signers)
        .arg("-s")
        .arg(signature)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    // A verifier that stopped reading fails on its own account below.
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(message);
    }
    let out = child.wait_with_output().map_err(failed)?;
    let said = String::from_utf8_lossy(&out.stdout);
    let good = format!("Good \"{NAMESPACE}\" signature for {signer} with ");
    said.lines()
        .find(|line| out.status.success() && line.starts_with(&good))
        .and_then(|line| line.split_whitespace().last())
        .filter(|print| is_fingerprint(print))
        .map(str::to_string)
        .ok_or_else(|| "the signature does not verify for that signer".to_string())
}

/// Marks a statement as used, durably, and fails if it already was. Creating
/// the file is the lock: only one process can.
fn consume(dir: &Path, payload: &str, approval_id: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "the approval has been used".to_string(),
        _ => format!("cannot record the approval as used: {e}"),
    };
    let mut marker = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(format!("{payload}.used")))
        .map_err(failed)?;
    writeln!(marker, "{approval_id}")
        .and_then(|()| marker.sync_all())
        .and_then(|()| File::open(dir)?.sync_all())
        .map_err(failed)
}
