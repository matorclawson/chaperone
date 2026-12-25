//! Hash-chained JSONL side-effect receipts
//! (`contracts/chaperone-v1/side-effect-receipt-v1.schema.json`).
//!
//! Verification also reads the proposed v2 (`contracts/chaperone-v2`). A writer
//! appends one version to a log: v1 from [`ReceiptWriter::open`], v2 from
//! [`ReceiptWriter::open_v2`]. The gate writes whichever its writer was opened
//! for.
//!
//! Each line commits to the one before it, so an edit, removal or reorder in
//! the middle is detected. Cutting lines off the end, or rewriting the whole
//! file, is only detected by comparing with a head hash kept elsewhere.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Object, Value};
use crate::policy::Decision;
use crate::sha256;

mod v2;
pub(crate) use v2::is_instant;
pub use v2::{new_attempt_id, Outcome, Step};
use v2::{Attempts, State};

pub const SCHEMA: &str = "chaperone.side-effect-receipt/v1";
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const MAX_LINE: u64 = 16 * 1024;
/// In Unicode code points, the unit of JSON Schema `maxLength`.
const MAX_TOOL_CHARS: usize = 256;

fn valid_tool(tool: &str) -> bool {
    !tool.is_empty() && tool.chars().count() <= MAX_TOOL_CHARS
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_timestamp(s: &str) -> bool {
    s.len() == 20
        && s.bytes()
            .zip(b"0000-00-00T00:00:00Z")
            .all(|(b, &shape)| match shape {
                b'0' => b.is_ascii_digit(),
                _ => b == shape,
            })
}

/// The schema's members and types, apart from the chain fields. Together with
/// the count, this also refuses any member the schema does not name.
fn check_fields(obj: &Object) -> Result<(), &'static str> {
    let string = |key| match obj.get(key) {
        Some(Value::Str(s)) => Some(s.as_str()),
        _ => None,
    };
    let checks = [
        (obj.len() == 10, "wrong set of fields"),
        (string("tool").is_some_and(valid_tool), "invalid tool"),
        (
            string("input_sha256").is_some_and(is_sha256),
            "invalid input_sha256",
        ),
        (
            obj.get("output_sha256") == Some(&Value::Null)
                || string("output_sha256").is_some_and(is_sha256),
            "invalid output_sha256",
        ),
        (
            string("policy_decision")
                .and_then(Decision::parse)
                .is_some(),
            "invalid policy_decision",
        ),
        (
            string("idempotency_key").is_some_and(is_sha256),
            "invalid idempotency_key",
        ),
        (
            matches!(obj.get("duration_ms"), Some(Value::Int(_))),
            "invalid duration_ms",
        ),
        (
            string("timestamp").is_some_and(is_timestamp),
            "invalid timestamp",
        ),
    ];
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, reason)) => Err(reason),
        None => Ok(()),
    }
}

#[derive(Debug, Clone)]
pub struct Event<'a> {
    pub tool: &'a str,
    pub input: &'a [u8],
    /// `None` when the tool did not run.
    pub output: Option<&'a [u8]>,
    pub decision: Decision,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub count: u64,
    pub sha256: String,
}

#[derive(Debug)]
pub enum ReceiptError {
    Io(io::Error),
    /// 1-based line where the chain stops being valid.
    Corrupt {
        line: u64,
        reason: &'static str,
    },
    InvalidTool,
    /// A record the writer will not append; nothing was written.
    Refused(&'static str),
    /// Another writer holds the log.
    Locked,
    /// An earlier write failed; the log must be verified and reopened.
    Poisoned,
}

impl fmt::Display for ReceiptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "receipt log: {e}"),
            Self::Corrupt { line, reason } => write!(f, "receipt log line {line}: {reason}"),
            Self::InvalidTool => write!(f, "tool name must be 1..=256 characters"),
            Self::Refused(reason) => write!(f, "receipt refused: {reason}"),
            Self::Locked => write!(f, "receipt log is held by another writer"),
            Self::Poisoned => write!(f, "receipt writer failed earlier; reopen the log"),
        }
    }
}

impl std::error::Error for ReceiptError {}

impl From<io::Error> for ReceiptError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Stable for the same tool and the same input bytes.
pub fn idempotency_key(tool: &str, input: &[u8]) -> String {
    let mut data = (tool.len() as u64).to_be_bytes().to_vec();
    data.extend_from_slice(tool.as_bytes());
    data.extend_from_slice(input);
    sha256::hex(&data)
}

