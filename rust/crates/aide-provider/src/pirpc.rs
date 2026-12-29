//! The JSONL rpc protocol over stdio that pi (`pi --mode rpc`) and its
//! fork oh-my-pi (`omp --mode rpc-ui`) speak (Go's provider/pi and
//! provider/omp, one session type twice over there): a `prompt` command
//! starts a turn, `abort` interrupts it; the agent streams
//! `message_update` deltas, tool executions and `turn_end` (one model call
//! and the tools it ran), and ends the prompt's turn with `agent_end`.
//! omp also opens with `ready`, answered with `negotiate_protocol`.

use std::any::Any;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::cliagent::{Out, StopOnDrop, lock, nullable, object_line, read_lines};
use crate::{
    Diagnosis, Done, DoneSignal, Error, Event, EventKind, Failure, Input, Proc, Reply, Session, StartSpec, Started,
    ToolKind, classify, event_channel, fail,
};

/// What sets omp's protocol apart from pi's.
pub(crate) struct Dialect {
    /// The agent's name, in its messages.
    pub name: &'static str,
    /// `--mode`.
    pub mode: &'static str,
    /// What a prompt command's id starts with.
    pub prompt_id: &'static str,
    /// omp: the ready / negotiate_protocol handshake (v1 servers send no
    /// ready, so Start waits for it only a moment).
    pub handshake: bool,
    /// pi: agent_end's messages hold the reply when nothing streamed.
    pub messages: bool,
}

