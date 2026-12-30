//! `transcript.go` (Go's dshnative): a DSH session's log as Aide's
//! session events.

use aide_proto::aide::session::v1::session_event::Kind;
use aide_proto::aide::session::v1::{
    AgentMessage, Failure as PbFailure, FailureKind, SessionEvent, StatusChanged, ToolCall, ToolResult, TurnCompleted,
    TurnStarted, UserMessage,
};
use buffa::MessageField;
use serde::Deserialize;

use super::dshnative::{LogEvent, Parsed, Sender, is_compaction};
use crate::{Failure, ToolKind, attached_files, classify as classify_failure, tool_title, truncate};

/// `inlineOutput`: how much of a tool's output an event carries, as for
/// Aide's own sessions (EVENT_VIEW_FULL).
const INLINE_OUTPUT: usize = 16 << 10;

/// `RequestPrefix`: starts the request id of every message Aide sends into
/// a DSH session (through the bridge); DSH keeps it as the message's rpcId.
/// The messages sent before the rename have the old prefix (legacy).
pub const REQUEST_PREFIX: &str = "aide-";

/// `fromPreface`: starts what the bridge puts before an agent's message for
/// the session's model (apps/dsh-bridge, "from").
const FROM_PREFACE: &str = "[Aide] A message ";

#[derive(Deserialize, Default)]
#[serde(default)]
struct Content {
    #[serde(deserialize_with = "super::nul")]
    r#type: String,
    #[serde(deserialize_with = "super::nul")]
    text: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Source {
    #[serde(deserialize_with = "super::nul")]
    kind: String,
    #[serde(rename = "rpcId", deserialize_with = "super::nul")]
    rpc_id: String,
}

/// `message`: the part of a DSH message (@deepseek-ai/dsh-llm) shown.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Message {
    #[serde(deserialize_with = "super::nul")]
    content: Vec<Content>,
    #[serde(deserialize_with = "super::nul")]
    source: Source,
    #[serde(rename = "toolCallId", deserialize_with = "super::nul")]
    tool_call_id: String,
    #[serde(rename = "isError", deserialize_with = "super::nul")]
    is_error: bool,
}

impl Message {
    /// `text`: the message's text blocks; with files, those it carries are
    /// named too.
    fn text(&self, files: bool) -> String {
        let mut parts = Vec::new();
        for c in &self.content {
            if c.r#type == "text" {
                parts.push(c.text.clone());
            } else if files && (c.r#type == "image" || c.r#type == "file") {
                parts.push(format!("[{}]", c.r#type));
            }
        }
        parts.join("\n")
    }
}

/// Go's json.Unmarshal of e's data into T: None where it fails (no data
/// at all included).
fn data<T: for<'de> Deserialize<'de>>(e: &LogEvent) -> Option<T> {
    e.data.as_ref().and_then(|d| serde_json::from_str(d.get()).ok())
}

/// Go's json.Unmarshal with its error ignored.
fn data_or_default<T: for<'de> Deserialize<'de> + Default>(e: &LogEvent) -> T {
    data(e).unwrap_or_default()
}

/// `appended`: the event entered the conversation where it stands. DSH
/// also logs copies that replace a stretch of it for the model (a
/// compaction's summary): those are not what was said.
fn appended(e: &LogEvent) -> bool {
    e.surface_op.as_ref().is_some_and(|s| s.get() == "\"append\"")
}

/// `userText`: what was written, when e is a prompt (DSH also logs as user
/// messages the context it adds itself); and the id it came with, when
/// sent from Aide (one Aide made), else "".
pub(crate) fn user_text(e: &LogEvent) -> Option<(String, String)> {
    if e.r#type != "user/message" || !appended(e) {
        return None;
    }
    let m: Message = data(e)?;
    if m.source.kind != "user" {
        return None;
    }
    let (words, all) = (m.text(false), m.text(true));
    // The pictures Aide sent with it are in its list.
    let text = if attached_files(&words).is_empty() { all } else { words };
    Some(sent_from_aide(text, &m.source.rpc_id))
}

/// A message's text as it was written, and the request id it came with
/// when Aide sent it, else "": an agent's, which the bridge prefaced for
/// the model with who wrote it, is shown as the agent's (Sender), without
/// that.
pub fn sent_from_aide(text: String, rpc_id: &str) -> (String, String) {
    if !rpc_id.starts_with(REQUEST_PREFIX) && !rpc_id.starts_with(aide_base::legacy::DSH_REQUEST) {
        return (text, String::new());
    }
    match text.split_once("\n\n") {
        Some((_, rest)) if text.starts_with(FROM_PREFACE) => (rest.to_string(), rpc_id.to_string()),
        _ => (text, rpc_id.to_string()),
    }
}

fn ts_ms(ms: i64) -> buffa_types::google::protobuf::Timestamp {
    buffa_types::google::protobuf::Timestamp {
        seconds: ms.div_euclid(1000),
        nanos: (ms.rem_euclid(1000) * 1_000_000) as i32,
        ..Default::default()
    }
}

