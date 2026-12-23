//! The MCP stdio gate: one line in, the lines to send out.
//!
//! Only listed methods reach the server, `tools/call` passes the policy first,
//! and everything coming back is scrubbed. A receipt is on disk before a call
//! is forwarded; if it cannot be written, the call does not happen.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::breaker::Breaker;
use crate::card::Approval;
use crate::policy::{Decision, Policy};
use crate::receipt::{Event, ReceiptWriter};
use crate::scrub;
use crate::value::Json;

/// Client methods that are passed through without a tool decision.
const PASSTHROUGH: &[&str] = &[
    "initialize",
    "ping",
    "tools/list",
    "resources/list",
    "resources/templates/list",
    "resources/read",
    "resources/subscribe",
    "resources/unsubscribe",
    "prompts/list",
    "prompts/get",
    "completion/complete",
    "logging/setLevel",
];

pub trait Approver {
    /// True only for an explicit human yes to this card.
    fn approve(&mut self, card: &Approval) -> bool;
}

/// Where the gate wants a line sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Send {
    Server(String),
    Client(String),
    /// Diagnostics for the operator, never protocol.
    Log(String),
}

struct Pending {
    method: String,
    call: Option<Call>,
}

struct Call {
    tool: String,
    input: String,
    max_output_bytes: usize,
    started: Instant,
}

pub struct Gate<A> {
    policy: Policy,
    receipts: ReceiptWriter,
    approver: A,
    breaker: Breaker,
    pending: HashMap<String, Pending>,
    cards: u64,
}

fn reply(id: &Json, body: (&str, Json)) -> Send {
    Send::Client(Json::object([("jsonrpc", Json::str("2.0")), ("id", id.clone()), body]).encode())
}

fn error(id: &Json, code: i32, message: &str) -> Send {
    let error = Json::object([
        ("code", Json::Number(code.to_string())),
        ("message", Json::str(format!("chaperone: {message}"))),
    ]);
    reply(id, ("error", error))
}

/// A tool result, so that the model reads why nothing happened.
fn tool_result(id: &Json, text: &str, is_error: bool) -> Send {
    let content = Json::object([
        ("type", Json::str("text")),
        ("text", Json::str(format!("chaperone: {text}"))),
    ]);
    let result = Json::object([
        ("content", Json::Array(vec![content])),
        ("isError", Json::Bool(is_error)),
    ]);
    reply(id, ("result", result))
}

/// Base64 media that the model receives as an image or sound, not as text.
fn is_media(members: &std::collections::BTreeMap<String, Json>) -> bool {
    let kind = members.get("type").and_then(Json::as_str);
    let mime = members.get("mimeType").and_then(Json::as_str);
    matches!((kind, mime), (Some(k @ ("image" | "audio")), Some(m))
        if m.strip_prefix(k).is_some_and(|rest| rest.starts_with('/')))
}

/// Redacts every string. With `by_key`, a value under a telling key such as
/// `password` is replaced whole, whatever it looks like.
fn clean(value: &mut Json, by_key: bool) {
    match value {
        Json::String(s) => *s = scrub::redact(s),
        Json::Array(items) => items.iter_mut().for_each(|v| clean(v, by_key)),
        Json::Object(members) => {
            let media = is_media(members);
            let old = std::mem::take(members);
            for (key, mut v) in old {
                if by_key && scrub::is_sensitive_key(&key) && !matches!(v, Json::Null) {
                    v = Json::str("[REDACTED:secret]");
                } else if !(key == "nextCursor" || media && key == "data") {
                    clean(&mut v, by_key);
                }
                let mut name = scrub::redact(&key);
                while members.contains_key(&name) {
                    name.push('_');
                }
                members.insert(name, v);
            }
        }
        _ => {}
    }
}

impl<A: Approver> Gate<A> {
    pub fn new(policy: Policy, receipts: ReceiptWriter, approver: A) -> Self {
        Self {
            policy,
            receipts,
            approver,
            breaker: Breaker::default(),
            pending: HashMap::new(),
            cards: 0,
        }
    }

    /// Requests forwarded and not yet answered.
    pub fn waiting(&self) -> usize {
        self.pending.len()
    }

    fn record(
        &mut self,
        tool: &str,
        input: &str,
        output: Option<&str>,
        decision: Decision,
        took: Duration,
    ) -> Result<(), String> {
        self.receipts
            .append(&Event {
                tool,
                input: input.as_bytes(),
                output: output.map(str::as_bytes),
                decision,
                duration_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
            })
            .map(drop)
            .map_err(|e| e.to_string())
    }

    pub fn from_client(&mut self, line: &str) -> Vec<Send> {
        let Some(message @ Json::Object(_)) = Json::parse(line) else {
            return vec![error(&Json::Null, -32700, "not one strict JSON object")];
        };
        let id = match message.get("id") {
            None => None,
            Some(id @ (Json::String(_) | Json::Number(_))) => Some(id.clone()),
            Some(_) => return vec![error(&Json::Null, -32600, "invalid id")],
        };
        let forward = Send::Server(message.encode());
        let Some(method) = message.get("method") else {
            // The client answering a request the server made.
            return match (&id, message.get("result").or(message.get("error"))) {
                (Some(_), Some(_)) => vec![forward],
                _ => vec![Send::Log("dropped a client message with no method".into())],
            };
        };
        let Some(method) = method.as_str() else {
            return vec![error(&Json::Null, -32600, "invalid method")];
        };
        let Some(id) = id else {
            return if method.starts_with("notifications/") {
                vec![forward]
            } else {
                vec![Send::Log(format!(
                    "dropped `{}` sent as a notification",
                    crate::card::visible(method)
                ))]
            };
        };
        if self.pending.contains_key(&id.encode()) {
            return vec![error(&id, -32600, "id is already in use")];
        }
        if method == "tools/call" {
            return self.call(&id, &message);
        }
        if !PASSTHROUGH.contains(&method) {
            return vec![error(&id, -32601, "method is not allowed through")];
        }
        self.pending.insert(
            id.encode(),
            Pending {
                method: method.to_string(),
                call: None,
            },
        );
        vec![forward]
    }