pub(crate) fn timestamp(unix_seconds: u64) -> String {
    let (days, secs) = (unix_seconds / 86_400, unix_seconds % 86_400);
    // Howard Hinnant's civil_from_days, for days since 1970-01-01.
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

fn now() -> Result<String, ReceiptError> {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| io::Error::other("clock is before 1970"))?;
    Ok(timestamp(since.as_secs()))
}

/// The record on one line and its hash, once the chain fields agree with `head`.
fn check_line(line: &str, head: &Head) -> Result<(Object, String), &'static str> {
    let mut obj = json::decode_canonical(line).ok_or("not a canonical receipt")?;
    let Some(Value::Str(claimed)) = obj.remove("receipt_sha256") else {
        return Err("missing receipt_sha256");
    };
    if sha256::hex(json::encode(&obj).as_bytes()) != claimed {
        return Err("hash does not match content");
    }
    if obj.get("seq") != Some(&Value::Int(head.count)) {
        return Err("sequence break");
    }
    if obj.get("prev_sha256") != Some(&Value::Str(head.sha256.clone())) {
        return Err("chain break");
    }
    Ok((obj, claimed))
}

/// A log that verifies, with the calls that need reconciling. Both lists hold
/// attempt ids in log order and are empty for a v1 log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub head: Head,
    pub version: u8,
    /// Authorized, with no result: the call may or may not have run.
    pub unresolved: Vec<String>,
    /// Recorded as possibly run, with no reliable result.
    pub uncertain: Vec<String>,
}

fn verify_reader(reader: impl Read) -> Result<(Report, Attempts), ReceiptError> {
    let mut version = None;
    let mut attempts = Attempts::default();
    let mut reader = BufReader::new(reader);
    let mut head = Head {
        count: 0,
        sha256: GENESIS.into(),
    };
    loop {
        let line = head.count + 1;
        let corrupt = |reason| ReceiptError::Corrupt { line, reason };
        let mut buf = Vec::new();
        reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut buf)?;
        if buf.is_empty() {
            let report = Report {
                head,
                version: version.unwrap_or(1),
                unresolved: attempts.in_state(|s| matches!(s, State::Authorized(_))),
                uncertain: attempts.in_state(|s| s == State::Uncertain),
            };
            return Ok((report, attempts));
        }
        if buf.pop() != Some(b'\n') {
            return Err(corrupt("incomplete or oversized line"));
        }
        let text = std::str::from_utf8(&buf).map_err(|_| corrupt("not UTF-8"))?;
        let (obj, hash) = check_line(text, &head).map_err(corrupt)?;
        let found = match obj.get("schema") {
            Some(Value::Str(s)) if s == SCHEMA => 1,
            Some(Value::Str(s)) if s == v2::SCHEMA => 2,
            _ => return Err(corrupt("unknown schema")),
        };
        // A log keeps the version of its first record.
        if *version.get_or_insert(found) != found {
            return Err(corrupt("mixed schema versions"));
        }
        if found == 1 {
            check_fields(&obj)
        } else {
            attempts.apply(&obj, head.count)
        }
        .map_err(corrupt)?;
        head.sha256 = hash;
        head.count = line;
    }
}

/// Makes a directory's entries survive a crash; syncing a file alone does not
/// persist its name.
fn sync_dir(dir: &Path) -> io::Result<()> {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

/// `create_dir_all`, with every new directory's entry synced to disk.
pub fn create_dir_durably(dir: &Path) -> io::Result<()> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|d| !d.as_os_str().is_empty() && !d.exists())
        .collect();
    std::fs::create_dir_all(dir)?;
    for made in missing.iter().rev() {
        sync_dir(made.parent().unwrap_or(made))?;
    }
    Ok(())
}

/// Checks the whole chain and returns its head.
pub fn verify(path: &Path) -> Result<Head, ReceiptError> {
    Ok(inspect(path)?.head)
}

/// Like [`verify`], and also says which calls need reconciling.
pub fn inspect(path: &Path) -> Result<Report, ReceiptError> {
    Ok(verify_reader(File::open(path)?)?.0)
}

#[derive(Debug)]
pub struct ReceiptWriter {
    file: File,
    head: Head,
    poisoned: bool,
    uncommitted: bool,
    version: u8,
    /// Where each attempt in a v2 log stands.
    attempts: Attempts,
}

