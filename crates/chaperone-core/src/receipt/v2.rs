//! The record and attempt rules of receipt v2 (`contracts/chaperone-v2`), and
//! appending such records. The chain fields are checked by the caller.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};

use super::{
    idempotency_key, is_sha256, is_timestamp, now, valid_tool, Head, ReceiptError, ReceiptWriter,
};
use crate::approval::{self, Signed};
use crate::json::{Object, Value};
use crate::sha256;

pub(super) const SCHEMA: &str = "chaperone.side-effect-receipt/v2";

/// What happened to an attempt. The phase and policy decision of its record
/// follow from this.
#[derive(Debug, Clone, Copy)]
pub enum Outcome<'a> {
    AwaitingConfirmation,
    Denied,
    DryRun,
    /// The intent: nothing may be dispatched until it is committed.
    Authorized,
    /// The intent of a call that a signed statement approved.
    Approved(&'a Signed),
    /// Holds the body delivered to the caller.
    Completed(&'a [u8]),
    /// Holds the body delivered to the caller.
    ToolError(&'a [u8]),
    NotDispatched,
    /// Dispatch may have begun and there is no reliable result.
    Uncertain,
}

/// One record to append for an attempt.
#[derive(Debug, Clone, Copy)]
pub struct Step<'a> {
    /// From [`new_attempt_id`], the same for every record of the attempt.
    pub attempt: &'a str,
    pub tool: &'a str,
    pub input: &'a [u8],
    pub outcome: Outcome<'a>,
    pub duration_ms: u64,
}

/// The fields of a signed approval, besides its `namespace`.
const APPROVAL_FIELDS: [&str; 5] = [
    "approval_id",
    "signer_id",
    "key_fingerprint_sha256",
    "signed_payload_sha256",
    "verified_at_utc",
];

/// A random lowercase UUIDv4.
pub fn new_attempt_id() -> io::Result<String> {
    let mut b = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

impl ReceiptWriter {
    /// Appends one v2 record without syncing;
    /// [`commit`](Self::commit) makes it durable. A record the attempt rules
    /// do not allow is refused and nothing is written.
    pub fn append_step(&mut self, step: &Step<'_>) -> Result<Head, ReceiptError> {
        if self.poisoned {
            return Err(ReceiptError::Poisoned);
        }
        if self.version != 2 {
            return Err(ReceiptError::Refused("a v2 record in a v1 log"));
        }
        let (phase, outcome, decision, output) = match step.outcome {
            Outcome::AwaitingConfirmation => (
                "gate",
                "awaiting-confirmation",
                "require-confirmation",
                None,
            ),
            Outcome::Denied => ("gate", "denied", "deny", None),
            Outcome::DryRun => ("gate", "dry-run", "dry-run", None),
            Outcome::Authorized | Outcome::Approved(_) => ("intent", "authorized", "allow", None),
            Outcome::Completed(body) => ("result", "completed", "allow", Some(body)),
            Outcome::ToolError(body) => ("result", "tool-error", "allow", Some(body)),
            Outcome::NotDispatched => ("result", "not-dispatched", "allow", None),
            Outcome::Uncertain => ("result", "uncertain", "allow", None),
        };
        let s = |v: &str| Value::Str(v.into());
        let mut obj: Object = [
            ("schema", s(SCHEMA)),
            ("seq", Value::Int(self.head.count)),
            ("prev_sha256", s(&self.head.sha256)),
            ("attempt_id", s(step.attempt)),
            ("phase", s(phase)),
            ("outcome", s(outcome)),
            ("tool", s(step.tool)),
            ("input_sha256", s(&sha256::hex(step.input))),
            (
                "output_sha256",
                output.map_or(Value::Null, |o| s(&sha256::hex(o))),
            ),
            ("policy_decision", s(decision)),
            (
                "idempotency_key",
                s(&idempotency_key(step.tool, step.input)),
            ),
            ("duration_ms", Value::Int(step.duration_ms)),
            ("timestamp", s(&now()?)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        if let Outcome::Approved(signed) = step.outcome {
            let values = [
                &signed.approval_id,
                &signed.signer_id,
                &signed.key_fingerprint_sha256,
                &signed.signed_payload_sha256,
                &signed.verified_at_utc,
            ];
            for (field, value) in APPROVAL_FIELDS.into_iter().zip(values) {
                obj.insert(field.into(), s(value));
            }
            obj.insert("namespace".into(), s(approval::NAMESPACE));
        }
        // A result names its intent. With none, the rules below refuse it.
        if let ("result", Some(seq)) = (phase, self.attempts.intent_of(step.attempt)) {
            obj.insert("intent_seq".into(), Value::Int(seq));
        }
        // The verifier's own rules, so this writer cannot make a log it would
        // refuse.
        self.attempts
            .apply(&obj, self.head.count)
            .map_err(ReceiptError::Refused)?;
        self.write_record(obj)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    AwaitingConfirmation,
    /// Holds the sequence number of the intent record.
    Authorized(u64),
    Uncertain,
    /// Nothing may follow.
    Closed,
}

#[derive(Debug)]
struct Attempt {
    state: State,
    /// Tool, input hash and idempotency key, which never change.
    identity: [String; 3],
}

#[derive(Debug, Default)]
pub(super) struct Attempts {
    by_id: HashMap<String, Attempt>,
    order: Vec<String>,
}

impl Attempts {
    fn intent_of(&self, id: &str) -> Option<u64> {
        match self.by_id.get(id)?.state {
            State::Authorized(seq) => Some(seq),
            _ => None,
        }
    }

    pub(super) fn in_state(&self, wanted: impl Fn(State) -> bool) -> Vec<String> {
        self.order
            .iter()
            .filter(|id| self.by_id.get(*id).is_some_and(|a| wanted(a.state)))
            .cloned()
            .collect()
    }

    /// Checks one record, apart from the chain fields, against what came
    /// before it.
    pub(super) fn apply(&mut self, obj: &Object, seq: u64) -> Result<(), &'static str> {
        let string = |key| match obj.get(key) {
            Some(Value::Str(s)) => Some(s.as_str()),
            _ => None,
        };
        let tool = string("tool")
            .filter(|t| valid_tool(t))
            .ok_or("invalid tool")?;
        let input = string("input_sha256")
            .filter(|s| is_sha256(s))
            .ok_or("invalid input_sha256")?;
        let key = string("idempotency_key")
            .filter(|s| is_sha256(s))
            .ok_or("invalid idempotency_key")?;
        let output = match obj.get("output_sha256") {
            Some(Value::Null) => false,
            _ if string("output_sha256").is_some_and(is_sha256) => true,
            _ => return Err("invalid output_sha256"),
        };
        let id = string("attempt_id")
            .filter(|s| is_uuid4(s))
            .ok_or("invalid attempt_id")?;
        if !matches!(obj.get("duration_ms"), Some(Value::Int(_))) {
            return Err("invalid duration_ms");
        }
        if !string("timestamp").is_some_and(is_instant) {
            return Err("invalid timestamp");
        }
        let intent_seq = match obj.get("intent_seq") {
            None => None,
            Some(Value::Int(n)) => Some(*n),
            Some(_) => return Err("invalid intent_seq"),
        };
        let approved = APPROVAL_FIELDS
            .iter()
            .chain(&["namespace"])
            .filter(|field| obj.contains_key(**field))
            .count();
        if approved != 0 {
            let valid = approved == 6
                && string("approval_id").is_some_and(approval::is_id)
                && string("signer_id").is_some_and(approval::is_id)
                && string("key_fingerprint_sha256").is_some_and(approval::is_fingerprint)
                && string("signed_payload_sha256").is_some_and(is_sha256)
                && string("verified_at_utc").is_some_and(is_instant)
                && string("namespace") == Some(approval::NAMESPACE)
                && string("phase") == Some("intent");
            if !valid {
                return Err("invalid approval fields");
            }
        }
        // The thirteen fields every record has, `intent_seq` on a result and
        // the six of a signed approval.
        if obj.len() != 13 + usize::from(intent_seq.is_some()) + approved {
            return Err("wrong set of fields");
        }
        let phase = string("phase").ok_or("invalid phase")?;
        let outcome = string("outcome").ok_or("invalid outcome")?;
        let decision = string("policy_decision").ok_or("invalid policy_decision")?;

        let (next, wanted, has_output) = match (phase, outcome) {
            ("gate", "awaiting-confirmation") => {
                (State::AwaitingConfirmation, "require-confirmation", false)
            }
            ("gate", "denied") => (State::Closed, "deny", false),
            ("gate", "dry-run") => (State::Closed, "dry-run", false),
            ("intent", "authorized") => (State::Authorized(seq), "allow", false),
            ("result", "completed" | "tool-error") => (State::Closed, "allow", true),
            ("result", "not-dispatched") => (State::Closed, "allow", false),
            ("result", "uncertain") => (State::Uncertain, "allow", false),
            _ => return Err("invalid phase and outcome"),
        };
        if decision != wanted || output != has_output || intent_seq.is_some() != (phase == "result")
        {
            return Err("fields do not match the outcome");
        }

        let identity = [tool, input, key].map(str::to_string);
        let previous = self.by_id.get(id);
        if previous.is_some_and(|a| a.identity != identity) {
            return Err("attempt identity changed");
        }
        // A statement stands in for asking, so its intent is the first record.
        if approved != 0 && previous.is_some() {
            return Err("a signed approval must start its attempt");
        }
        let follows = match (previous.map(|a| a.state), phase) {
            (None, "gate" | "intent") => true,
            (Some(State::AwaitingConfirmation), "gate") => outcome == "denied",
            (Some(State::AwaitingConfirmation), "intent") => true,
            (Some(State::Authorized(at)), "result") => intent_seq == Some(at),
            _ => false,
        };
        if !follows {
            return Err("invalid attempt transition");
        }
        if previous.is_none() {
            self.order.push(id.to_string());
        }
        self.by_id.insert(
            id.to_string(),
            Attempt {
                state: next,
                identity,
            },
        );
        Ok(())
    }
}

fn is_uuid4(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            14 => b == b'4',
            19 => matches!(b, b'8' | b'9' | b'a' | b'b'),
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// The timestamp shape, naming a date and time that exist.
pub(crate) fn is_instant(s: &str) -> bool {
    if !is_timestamp(s) {
        return false;
    }
    let number = |from: usize| s[from..from + 2].parse::<u32>().unwrap_or(u32::MAX);
    let year = number(0) * 100 + number(2);
    if year == 0 {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match number(5) {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=days).contains(&number(8)) && number(11) < 24 && number(14) < 60 && number(17) < 60
}