/// `rpcEnvelope` / `ompEnvelope`: what either writes, as far as Aide reads
/// it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Envelope {
    #[serde(rename = "type", deserialize_with = "nullable")]
    kind: String,
    #[serde(rename = "protocolVersion", deserialize_with = "nullable")]
    protocol_version: i64,
    success: Option<bool>,
    #[serde(deserialize_with = "nullable")]
    error: String,
    #[serde(deserialize_with = "nullable")]
    message: String,
    #[serde(deserialize_with = "nullable")]
    delta: String,
    #[serde(deserialize_with = "nullable")]
    text: String,
    #[serde(rename = "toolCallId", deserialize_with = "nullable")]
    tool_call_id: String,
    #[serde(rename = "toolName", deserialize_with = "nullable")]
    tool_name: String,
    args: Option<Box<RawValue>>,
    result: Option<Box<RawValue>>,
    #[serde(rename = "isError", deserialize_with = "nullable")]
    is_error: bool,
    #[serde(rename = "assistantMessageEvent", deserialize_with = "nullable")]
    assistant: Assistant,
    #[serde(deserialize_with = "nullable")]
    messages: Vec<Message>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Assistant {
    #[serde(deserialize_with = "nullable")]
    delta: String,
    #[serde(rename = "type", deserialize_with = "nullable")]
    kind: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Message {
    #[serde(deserialize_with = "nullable")]
    role: String,
    content: Value,
}

/// The turn as the output tells it.
#[derive(Default)]
struct Turn {
    in_turn: bool,
    /// The reply of the model call under way.
    text: String,
    /// The turn's last reply, for its completion.
    last: String,
}

pub(crate) struct RpcSession {
    d: &'static Dialect,
    proc: Proc,
    seq: AtomicU64,
    st: Mutex<Turn>,
    /// Closed by the ready line, or when the output ended (omp).
    ready: DoneSignal,
    done: DoneSignal,
    closing: DoneSignal,
}

/// `Start` once the binary is found: the session file it runs (resumed, or
/// a new one named after new_ref in temp_dir), the process, its first
/// prompt.
pub(crate) async fn start(d: &'static Dialect, bin: &str, spec: StartSpec) -> Result<Started, Error> {
    let session_file = session_file(d, &spec);
    let mut args: Vec<String> = vec!["--mode".into(), d.mode.into(), "--session".into(), session_file.clone()];
    if !spec.model.is_empty() {
        args.extend(["--model".into(), spec.model.clone()]);
    }
    let env = if spec.env.is_empty() { None } else { Some(&spec.env[..]) };
    let proc = Proc::start(bin, &args, &spec.work_dir, env)
        .map_err(|e| fail(FailureKind::FAILURE_KIND_START_FAILED, e.to_string()))?;
    let mut guard = StopOnDrop(Some(proc.clone()));
    let s = Arc::new(RpcSession {
        d,
        proc,
        seq: AtomicU64::new(0),
        st: Mutex::new(Turn::default()),
        ready: DoneSignal::new(),
        done: DoneSignal::new(),
        closing: DoneSignal::new(),
    });
    let (tx, events) = event_channel();
    let out = Out { tx, closing: s.closing.done() };
    out.emit(Event { kind: EventKind::Ref, r#ref: session_file, model: spec.model.clone(), ..Default::default() })
        .await;
    tokio::spawn(s.clone().read(read_lines(&s.proc), out));
    if d.handshake {
        // The optional v1/v2 handshake, not holding up a v1 server.
        let _ = tokio::time::timeout(Duration::from_millis(150), s.ready.done().wait()).await;
    }
    if !spec.standby && (!spec.prompt.is_empty() || !spec.images.is_empty() || !spec.files.is_empty()) {
        let mut text = spec.prompt.clone();
        if !spec.instructions.is_empty() {
            text = format!("{}\n\n{text}", spec.instructions);
        }
        if let Err(e) = s.send(Input { text, images: spec.images, files: spec.files }).await {
            guard.0 = None;
            let _ = s.close().await;
            return Err(e);
        }
    }
    guard.0 = None;
    Ok(Started { session: s, events })
}

/// The session file: the one resumed, else new_ref (or `<name>-<now>`)
/// with ".jsonl" in temp_dir; with no temp_dir, the name itself.
fn session_file(d: &Dialect, spec: &StartSpec) -> String {
    if !spec.resume_ref.is_empty() {
        return spec.resume_ref.clone();
    }
    let mut r = spec.new_ref.clone();
    if r.is_empty() {
        r = format!("{}-{}", d.name, crate::cliagent::unix_nano());
    }
    if spec.temp_dir.is_empty() { r } else { crate::cliagent::join(&[&spec.temp_dir, &format!("{r}.jsonl")]) }
}

impl RpcSession {
    async fn write(&self, v: Value) -> Result<(), Error> {
        self.proc.write_line(v.to_string().as_bytes()).await
    }

    fn next_id(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.seq.fetch_add(1, Ordering::Relaxed) + 1)
    }

    async fn read(self: Arc<Self>, mut lines: mpsc::UnboundedReceiver<Vec<u8>>, out: Out) {
        while let Some(b) = lines.recv().await {
            let Some(line) = object_line(&b) else { continue };
            let Ok(env) = serde_json::from_str::<Envelope>(&line) else { continue };
            for e in self.handle(env).await {
                out.emit(e).await;
            }
        }
        self.ready.close();
        self.proc.done().wait().await;
        let still_in_turn = std::mem::take(&mut lock(&self.st).in_turn);
        if still_in_turn {
            let msg = self.proc.err().map_or_else(|| format!("{} process exited", self.d.name), |e| e.to_string());
            out.emit(Event {
                kind: EventKind::TurnCompleted,
                is_error: true,
                text: msg.clone(),
                failure: Some(Failure::new(FailureKind::FAILURE_KIND_AGENT_CRASHED, msg)),
                ..Default::default()
            })
            .await;
        }
        drop(out);
        self.done.close();
    }

    /// The events one line of output makes.
    async fn handle(&self, env: Envelope) -> Vec<Event> {
        match env.kind.as_str() {
            "ready" if self.d.handshake => {
                if env.protocol_version >= 2 {
                    let id = self.next_id("neg");
                    let _ = self.write(json!({"id": id, "protocolVersion": 2, "type": "negotiate_protocol"})).await;
                }
                self.ready.close();
                vec![]
            }
            "response" => {
                if env.success == Some(false) && !env.error.is_empty() {
                    let was_in_turn = std::mem::take(&mut lock(&self.st).in_turn);
                    if was_in_turn {
                        return vec![failed(env.error)];
                    }
                }
                vec![]
            }
            "message_update" => {
                // Only text_delta is reply text: thinking_delta and
                // toolcall_delta (a tool call's arguments) are not (工单
                // #297).
                if !env.assistant.kind.is_empty() && env.assistant.kind != "text_delta" {
                    return vec![];
                }
                let delta = [env.assistant.delta, env.delta, env.text].into_iter().find(|d| !d.is_empty());
                let Some(delta) = delta else { return vec![] };
                lock(&self.st).text.push_str(&delta);
                vec![Event { kind: EventKind::AgentDraft, text: delta, ..Default::default() }]
            }
            "tool_execution_start" => vec![Event {
                kind: EventKind::ToolCall,
                call_id: env.tool_call_id,
                tool_kind: ToolKind::Other,
                tool_name: env.tool_name,
                summary: env.args.map(|a| a.get().to_string()).unwrap_or_default(),
                ..Default::default()
            }],
            "tool_execution_end" => vec![Event {
                kind: EventKind::ToolResult,
                call_id: env.tool_call_id,
                tool_name: env.tool_name,
                summary: env.result.map(|r| r.get().trim_matches('"').to_string()).unwrap_or_default(),
                is_error: env.is_error,
                ..Default::default()
            }],
            "turn_end" => {
                // One model call (and the tools it ran) ended; the prompt's
                // turn goes on until agent_end (工单 #297).
                let text = {
                    let mut st = lock(&self.st);
                    let text = std::mem::take(&mut st.text).trim().to_string();
                    if !text.is_empty() {
                        st.last = text.clone();
                    }
                    text
                };
                if text.is_empty() {
                    return vec![];
                }
                vec![Event { kind: EventKind::AgentMessage, text, ..Default::default() }]
            }
            "agent_end" => {
                let (was_in_turn, mut text, mut last) = {
                    let mut st = lock(&self.st);
                    let t = std::mem::take(&mut *st);
                    (t.in_turn, t.text.trim().to_string(), t.last)
                };
                if text.is_empty() && last.is_empty() && self.d.messages {
                    text = last_assistant_text(&env.messages);
                }
                if text.is_empty() && last.is_empty() {
                    text = env.text.trim().to_string();
                }
                let mut evs = Vec::new();
                if !text.is_empty() {
                    evs.push(Event { kind: EventKind::AgentMessage, text: text.clone(), ..Default::default() });
                    last = text;
                }
                if was_in_turn || !last.is_empty() {
                    evs.push(Event { kind: EventKind::TurnCompleted, text: last, ..Default::default() });
                }
                evs
            }
            "error" => {
                let msg = [env.error, env.message]
                    .into_iter()
                    .find(|m| !m.is_empty())
                    .unwrap_or_else(|| format!("{} error", self.d.name));
                let was_in_turn = std::mem::take(&mut lock(&self.st).in_turn);
                if was_in_turn {
                    return vec![failed(msg)];
                }
                let failure = Some(Failure::new(classify(&msg), msg.clone()));
                vec![Event { kind: EventKind::Error, text: msg, failure, ..Default::default() }]
            }
            _ => vec![],
        }
    }
}

/// A turn that failed with msg.
fn failed(msg: String) -> Event {
    Event {
        kind: EventKind::TurnCompleted,
        is_error: true,
        failure: Some(Failure::new(classify(&msg), msg.clone())),
        text: msg,
        ..Default::default()
    }
}

/// `extractLastAssistantText`: the last assistant message's text, its
/// content a string or a list of parts with text.
fn last_assistant_text(msgs: &[Message]) -> String {
    for m in msgs.iter().rev() {
        if m.role != "assistant" {
            continue;
        }
        match &m.content {
            Value::String(s) if !s.trim().is_empty() => return s.trim().to_string(),
            Value::Array(items) => {
                let parts: Vec<&str> = items
                    .iter()
                    .filter_map(|i| i.as_object()?.get("text")?.as_str())
                    .filter(|t| !t.is_empty())
                    .collect();
                if !parts.is_empty() {
                    return parts.join("\n").trim().to_string();
                }
            }
            _ => {}
        }
    }
    String::new()
}

#[async_trait]
impl Session for RpcSession {
    async fn send(&self, input: Input) -> Result<(), Error> {
        let id = self.next_id(self.d.prompt_id);
        {
            let mut st = lock(&self.st);
            st.in_turn = true;
            st.text.clear();
            st.last.clear();
        }
        self.write(json!({"id": id, "message": input.text, "type": "prompt"})).await
    }

    async fn steer(&self, _input: Input) -> Result<(), Error> {
        Err(Error::new(format!("{} does not support mid-turn steering", self.d.name)))
    }

    async fn answer(&self, _question_id: &str, _reply: Reply) -> Result<(), Error> {
        Err(Error::new(format!("{} does not support interactive question answers", self.d.name)))
    }

    async fn interrupt(&self) -> Result<(), Error> {
        let id = self.next_id("abort");
        self.write(json!({"id": id, "type": "abort"})).await
    }

    async fn close(&self) -> Result<(), Error> {
        self.closing.close();
        self.proc.stop(Duration::from_secs(2)).await;
        Ok(())
    }

    fn done(&self) -> Done {
        self.done.done()
    }

    fn err(&self) -> Option<Error> {
        self.proc.err()
    }

    fn pgid(&self) -> i32 {
        self.proc.pgid()
    }

    fn last_activity(&self) -> Option<SystemTime> {
        self.proc.last_output()
    }

    fn diagnose(&self) -> Diagnosis {
        self.proc.diagnose()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(s: &str) -> Envelope {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn envelope_reads_go_zero_values() {
        let e = env(r#"{"type":"message_update","delta":null,"assistantMessageEvent":null,"args":{"cmd": "ls"}}"#);
        assert_eq!(e.kind, "message_update");
        assert_eq!(e.delta, "");
        assert_eq!(e.assistant.kind, "");
        assert_eq!(e.args.unwrap().get(), r#"{"cmd": "ls"}"#);
        assert!(serde_json::from_str::<Envelope>(r#"{"type":1}"#).is_err());
    }

    #[test]
    fn last_assistant_text_takes_the_last_with_text() {
        let e = env(r#"{"type":"agent_end","messages":[
                {"role":"assistant","content":"first"},
                {"role":"assistant","content":[{"type":"text","text":"a"},{"type":"image"},{"text":"b"}]},
                {"role":"user","content":"later"},
                {"role":"assistant","content":[{"type":"thinking"}]}]}"#);
        assert_eq!(last_assistant_text(&e.messages), "a\nb");
        let e = env(r#"{"messages":[{"role":"assistant","content":"  only  "},{"role":"assistant","content":"  "}]}"#);
        assert_eq!(last_assistant_text(&e.messages), "only");
        assert_eq!(last_assistant_text(&[]), "");
    }

    #[test]
    fn session_file_names() {
        let d = &Dialect { name: "pi", mode: "rpc", prompt_id: "req", handshake: false, messages: true };
        let spec = |resume: &str, new: &str, tmp: &str| StartSpec {
            resume_ref: resume.into(),
            new_ref: new.into(),
            temp_dir: tmp.into(),
            ..Default::default()
        };
        assert_eq!(session_file(d, &spec("/s/a.jsonl", "n", "/t")), "/s/a.jsonl");
        assert_eq!(session_file(d, &spec("", "n", "/t")), crate::cliagent::join(&["/t", "n.jsonl"]));
        assert_eq!(session_file(d, &spec("", "n", "")), "n");
        assert!(session_file(d, &spec("", "", "")).starts_with("pi-"));
    }
}