impl ReceiptWriter {
    /// Opens or creates the log. Refuses a log whose chain does not verify.
    pub fn open(path: &Path) -> Result<Self, ReceiptError> {
        Self::open_as(path, 1)
    }

    /// The same for a v2 log. Attempts already in it keep their state, so an
    /// unresolved one is not mistaken for new.
    pub fn open_v2(path: &Path) -> Result<Self, ReceiptError> {
        Self::open_as(path, 2)
    }

    fn open_as(path: &Path, version: u8) -> Result<Self, ReceiptError> {
        let mut options = OpenOptions::new();
        options.read(true).append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => ReceiptError::Locked,
            std::fs::TryLockError::Error(e) => ReceiptError::Io(e),
        })?;
        file.rewind()?;
        let (report, attempts) = verify_reader(&file)?;
        // An empty log takes the version it is opened as.
        if report.head.count > 0 && report.version != version {
            return Err(ReceiptError::Corrupt {
                line: 1,
                reason: "the log has the other schema version",
            });
        }
        let head = report.head;
        // The log and its name are on disk before any receipt is relied on.
        file.sync_all()?;
        sync_dir(path.parent().unwrap_or(Path::new(".")))?;
        Ok(Self {
            file,
            head,
            poisoned: false,
            uncommitted: false,
            version,
            attempts,
        })
    }

    pub fn head(&self) -> &Head {
        &self.head
    }

    /// The schema version this writer appends: 1 or 2.
    pub fn version(&self) -> u8 {
        self.version
    }

    /// Whether some appended receipt may not be on disk yet.
    pub fn uncommitted(&self) -> bool {
        self.uncommitted
    }

    /// Syncs every receipt appended so far. Until this returns `Ok`, nothing
    /// that depends on them may happen.
    pub fn commit(&mut self) -> Result<(), ReceiptError> {
        if self.poisoned {
            return Err(ReceiptError::Poisoned);
        }
        if self.uncommitted {
            if let Err(e) = self.file.sync_data() {
                self.poisoned = true;
                return Err(e.into());
            }
            self.uncommitted = false;
        }
        Ok(())
    }

    /// Appends and syncs one receipt. If this fails for an allowed call, the
    /// caller must not report success.
    pub fn append(&mut self, event: &Event<'_>) -> Result<Head, ReceiptError> {
        let head = self.append_deferred(event)?;
        self.commit()?;
        Ok(head)
    }

    /// Appends without syncing, so that one [`commit`](Self::commit) can
    /// cover many receipts.
    pub fn append_deferred(&mut self, event: &Event<'_>) -> Result<Head, ReceiptError> {
        if self.poisoned {
            return Err(ReceiptError::Poisoned);
        }
        if self.version != 1 {
            return Err(ReceiptError::Refused("a v1 record in a v2 log"));
        }
        if !valid_tool(event.tool) {
            return Err(ReceiptError::InvalidTool);
        }
        let now = now()?;
        let s = |v: &str| Value::Str(v.into());
        let obj: Object = [
            ("schema", s(SCHEMA)),
            ("seq", Value::Int(self.head.count)),
            ("prev_sha256", s(&self.head.sha256)),
            ("tool", s(event.tool)),
            ("input_sha256", s(&sha256::hex(event.input))),
            (
                "output_sha256",
                event.output.map_or(Value::Null, |o| s(&sha256::hex(o))),
            ),
            ("policy_decision", s(event.decision.as_str())),
            (
                "idempotency_key",
                s(&idempotency_key(event.tool, event.input)),
            ),
            ("duration_ms", Value::Int(event.duration_ms)),
            ("timestamp", s(&now)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        self.write_record(obj)
    }

    /// Hashes a record that already carries its chain fields and writes it.
    fn write_record(&mut self, mut obj: Object) -> Result<Head, ReceiptError> {
        let s = |v: &str| Value::Str(v.into());
        let hash = sha256::hex(json::encode(&obj).as_bytes());
        obj.insert("receipt_sha256".into(), s(&hash));
        let mut line = json::encode(&obj);
        line.push('\n');

        if let Err(e) = self.file.write_all(line.as_bytes()) {
            self.poisoned = true;
            return Err(e.into());
        }
        self.uncommitted = true;
        self.head = Head {
            count: self.head.count + 1,
            sha256: hash,
        };
        Ok(self.head.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::timestamp;

    #[test]
    fn civil_dates() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(timestamp(1_798_761_599), "2026-12-31T23:59:59Z");
    }
}
