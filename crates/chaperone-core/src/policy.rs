//! `chaperone.yaml` parsing and the side-effect gate.
//!
//! The parser accepts a deliberately small YAML subset: block maps indented by
//! two spaces, plain unquoted scalars and `#` comments. Anything else is an
//! error, so a file is never read to mean something its author did not write.
//! There is no partial load: one bad line rejects the whole policy.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::breaker::Caps;

pub const MAX_POLICY_BYTES: usize = 256 * 1024;
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_OUTPUT_BYTES_LIMIT: usize = 16 * 1024 * 1024;
const DEFAULT_CAPS: Caps = Caps {
    max_repeats: 3,
    max_calls: 60,
    window: Duration::from_secs(60),
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Deny,
    ReadOnly,
    DryRun,
    Confirm,
    AllowWrite,
}

impl Mode {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "deny" => Self::Deny,
            "read-only" => Self::ReadOnly,
            "dry-run" => Self::DryRun,
            "confirm" => Self::Confirm,
            "allow-write" => Self::AllowWrite,
            _ => return None,
        })
    }
}

/// What a call would do. This must come from a source the operator trusts,
/// never from the wrapped server's own description of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    Write,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Describe the call; do not execute it.
    DryRun,
    /// Do not execute until a human approves this exact call.
    RequireConfirmation,
    Deny,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::DryRun => "dry-run",
            Self::RequireConfirmation => "require-confirmation",
            Self::Deny => "deny",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Allow,
            Self::DryRun,
            Self::RequireConfirmation,
            Self::Deny,
        ]
        .into_iter()
        .find(|d| d.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicy {
    pub mode: Mode,
    /// The operator's statement of what the tool does; `read-only` needs it.
    pub effect: Effect,
    pub max_output_bytes: usize,
    /// Hosts whose signed `https` links the tool may return unbroken. Empty
    /// unless the operator names them.
    pub signed_url_hosts: Vec<String>,
    /// Hosts whose `https` URL paths the tool may return unbroken, such as
    /// permalinks. Empty unless the operator names them.
    pub allowed_url_path_hosts: Vec<String>,
    /// Where a `confirm` tool finds signed approvals. With it, nobody is asked
    /// on a terminal.
    pub signed_approval: Option<SignedApproval>,
}

/// The files of [`crate::approval`], both absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedApproval {
    /// An `ssh-keygen` allowed-signers file.
    pub signers: PathBuf,
    /// The folder of statements and their signatures.
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    default: Mode,
    max_output_bytes: usize,
    caps: Caps,
    tools: BTreeMap<String, ToolPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyError {
    /// 1-based; 0 when the error is about the file as a whole.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "policy line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for PolicyError {}

fn err<T>(line: usize, message: impl Into<String>) -> Result<T, PolicyError> {
    Err(PolicyError {
        line,
        message: message.into(),
    })
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-/".contains(&b))
}

fn number(line: usize, key: &str, s: &str, most: usize) -> Result<usize, PolicyError> {
    match s.parse::<usize>() {
        Ok(n) if (1..=most).contains(&n) && s.bytes().all(|b| b.is_ascii_digit()) => Ok(n),
        _ => err(line, format!("{key} must be 1..={most}")),
    }
}

fn size(line: usize, s: &str) -> Result<usize, PolicyError> {
    number(line, "max_output_bytes", s, MAX_OUTPUT_BYTES_LIMIT)
}

/// A comma-separated list of host names, each to be matched exactly: no
/// wildcard, scheme, port or path.
fn hosts(line: usize, key: &str, s: &str) -> Result<Vec<String>, PolicyError> {
    let label = |l: &str| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    s.split(',')
        .map(|host| {
            let host = host.trim();
            if host.len() <= 253 && host.contains('.') && host.split('.').all(label) {
                Ok(host.to_string())
            } else {
                err(line, format!("{key} takes lowercase host names"))
            }
        })
        .collect()
}

fn absolute(line: usize, key: &str, s: &str) -> Result<PathBuf, PolicyError> {
    let path = PathBuf::from(s);
    if path.is_absolute() {
        Ok(path)
    } else {
        err(line, format!("{key} must be an absolute path"))
    }
}

#[derive(Default)]
struct PendingTool {
    line: usize,
    mode: Option<Mode>,
    effect: Option<Effect>,
    max_output_bytes: Option<usize>,
    signed_url_hosts: Option<Vec<String>>,
    allowed_url_path_hosts: Option<Vec<String>>,
    approval_signers: Option<PathBuf>,
    approval_dir: Option<PathBuf>,
}

impl Policy {
    /// The policy that applies when there is no configuration: deny everything.
    pub fn deny_all() -> Self {
        Self {
            default: Mode::Deny,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            caps: DEFAULT_CAPS,
            tools: BTreeMap::new(),
        }
    }

    pub fn load(path: &Path) -> Result<Self, PolicyError> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_POLICY_BYTES as u64 + 1).read_to_end(&mut bytes))
            .or_else(|e| err(0, format!("cannot read {}: {e}", path.display())))?;
        if bytes.len() > MAX_POLICY_BYTES {
            return err(0, "file is too large");
        }
        match std::str::from_utf8(&bytes) {
            Ok(text) => Self::parse(text),
            Err(_) => err(0, "file is not UTF-8"),
        }
    }

    pub fn parse(text: &str) -> Result<Self, PolicyError> {
        if text.len() > MAX_POLICY_BYTES {
            return err(0, "file is too large");
        }
        let mut version = false;
        let mut default = None;
        let mut limit = None;
        let mut caps = DEFAULT_CAPS;
        let mut set = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut pending: BTreeMap<String, PendingTool> = BTreeMap::new();
        // The open top-level section and, under `tools`, the open tool.
        let mut section: Option<&str> = None;
        let mut tool: Option<String> = None;

        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            if raw.chars().any(|c| c.is_control()) {
                return err(n, "control characters and tabs are not allowed");
            }
            let line = match raw.find('#') {
                Some(0) => "",
                Some(p) if raw.as_bytes()[p - 1] == b' ' => &raw[..p],
                _ => raw,
            }
            .trim_end();
            if line.is_empty() {
                continue;
            }
            let body = line.trim_start_matches(' ');
            let indent = line.len() - body.len();
            let Some((key, rest)) = body.split_once(':') else {
                return err(n, "expected `key: value` or `key:`");
            };
            if !is_name(key) {
                return err(n, "keys may use letters, digits and _ . - /");
            }
            let value = match rest {
                "" => None,
                r => match r.strip_prefix(' ') {
                    Some(v) => Some(v.trim_start_matches(' ')),
                    None => return err(n, "expected a space after `:`"),
                },
            };

            match (indent, section, value) {
                (0, _, _) => {
                    section = None;
                    tool = None;
                    if !seen.insert(key.to_string()) {
                        return err(n, format!("duplicate key `{key}`"));
                    }
                    match (key, value) {
                        ("version", Some("1")) => version = true,
                        ("version", _) => return err(n, "only `version: 1` is supported"),
                        ("default", Some(v)) => match Mode::parse(v) {
                            Some(m @ (Mode::Deny | Mode::ReadOnly | Mode::Confirm)) => {
                                default = Some(m)
                            }
                            _ => return err(n, "default must be deny, read-only or confirm"),
                        },
                        ("limits", None) => section = Some("limits"),
                        ("tools", None) => section = Some("tools"),
                        _ => return err(n, format!("unknown or malformed key `{key}`")),
                    }
                }
                (2, Some("limits"), Some(v)) => {
                    if !set.insert(key.to_string()) {
                        return err(n, format!("duplicate key `{key}`"));
                    }
                    match key {
                        "max_output_bytes" => limit = Some(size(n, v)?),
                        "max_repeats" => caps.max_repeats = number(n, key, v, 10_000)?,
                        "max_calls" => caps.max_calls = number(n, key, v, 10_000)?,
                        "window_seconds" => {
                            caps.window = Duration::from_secs(number(n, key, v, 86_400)? as u64)
                        }
                        _ => return err(n, format!("unknown limit `{key}`")),
                    }
                }
                (2, Some("tools"), None) => {
                    let entry = PendingTool {
                        line: n,
                        ..PendingTool::default()
                    };
                    if pending.insert(key.to_string(), entry).is_some() {
                        return err(n, format!("duplicate tool `{key}`"));
                    }
                    tool = Some(key.to_string());
                }
                (4, Some("tools"), Some(v)) => {
                    let Some(entry) = tool.as_ref().and_then(|t| pending.get_mut(t)) else {
                        return err(n, "setting outside a tool");
                    };
                    let duplicate = match key {
                        "mode" => match Mode::parse(v) {
                            Some(m) => entry.mode.replace(m).is_some(),
                            None => return err(n, format!("unknown mode `{v}`")),
                        },
                        "effect" => {
                            let effect = match v {
                                "read" => Effect::Read,
                                "write" => Effect::Write,
                                _ => return err(n, "effect must be read or write"),
                            };
                            entry.effect.replace(effect).is_some()
                        }
                        "max_output_bytes" => entry.max_output_bytes.replace(size(n, v)?).is_some(),
                        "signed_url_hosts" => {
                            entry.signed_url_hosts.replace(hosts(n, key, v)?).is_some()
                        }
                        "allowed_url_path_hosts" => {
                            let listed = hosts(n, key, v)?;
                            entry.allowed_url_path_hosts.replace(listed).is_some()
                        }
                        "approval_signers" => entry
                            .approval_signers
                            .replace(absolute(n, key, v)?)
                            .is_some(),
                        "approval_dir" => {
                            entry.approval_dir.replace(absolute(n, key, v)?).is_some()
                        }
                        _ => return err(n, format!("unknown tool setting `{key}`")),
                    };
                    if duplicate {
                        return err(n, format!("duplicate key `{key}`"));
                    }
                }
                _ => return err(n, "unexpected indentation, key or value"),
            }
        }

        if !version {
            return err(0, "missing `version: 1`");
        }
        for name in ["limits", "tools"] {
            let has_child = match name {
                "limits" => !set.is_empty(),
                _ => !pending.is_empty(),
            };
            if seen.contains(name) && !has_child {
                return err(0, format!("`{name}:` is empty"));
            }
        }
        let max_output_bytes = limit.unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);
        let mut tools = BTreeMap::new();
        for (name, p) in pending {
            let Some(mode) = p.mode else {
                return err(p.line, format!("tool `{name}` has no mode"));
            };
            let max_output_bytes = p.max_output_bytes.unwrap_or(max_output_bytes);
            let signed_approval = match (p.approval_signers, p.approval_dir) {
                (None, None) => None,
                (Some(signers), Some(dir)) if mode == Mode::Confirm => {
                    Some(SignedApproval { signers, dir })
                }
                _ => {
                    return err(
                        p.line,
                        format!("tool `{name}` needs mode confirm, approval_signers and approval_dir together"),
                    )
                }
            };
            tools.insert(
                name,
                ToolPolicy {
                    mode,
                    effect: p.effect.unwrap_or(Effect::Unknown),
                    max_output_bytes,
                    signed_url_hosts: p.signed_url_hosts.unwrap_or_default(),
                    allowed_url_path_hosts: p.allowed_url_path_hosts.unwrap_or_default(),
                    signed_approval,
                },
            );
        }
        Ok(Self {
            default: default.unwrap_or(Mode::Deny),
            max_output_bytes,
            caps,
            tools,
        })
    }

    pub fn tool_count(&self) -> usize {
        self.tools.len()
    }

    /// Names match exactly; anything unlisted gets the default.
    pub fn for_tool(&self, name: &str) -> ToolPolicy {
        self.tools.get(name).cloned().unwrap_or(ToolPolicy {
            mode: self.default,
            effect: Effect::Unknown,
            max_output_bytes: self.max_output_bytes,
            signed_url_hosts: Vec::new(),
            allowed_url_path_hosts: Vec::new(),
            signed_approval: None,
        })
    }

    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// The ceiling for output that belongs to no listed tool.
    pub fn max_output_bytes(&self) -> usize {
        self.max_output_bytes
    }

    pub fn decide(&self, tool: &str, effect: Effect) -> Decision {
        match self.for_tool(tool).mode {
            Mode::Deny => Decision::Deny,
            Mode::ReadOnly if effect == Effect::Read => Decision::Allow,
            Mode::ReadOnly => Decision::Deny,
            Mode::DryRun => Decision::DryRun,
            Mode::Confirm => Decision::RequireConfirmation,
            Mode::AllowWrite => Decision::Allow,
        }
    }
}
