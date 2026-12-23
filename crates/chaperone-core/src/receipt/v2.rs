//! The record and attempt rules of receipt v2 (`contracts/chaperone-v2`). The
//! chain fields are checked by the caller.

use std::collections::HashMap;

use super::{is_sha256, is_timestamp, valid_tool};
use crate::json::{Object, Value};

pub(super) const SCHEMA: &str = "chaperone.side-effect-receipt/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    AwaitingConfirmation,
    /// Holds the sequence number of the intent record.
    Authorized(u64),
    Uncertain,
    /// Nothing may follow.
    Closed,
}

struct Attempt {
    state: State,
    /// Tool, input hash and idempotency key, which never change.
    identity: [String; 3],
}

#[derive(Default)]
pub(super) struct Attempts {
    by_id: HashMap<String, Attempt>,
    order: Vec<String>,
}

impl Attempts {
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
        // The thirteen fields every record has, and `intent_seq` on a result.
        if obj.len() != 13 + usize::from(intent_seq.is_some()) {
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
fn is_instant(s: &str) -> bool {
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