/// `transcript`: the conversation as Aide's session events: turns started
/// and completed, the owner's prompts, DSH's replies, tool calls and
/// results, and its compactions (a StatusChanged, reason "compacted").
pub(crate) fn transcript(p: &Parsed, who: Option<Sender>) -> Vec<SessionEvent> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Turn {
        #[serde(deserialize_with = "super::nul")]
        turn: u32,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Wrapped {
        #[serde(deserialize_with = "super::nul")]
        message: Message,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Call {
        #[serde(rename = "callId", deserialize_with = "super::nul")]
        call_id: String,
        #[serde(deserialize_with = "super::nul")]
        name: String,
        #[serde(deserialize_with = "super::nul")]
        arguments: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ErrorMsg {
        #[serde(deserialize_with = "super::nul")]
        message: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Reason {
        #[serde(deserialize_with = "super::nul")]
        kind: String,
        #[serde(deserialize_with = "super::nul")]
        error: ErrorMsg,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct End {
        #[serde(deserialize_with = "super::nul")]
        turn: u32,
        #[serde(deserialize_with = "super::nul")]
        reason: Reason,
    }
    let mut out = Vec::new();
    for e in &p.events {
        let kind = match e.r#type.as_str() {
            "turn/start" => {
                let d: Turn = data_or_default(e);
                Kind::TurnStarted(Box::new(TurnStarted { turn: d.turn, ..Default::default() }))
            }
            "user/message" => {
                let Some((text, rpc_id)) = user_text(e) else { continue };
                let mut um = UserMessage { text, ..Default::default() };
                if !rpc_id.is_empty() {
                    // sent from Aide: the owner, or an agent the machine recorded
                    um.from = "owner".into();
                    um.client_message_ids = vec![rpc_id.clone()];
                    um.attachments = attached_files(&um.text);
                    if let Some(who) = who {
                        let (from, name) = who(&rpc_id);
                        if !from.is_empty() {
                            (um.from, um.from_name) = (from, name);
                        }
                    }
                }
                Kind::UserMessage(Box::new(um))
            }
            "assistant/message" => {
                let Some(d) = data::<Wrapped>(e).filter(|_| appended(e)) else { continue };
                let text = d.message.text(false);
                if text.is_empty() {
                    continue;
                }
                Kind::AgentMessage(Box::new(AgentMessage { text, ..Default::default() }))
            }
            "tool/call" => {
                let d: Call = data_or_default(e);
                let (args, _) = truncate(&d.arguments, 500);
                Kind::ToolCall(Box::new(ToolCall {
                    call_id: d.call_id,
                    kind: ToolKind::Other.as_str().into(),
                    title: tool_title(&d.name, d.arguments.as_bytes()),
                    name: d.name,
                    summary: args,
                    ..Default::default()
                }))
            }
            "tool/result" => {
                let Some(d) = data::<Wrapped>(e) else { continue };
                let (text, cut) = truncate(&d.message.text(false), INLINE_OUTPUT);
                Kind::ToolResult(Box::new(ToolResult {
                    call_id: d.message.tool_call_id,
                    summary: text,
                    is_error: d.message.is_error,
                    truncated: cut,
                    ..Default::default()
                }))
            }
            "turn/end" => {
                let d: End = data_or_default(e);
                Kind::TurnCompleted(Box::new(turn_end(d.turn, &d.reason.kind, &d.reason.error.message)))
            }
            "compaction/end" => {
                if !is_compaction(e) {
                    continue;
                }
                Kind::Status(Box::new(StatusChanged { reason: "compacted".into(), ..Default::default() }))
            }
            _ => continue,
        };
        out.push(SessionEvent {
            seq: e.seq + 1,
            ts: MessageField::some(ts_ms(e.time)),
            kind: Some(kind),
            ..Default::default()
        });
    }
    out
}

/// `turnEnd`: a turn ended for reason (DSH's TurnEndReason kind).
pub(crate) fn turn_end(turn: u32, reason: &str, message: &str) -> TurnCompleted {
    let mut t = TurnCompleted { turn, ..Default::default() };
    let fail = |t: &mut TurnCompleted, kind: FailureKind, msg: &str| {
        t.is_error = true;
        t.failure = MessageField::some(PbFailure { kind: kind.into(), message: msg.into(), ..Default::default() });
    };
    match reason {
        "completed" | "forked" => {}
        "aborted" => fail(&mut t, FailureKind::FAILURE_KIND_INTERRUPTED, "interrupted"),
        // DSH stopped mid-turn, and closed it when it opened the session again
        "interrupted" => fail(&mut t, FailureKind::FAILURE_KIND_AGENT_CRASHED, "DSH stopped before the turn ended"),
        "max-tokens" => fail(&mut t, FailureKind::FAILURE_KIND_LIMIT_REACHED, "the model reached its output limit"),
        "blocked" => fail(&mut t, FailureKind::FAILURE_KIND_REFUSED, "blocked"),
        "error" => {
            // Classified as Aide's own sessions' failures, so the apps say what it was (工单 #105).
            t.is_error = true;
            t.failure = MessageField::some(Failure::new(classify_failure(message), message).proto());
        }
        other => fail(&mut t, FailureKind::FAILURE_KIND_UNKNOWN, other),
    }
    t
}