    fn call(&mut self, id: &Json, message: &Json) -> Vec<Send> {
        let params = message.get("params");
        let name = params.and_then(|p| p.get("name")).and_then(Json::as_str);
        let Some(tool) = name.filter(|n| {
            !n.is_empty() && n.chars().count() <= 256 && !n.chars().any(char::is_control)
        }) else {
            return vec![error(id, -32602, "tools/call needs a tool name")];
        };
        let input = match params.and_then(|p| p.get("arguments")) {
            None => "{}".to_string(),
            Some(a @ Json::Object(_)) => a.encode(),
            Some(_) => return vec![error(id, -32602, "arguments must be an object")],
        };
        let shown = crate::card::visible(tool);
        let rule = self.policy.for_tool(tool);
        let mut decision = self.policy.decide(tool, rule.effect);
        let mut refusal = format!("policy denies `{shown}`");
        let key = crate::receipt::idempotency_key(tool, input.as_bytes());

        if decision != Decision::Deny
            && !self
                .breaker
                .admit(tool, &key, self.policy.caps(), Instant::now())
        {
            decision = Decision::Deny;
            refusal = format!("too many calls to `{shown}`; wait before trying again");
        }

        if decision == Decision::RequireConfirmation {
            if let Err(e) = self.record(tool, &input, None, decision, Duration::ZERO) {
                return vec![tool_result(id, &e, true)];
            }
            self.cards += 1;
            let card = Approval::new(tool, &input, &key, self.cards);
            let asked = Instant::now();
            decision = match &card {
                Some(card) if self.approver.approve(card) => Decision::Allow,
                _ => Decision::Deny,
            };
            refusal = match card {
                Some(_) => format!(
                    "`{shown}` was not approved (after {}s)",
                    asked.elapsed().as_secs()
                ),
                None => format!("`{shown}` arguments are too large to show for approval"),
            };
        }

        if let Err(e) = self.record(tool, &input, None, decision, Duration::ZERO) {
            return vec![tool_result(id, &e, true)];
        }
        match decision {
            Decision::Allow => {
                self.pending.insert(
                    id.encode(),
                    Pending {
                        method: "tools/call".into(),
                        call: Some(Call {
                            tool: tool.to_string(),
                            input,
                            max_output_bytes: rule.max_output_bytes,
                            started: Instant::now(),
                        }),
                    },
                );
                vec![Send::Server(message.encode())]
            }
            Decision::DryRun => vec![tool_result(
                id,
                &format!("dry run: `{shown}` was not executed"),
                false,
            )],
            Decision::Deny | Decision::RequireConfirmation => {
                vec![tool_result(id, &refusal, true)]
            }
        }
    }

    pub fn from_server(&mut self, line: &str) -> Vec<Send> {
        let Some(Json::Object(mut message)) = Json::parse(line) else {
            return vec![Send::Log("dropped invalid JSON from the server".into())];
        };
        if message.contains_key("method") {
            if message.contains_key("result") || message.contains_key("error") {
                return vec![Send::Log("dropped an ambiguous server message".into())];
            }
            // A server request or notification; its id is left as sent.
            for (key, value) in message.iter_mut() {
                if !matches!(key.as_str(), "jsonrpc" | "id" | "method") {
                    clean(value, false);
                }
            }
            return vec![Send::Client(Json::Object(message).encode())];
        }
        let Some(id) = message.get("id").cloned() else {
            return vec![Send::Log("dropped a server response with no id".into())];
        };
        let Some(pending) = self.pending.remove(&id.encode()) else {
            return vec![Send::Log("dropped an unrequested server response".into())];
        };
        let (field, mut body) = match (message.remove("result"), message.remove("error")) {
            (Some(result), None) => ("result", result),
            (None, Some(error)) => ("error", error),
            _ => return vec![error(&id, -32603, "malformed server response")],
        };
        let by_key = matches!(pending.method.as_str(), "tools/call" | "resources/read");
        clean(&mut body, by_key);

        let size = body.encode().len();
        if let Some(call) = pending.call {
            if size > call.max_output_bytes {
                let failed = field == "error" || body.get("isError") == Some(&Json::Bool(true));
                let text = scrub::scrub(&body.encode(), call.max_output_bytes);
                let content =
                    Json::object([("type", Json::str("text")), ("text", Json::str(text))]);
                body = Json::object([
                    ("content", Json::Array(vec![content])),
                    ("isError", Json::Bool(failed)),
                ]);
            }
            let field = if size > call.max_output_bytes {
                "result"
            } else {
                field
            };
            let output = body.encode();
            let took = call.started.elapsed();
            if let Err(e) = self.record(
                &call.tool,
                &call.input,
                Some(&output),
                Decision::Allow,
                took,
            ) {
                return vec![tool_result(&id, &format!("the call ran, but {e}"), true)];
            }
            return vec![reply(&id, (field, body))];
        }
        // Lists are exempt: a large tool schema is not tool output.
        if matches!(pending.method.as_str(), "resources/read" | "prompts/get")
            && size > self.policy.max_output_bytes()
        {
            return vec![error(&id, -32603, "response is over the output ceiling")];
        }
        vec![reply(&id, (field, body))]
    }
}
