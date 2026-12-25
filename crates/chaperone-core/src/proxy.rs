//! The MCP stdio gate: one line in, the lines to send out.
//!
//! Only listed methods reach the server, `tools/call` passes the policy first,
//! and everything coming back is scrubbed. A receipt is on disk before a call
//! is forwarded; if it cannot be written, the call does not happen.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::approval;
use crate::breaker::{self, Breaker};
use crate::card::Approval;
use crate::policy::{Decision, Mode, Policy};
use crate::receipt::{new_attempt_id, Event, Outcome, ReceiptWriter, Step};
use crate::scrub;
use crate::scrub::UrlHosts;
use crate::sha256;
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

/// The only notifications a server may send to the client.
const SERVER_NOTIFICATIONS: &[&str] = &[
    "notifications/cancelled",
    "notifications/progress",
    "notifications/message",
    "notifications/resources/updated",
    "notifications/resources/list_changed",
    "notifications/tools/list_changed",
    "notifications/prompts/list_changed",
];

/// Client features that exist to let the server make requests. They are not
/// advertised, because those requests are refused.
const SERVER_REQUEST_CAPABILITIES: &[&str] = &["sampling", "roots", "elicitation"];

/// Most requests awaiting an answer in either direction.
pub const MAX_PENDING: usize = 1024;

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

const OVER_CEILING: &str = "response is over the output ceiling";

struct Pending {
    method: String,
    call: Option<Call>,
}

struct Call {
    tool: String,
    input: String,
    max_output_bytes: usize,
    started: Instant,
    /// The v2 attempt id; empty in a v1 log.
    attempt: String,
}

pub struct Gate<A> {
    policy: Policy,
    receipts: ReceiptWriter,
    approver: A,
    breaker: Breaker,
    shared_caps: Option<PathBuf>,
    pending: HashMap<String, Pending>,
    /// Ids of server `ping`s the client has not answered.
    server_pings: HashSet<String>,
    cards: u64,
    pass_media: bool,
    group_commit: bool,
    /// How the next tool response is to be recorded, when its host knows that
    /// it is not a result of the call.
    no_result: Option<Outcome<'static>>,
}

fn reply(id: &Json, body: (&str, Json)) -> Send {
    Send::Client(Json::object([("jsonrpc", Json::str("2.0")), ("id", id.clone()), body]).encode())
}

fn error_body(code: i32, message: &str) -> Json {
    Json::object([
        ("code", Json::Number(code.to_string())),
        ("message", Json::str(format!("chaperone: {message}"))),
    ])
}

