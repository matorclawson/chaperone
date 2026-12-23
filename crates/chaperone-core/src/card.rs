//! The `approval` variant of `ui.intervention-card`, and its terminal form.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::receipt::timestamp;
use crate::value::Json;

/// The contract's limit on `preview`.
pub const MAX_PREVIEW_CHARS: usize = 2000;
/// Shorter than the 60 s request timeout common in MCP clients, so that a late
/// yes does not run a call the client has given up on.
pub const APPROVAL_SECONDS: u64 = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub approval_id: String,
    /// `sha256:` of exactly what is approved.
    pub request_digest: String,
    pub operation_id: String,
    pub preview: String,
    pub issued_at: String,
    pub expires_at: String,
}

/// Makes text safe to show on a terminal: control, bidirectional and
/// invisible characters are written out as `\u{..}`.
pub fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let hidden = c != '\n'
            && (c.is_control()
                || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
                    | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
                    | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{e0000}'..='\u{e0fff}'));
        if hidden {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

impl Approval {
    /// `None` when the whole call cannot be shown: a person must not be asked
    /// to approve something they cannot see.
    pub fn new(tool: &str, arguments: &str, digest: &str, serial: u64) -> Option<Self> {
        let preview = visible(&format!("Run tool `{tool}` with arguments:\n{arguments}"));
        if preview.chars().count() > MAX_PREVIEW_CHARS {
            return None;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        // Unique per card; it identifies, it does not authorize.
        let id = crate::sha256::hex(
            format!(
                "{digest} {serial} {} {}",
                now.as_nanos(),
                std::process::id()
            )
            .as_bytes(),
        );
        Some(Self {
            approval_id: format!(
                "apr_{}-{}-{}-{}-{}",
                &id[..8],
                &id[8..12],
                &id[12..16],
                &id[16..20],
                &id[20..32]
            ),
            request_digest: format!("sha256:{digest}"),
            operation_id: visible(tool),
            preview,
            issued_at: timestamp(now.as_secs()),
            expires_at: timestamp(now.as_secs() + APPROVAL_SECONDS),
        })
    }

    pub fn to_json(&self) -> Json {
        Json::object([
            ("situation", Json::str("approval")),
            ("approval_id", Json::str(&*self.approval_id)),
            ("request_digest", Json::str(&*self.request_digest)),
            ("operation_id", Json::str(&*self.operation_id)),
            ("preview", Json::str(&*self.preview)),
            ("status", Json::str("pending")),
            ("issued_at", Json::str(&*self.issued_at)),
            ("expires_at", Json::str(&*self.expires_at)),
        ])
    }

    pub fn terminal(&self) -> String {
        let mut out = String::from("\n\x1b[1;33m┌─ chaperone: approval needed\x1b[0m\n");
        for line in self.preview.lines() {
            out.push_str(&format!("\x1b[33m│\x1b[0m {line}\n"));
        }
        out.push_str(&format!(
            "\x1b[33m│\x1b[0m {}\n\x1b[1;33m└─ type yes to run it once (anything else denies):\x1b[0m ",
            self.request_digest
        ));
        out
    }
}