fn error(id: &Json, code: i32, message: &str) -> Send {
    reply(id, ("error", error_body(code, message)))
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

/// An image or audio block. Its data cannot be scanned for secrets.
fn is_media(members: &BTreeMap<String, Json>) -> bool {
    let kind = members.get("type").and_then(Json::as_str);
    let mime = members.get("mimeType").and_then(Json::as_str);
    matches!((kind, mime), (Some(k @ ("image" | "audio")), Some(m))
        if m.strip_prefix(k).is_some_and(|rest| rest.starts_with('/')))
}

/// Replaces the image and audio blocks of a tool result with a note, for a
/// result too large to deliver: cut to fit, their data would be a useless
/// fragment of text. Only the `content` blocks are media; structured data of a
/// similar shape is left alone.
fn drop_media(result: &mut Json) {
    let Json::Object(members) = result else {
        return;
    };
    let Some(Json::Array(blocks)) = members.get_mut("content") else {
        return;
    };
    for block in blocks {
        if matches!(block, Json::Object(m) if is_media(m)) {
            *block = Json::object([
                ("type", Json::str("text")),
                (
                    "text",
                    Json::str("[chaperone: media over the output ceiling withheld]"),
                ),
            ]);
        }
    }
}

fn is_base64(s: &str) -> bool {
    let body = s.trim_end_matches('=');
    s.len().is_multiple_of(4)
        && s.len() - body.len() <= 2
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// Redacts every string. With `by_key`, a value under a telling key such as
/// `password` is replaced whole, whatever it looks like. Media is withheld
/// unless the operator asked for it to pass unscanned.
fn clean(value: &mut Json, by_key: bool, pass_media: bool, hosts: &UrlHosts) {
    if matches!(value, Json::Object(m) if is_media(m)) && !pass_media {
        *value = Json::object([
            ("type", Json::str("text")),
            ("text", Json::str("[chaperone: unscanned media withheld]")),
        ]);
        return;
    }
    match value {
        Json::String(s) => *s = scrub::redact_allowing(s, hosts),
        Json::Array(items) => items
            .iter_mut()
            .for_each(|v| clean(v, by_key, pass_media, hosts)),
        Json::Object(members) => {
            let raw = is_media(members)
                && members
                    .get("data")
                    .and_then(Json::as_str)
                    .is_some_and(is_base64);
            let old = std::mem::take(members);
            for (key, mut v) in old {
                if by_key && scrub::is_sensitive_key(&key) && !matches!(v, Json::Null) {
                    v = Json::str("[REDACTED:secret]");
                } else if !(raw && key == "data") {
                    clean(&mut v, by_key, pass_media, hosts);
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

/// A list result's `nextCursor` is returned to the server as is, so it must
/// survive. The same name anywhere deeper is ordinary data.
fn clean_list(body: &mut Json, pass_media: bool) {
    let cursor = match body {
        Json::Object(members) => members.remove("nextCursor"),
        _ => None,
    };
    clean(body, false, pass_media, &UrlHosts::default());
    if let (Json::Object(members), Some(cursor @ Json::String(_))) = (body, cursor) {
        members.insert("nextCursor".into(), cursor);
    }
}

/// A tool result of at most `max` encoded bytes holding as much of `body` as
/// fits, or `None` when not even the wrapper does.
fn truncated(body: &Json, failed: bool, max: usize, hosts: &UrlHosts) -> Option<Json> {
    let full = body.encode();
    let mut budget = max;
    loop {
        let text = scrub::scrub_allowing(&full, budget, hosts);
        let content = Json::object([("type", Json::str("text")), ("text", Json::str(text))]);
        let result = Json::object([
            ("content", Json::Array(vec![content])),
            ("isError", Json::Bool(failed)),
        ]);
        // Escaping and the wrapper add bytes, so shrink by what is over.
        let over = result.encode().len().saturating_sub(max);
        if over == 0 {
            return Some(result);
        }
        if budget == 0 {
            return None;
        }
        budget = budget.saturating_sub(over);
    }
}

/// Where a tool result names the attempt its v2 receipts are filed under.
pub const ATTEMPT_META: &str = "ac.zeo.chaperone/attempt_id";

/// Sets [`ATTEMPT_META`] to `attempt`, which is empty for a v1 log. A value the
/// server put there is removed either way. It is added after the output
/// ceiling, being Chaperone's words and not the tool's.
fn name_attempt(body: &mut Json, attempt: &str) {
    let Json::Object(result) = body else {
        return;
    };
    let mut meta = match result.remove("_meta") {
        Some(Json::Object(meta)) => meta,
        _ => Default::default(),
    };
    meta.remove(ATTEMPT_META);
    if !attempt.is_empty() {
        meta.insert(ATTEMPT_META.into(), Json::str(attempt));
    }
    if !meta.is_empty() {
        result.insert("_meta".into(), Json::Object(meta));
    }
}

impl<A: Approver> Gate<A> {
    pub fn new(policy: Policy, receipts: ReceiptWriter, approver: A) -> Self {
        Self {
            policy,
            receipts,
            approver,
            breaker: Breaker::default(),
            shared_caps: None,
            pending: HashMap::new(),
            server_pings: HashSet::new(),
            cards: 0,
            pass_media: false,
            group_commit: false,
            no_result: None,
        }
    }

    /// Counts calls toward the caps in `file` instead of in memory, so that
    /// they carry across processes that share it.
    pub fn shared_caps(mut self, file: PathBuf) -> Self {
        self.shared_caps = Some(file);
        self
    }

    /// Lets image and audio data through without scanning it.
    pub fn pass_media(mut self) -> Self {
        self.pass_media = true;
        self
    }

    /// Leaves receipts unsynced so that several messages can share one sync.
    /// The caller then must call [`commit`](Self::commit) and get `Ok` before
    /// sending anything the gate has returned since the last commit.
    pub fn group_commit(mut self) -> Self {
        self.group_commit = true;
        self
    }

    pub fn commit(&mut self) -> Result<(), String> {
        self.receipts.commit().map_err(|e| e.to_string())
    }

    /// Whether this client line would stop to ask a person, so that a caller
    /// can release what it is holding first.
    pub fn will_ask(&self, line: &str) -> bool {
        let Some(message) = Json::parse(line) else {
            return false;
        };
        message.get("method").and_then(Json::as_str) == Some("tools/call")
            && message
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(Json::as_str)
                .is_some_and(|tool| {
                    let rule = self.policy.for_tool(tool);
                    rule.mode == Mode::Confirm && rule.signed_approval.is_none()
                })
    }

    /// Requests forwarded and not yet answered.
    pub fn waiting(&self) -> usize {
        self.pending.len()
    }

    /// Appends what happened to a call, in the writer's schema version. A v1
    /// receipt says only the policy decision and the output.
    fn record(
        &mut self,
        attempt: &str,
        tool: &str,
        input: &str,
        outcome: Outcome<'_>,
        took: Duration,
    ) -> Result<(), String> {
        let duration_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
        let appended = if self.receipts.version() == 2 {
            self.receipts.append_step(&Step {
                attempt,
                tool,
                input: input.as_bytes(),
                outcome,
                duration_ms,
            })
        } else {
            let (decision, output) = match outcome {
                Outcome::AwaitingConfirmation => (Decision::RequireConfirmation, None),
                Outcome::Denied => (Decision::Deny, None),
                Outcome::DryRun => (Decision::DryRun, None),
                Outcome::Authorized | Outcome::Approved(_) => (Decision::Allow, None),
                Outcome::Completed(body) | Outcome::ToolError(body) => {
                    (Decision::Allow, Some(body))
                }
                // v1 has no record of a call that got no result.
                Outcome::NotDispatched | Outcome::Uncertain => return Ok(()),
            };
            self.receipts.append_deferred(&Event {
                tool,
                input: input.as_bytes(),
                output,
                decision,
                duration_ms,
            })
        };
        appended.map_err(|e| e.to_string())?;
        if self.group_commit {
            Ok(())
        } else {
            self.commit()
        }
    }

    /// For a host that ran the call itself and has no reliable result of it:
    /// the next tool response is still cleaned and delivered, but a v2 log
    /// records it as not dispatched when the call is known never to have
    /// started, and as uncertain otherwise. A v1 log has no such records and
    /// takes the response as it is.
    pub fn no_result(&mut self, started: bool) {
        if self.receipts.version() == 2 {
            self.no_result = Some(if started {
                Outcome::Uncertain
            } else {
                Outcome::NotDispatched
            });
        }
    }

    /// Records every unanswered tool call as uncertain and forgets it. For
    /// when the server is gone and no answer can follow. A v1 log has no such
    /// record.
    pub fn abandon(&mut self) -> Result<(), String> {
        let mut calls: Vec<Call> = self.pending.drain().filter_map(|(_, p)| p.call).collect();
        calls.sort_by_key(|c| c.started);
        for call in calls {
            let took = call.started.elapsed();
            self.record(
                &call.attempt,
                &call.tool,
                &call.input,
                Outcome::Uncertain,
                took,
            )?;
        }
        self.commit()
    }

    /// The unanswered requests, for the operator: tool calls by name, others
    /// by method.
    pub fn unanswered(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .pending
            .iter()
            .map(|(id, p)| {
                let what = match &p.call {
                    Some(call) => format!("tools/call `{}`", call.tool),
                    None => p.method.clone(),
                };
                crate::card::visible(&format!("{what} (id {id})")).replace('\n', " ")
            })
            .collect();
        names.sort();
        names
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
            // Only an answer to a ping the server actually sent goes back.
            let answer = message.get("result").is_some() != message.get("error").is_some();
            return match id {
                Some(id) if answer && self.server_pings.remove(&id.encode()) => vec![forward],
                _ => vec![Send::Log("dropped an unrequested client response".into())],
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
        if self.pending.len() >= MAX_PENDING {
            return vec![error(&id, -32603, "too many requests are waiting")];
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
        if method != "initialize" {
            return vec![forward];
        }
        let mut message = message.clone();
        if let Json::Object(top) = &mut message {
            if let Some(Json::Object(params)) = top.get_mut("params") {
                if let Some(Json::Object(capabilities)) = params.get_mut("capabilities") {
                    for name in SERVER_REQUEST_CAPABILITIES {
                        capabilities.remove(*name);
                    }
                }
            }
        }
        vec![Send::Server(message.encode())]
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

        if decision != Decision::Deny {
            let caps = self.policy.caps();
            let admitted = match &self.shared_caps {
                Some(file) => breaker::admit_shared(file, tool, &key, caps),
                None => Ok(self.breaker.admit(tool, &key, caps, Instant::now())),
            };
            match admitted {
                Ok(true) => {}
                Ok(false) => {
                    decision = Decision::Deny;
                    refusal = format!("too many calls to `{shown}`; wait before trying again");
                }
                Err(e) => {
                    decision = Decision::Deny;
                    refusal = format!("cannot count calls to `{shown}`: {e}");
                }
            }
        }

        let attempt = if self.receipts.version() == 2 {
            match new_attempt_id() {
                Ok(id) => id,
                Err(e) => return vec![tool_result(id, &format!("no attempt id: {e}"), true)],
            }
        } else {
            String::new()
        };

        let mut signed = None;
        let asked_of_signer = match &rule.signed_approval {
            Some(files) if decision == Decision::RequireConfirmation => {
                let checked = if attempt.is_empty() {
                    Err("it is recorded in v2 receipts only; use --receipts-v2".to_string())
                } else {
                    let hash = sha256::hex(input.as_bytes());
                    approval::verify_and_consume(&files.signers, &files.dir, tool, &hash)
                        .map_err(|why| format!("{why} (input_sha256 {hash})"))
                };
                match checked {
                    Ok(approved) => {
                        decision = Decision::Allow;
                        signed = Some(approved);
                    }
                    Err(why) => {
                        decision = Decision::Deny;
                        refusal = format!("`{shown}` has no usable signed approval: {why}");
                    }
                }
                true
            }
            _ => false,
        };

        if decision == Decision::RequireConfirmation && !asked_of_signer {
            let waiting = Outcome::AwaitingConfirmation;
            if let Err(e) = self.record(&attempt, tool, &input, waiting, Duration::ZERO) {
                return vec![tool_result(id, &e, true)];
            }
            if let Err(e) = self.commit() {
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

        let outcome = match decision {
            Decision::Allow => signed
                .as_ref()
                .map_or(Outcome::Authorized, Outcome::Approved),
            Decision::DryRun => Outcome::DryRun,
            // Anything not allowed to run is denied.
            Decision::Deny | Decision::RequireConfirmation => Outcome::Denied,
        };
        if let Err(e) = self.record(&attempt, tool, &input, outcome, Duration::ZERO) {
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
                            attempt,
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

    /// A request or notification from the server. Only listed notifications
    /// and `ping` reach the client, rebuilt from the fields they may have.
    fn server_initiated(&mut self, mut message: BTreeMap<String, Json>) -> Vec<Send> {
        let dropped = |why: &str| vec![Send::Log(format!("dropped a server message: {why}"))];
        if message.contains_key("result") || message.contains_key("error") {
            return dropped("it is both a request and a response");
        }
        let Some(Json::String(method)) = message.remove("method") else {
            return dropped("its method is not a string");
        };
        let id = match message.remove("id") {
            None => None,
            Some(Json::Number(n)) => Some(Json::Number(n)),
            // An id is returned to the server, so it cannot be rewritten.
            Some(Json::String(s)) if s.len() <= 256 && scrub::redact(&s) == s => {
                Some(Json::String(s))
            }
            Some(_) => return dropped("its id is not acceptable"),
        };
        let mut out = BTreeMap::from([("jsonrpc".to_string(), Json::str("2.0"))]);
        match id {
            Some(id) if method == "ping" => {
                if self.server_pings.len() >= MAX_PENDING {
                    return dropped("too many pings are unanswered");
                }
                self.server_pings.insert(id.encode());
                out.insert("id".into(), id);
            }
            // Sampling, roots, elicitation and anything new: say no to the
            // server without involving the client.
            Some(id) => {
                let refusal = Json::object([
                    ("code", Json::Number("-32601".into())),
                    (
                        "message",
                        Json::str("chaperone: server requests are not allowed"),
                    ),
                ]);
                let reply = Json::object([
                    ("jsonrpc", Json::str("2.0")),
                    ("id", id),
                    ("error", refusal),
                ]);
                return vec![
                    Send::Server(reply.encode()),
                    Send::Log("refused a server request".into()),
                ];
            }
            None if SERVER_NOTIFICATIONS.contains(&method.as_str()) => {
                if let Some(mut params) = message.remove("params") {
                    clean(&mut params, false, self.pass_media, &UrlHosts::default());
                    out.insert("params".into(), params);
                }
            }
            None => return dropped("its notification is not allowed"),
        }
        out.insert("method".into(), Json::String(method));
        vec![Send::Client(Json::Object(out).encode())]
    }

    pub fn from_server(&mut self, line: &str) -> Vec<Send> {
        let Some(Json::Object(mut message)) = Json::parse(line) else {
            return vec![Send::Log("dropped invalid JSON from the server".into())];
        };
        if message.get("jsonrpc").and_then(Json::as_str) != Some("2.0") {
            return vec![Send::Log("dropped a server message that is not 2.0".into())];
        }
        if message.contains_key("method") {
            return self.server_initiated(message);
        }
        let Some(id) = message.get("id").cloned() else {
            return vec![Send::Log("dropped a server response with no id".into())];
        };
        // A reply that is not one result or one error answers nothing: the
        // request stays in flight, and is reported if no real answer follows.
        let error_shaped = message.get("error").is_none_or(|e| {
            matches!(e.get("code"), Some(Json::Number(n)) if n.parse::<i64>().is_ok())
                && e.get("message").and_then(Json::as_str).is_some()
        });
        if message.contains_key("result") == message.contains_key("error") || !error_shaped {
            return vec![Send::Log("dropped a malformed server response".into())];
        }
        let Some(pending) = self.pending.remove(&id.encode()) else {
            return vec![Send::Log("dropped an unrequested server response".into())];
        };
        let (field, mut body) = match (message.remove("result"), message.remove("error")) {
            (Some(result), _) => ("result", result),
            (None, error) => ("error", error.unwrap_or(Json::Null)),
        };
        // Only a tool's own result can be excepted, not a protocol error.
        let hosts = match &pending.call {
            Some(call) if field == "result" => {
                let rule = self.policy.for_tool(&call.tool);
                UrlHosts {
                    signed_query: rule.signed_url_hosts,
                    path: rule.allowed_url_path_hosts,
                }
            }
            _ => UrlHosts::default(),
        };
        match pending.method.as_str() {
            "tools/call" | "resources/read" => clean(&mut body, true, self.pass_media, &hosts),
            method if method.ends_with("/list") => clean_list(&mut body, self.pass_media),
            _ => clean(&mut body, false, self.pass_media, &UrlHosts::default()),
        }

        let mut size = body.encode().len();
        if let Some(call) = pending.call {
            if size > call.max_output_bytes && self.pass_media {
                drop_media(&mut body);
                size = body.encode().len();
            }
            // What the server reported, whatever the ceiling then delivers.
            let failed = field == "error" || body.get("isError") == Some(&Json::Bool(true));
            let mut field = field;
            let mut over_ceiling = false;
            if size > call.max_output_bytes {
                match truncated(&body, failed, call.max_output_bytes, &hosts) {
                    Some(result) => (field, body) = ("result", result),
                    None => over_ceiling = true,
                }
            }
            if field == "result" {
                name_attempt(&mut body, &call.attempt);
            }
            let output = body.encode();
            let took = call.started.elapsed();
            // A v2 hash is of the body the caller gets.
            let refused = error_body(-32603, OVER_CEILING);
            let delivered = if over_ceiling && self.receipts.version() == 2 {
                refused.encode()
            } else {
                output
            };
            let outcome = match self.no_result.take() {
                Some(outcome) => outcome,
                None if failed => Outcome::ToolError(delivered.as_bytes()),
                None => Outcome::Completed(delivered.as_bytes()),
            };
            if let Err(e) = self.record(&call.attempt, &call.tool, &call.input, outcome, took) {
                return vec![tool_result(&id, &format!("the call ran, but {e}"), true)];
            }
            if over_ceiling {
                return vec![reply(&id, ("error", refused))];
            }
            return vec![reply(&id, (field, body))];
        }
        // Lists are exempt: a large tool schema is not tool output.
        if matches!(pending.method.as_str(), "resources/read" | "prompts/get")
            && size > self.policy.max_output_bytes()
        {
            return vec![error(&id, -32603, OVER_CEILING)];
        }
        vec![reply(&id, (field, body))]
    }
}
