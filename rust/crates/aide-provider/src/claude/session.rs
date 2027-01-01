//! A running Claude Code session: what is written
//! to it, and what its stream-json lines say.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::desktop::{DesktopEntry, list_in_desktop};
use super::modes::is_native;
use super::{Log, titles};
use crate::{
    Backgrounder, Diagnosis, Done, DoneSignal, Error, Event, EventKind, EventSender, Failure, Gate, Input, ModeSetter,
    Proc, Question, QuestionItem, QuestionOption, Reply, Session, StartSpec, Started, Titler, ToolAction, ToolKind,
    Usage, classify as classify_text, event_channel, from_http_status, is_resume_rejected, keep_output, truncate,
};

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Go's json.Unmarshal into a field: null leaves it as it was.
fn nd<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// `line`: one line of Claude Code's stream-json output, the fields Aide
/// reads.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Line {
    #[serde(rename = "type", deserialize_with = "nd")]
    pub r#type: String,
    #[serde(deserialize_with = "nd")]
    pub subtype: String,
    #[serde(deserialize_with = "nd")]
    pub session_id: String,
    /// System init lines.
    #[serde(deserialize_with = "nd")]
    pub model: String,
    /// System session_title_changed lines.
    #[serde(deserialize_with = "nd")]
    pub title: String,
    pub message: Value,
    #[serde(deserialize_with = "nd")]
    pub request_id: String,
    pub request: Value,
    pub response: Value,
    #[serde(deserialize_with = "nd")]
    pub result: String,
    #[serde(deserialize_with = "nd")]
    pub is_error: bool,
    #[serde(rename = "isReplay", deserialize_with = "nd")]
    pub is_replay: bool,
    /// stream_event lines: an API streaming event, and the Task call it is
    /// part of (subagents; empty for the main conversation).
    pub event: Value,
    #[serde(rename = "parent_tool_use_id", deserialize_with = "nd")]
    pub parent_tool_id: String,
    /// Structured failure details on result lines (Claude Code 2.1.292:
    /// errors[] for a refused --resume, api_error_status for API errors,
    /// terminal_reason=prompt_too_long even when is_error is false).
    #[serde(deserialize_with = "nd")]
    pub errors: Vec<String>,
    #[serde(deserialize_with = "nd")]
    pub api_error_status: i32,
    #[serde(deserialize_with = "nd")]
    pub terminal_reason: String,
    #[serde(rename = "total_cost_usd", deserialize_with = "nd")]
    pub cost_usd: f64,
    #[serde(deserialize_with = "nd")]
    pub usage: LineUsage,
    /// rate_limit_event lines: a window's status, and when it resets.
    #[serde(rename = "rate_limit_info", deserialize_with = "nd")]
    pub rate_limit: RateLimit,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct LineUsage {
    #[serde(deserialize_with = "nd")]
    pub input_tokens: u64,
    #[serde(rename = "cache_creation_input_tokens", deserialize_with = "nd")]
    pub cache_create: u64,
    #[serde(rename = "cache_read_input_tokens", deserialize_with = "nd")]
    pub cache_read: u64,
    #[serde(deserialize_with = "nd")]
    pub output_tokens: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RateLimit {
    #[serde(deserialize_with = "nd")]
    pub status: String,
    /// Unix seconds.
    #[serde(rename = "resetsAt", deserialize_with = "nd")]
    pub resets_at: i64,
}

/// `content`: a block of a message.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Content {
    #[serde(rename = "type", deserialize_with = "nd")]
    r#type: String,
    #[serde(deserialize_with = "nd")]
    text: String,
    #[serde(deserialize_with = "nd")]
    tool_use_id: String,
    content: Value,
    #[serde(deserialize_with = "nd")]
    is_error: bool,
}

/// What a session starts with.
pub(super) struct Opts {
    pub proc: Proc,
    pub gate: Gate,
    pub mode: Arc<Mutex<String>>,
    pub log: Log,
    pub mcp_config_path: String,
    pub desktop: Option<DesktopEntry>,
    pub wake_grace: Duration,
}

pub(super) struct AskRequest {
    input: Map<String, Value>,
    questions: Vec<AskQuestion>,
}

/// `askQuestion`: one question of AskUserQuestion's input.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct AskQuestion {
    #[serde(deserialize_with = "nd")]
    question: String,
    #[serde(deserialize_with = "nd")]
    header: String,
    #[serde(deserialize_with = "nd")]
    options: Vec<AskOption>,
    #[serde(rename = "multiSelect", deserialize_with = "nd")]
    multi_select: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct AskOption {
    #[serde(deserialize_with = "nd")]
    label: String,
    #[serde(deserialize_with = "nd")]
    description: String,
}

pub(super) struct PermRequest {
    pub tool_name: String,
    pub input: Value,
}

/// A task the main conversation left running in the background.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BgTask {
    pub id: String,
    pub desc: String,
}

/// What Go's session keeps under its mutex.
#[derive(Default)]
pub(super) struct State {
    /// When the window a rate_limit_event of this turn said rejected the
    /// request resets (None: none did), for the turn's quota failure
    /// (工单 #292).
    pub quota_reset: Option<SystemTime>,
    pub req_seq: u64,
    /// The last CLI permission mode requested on the wire.
    pub cli_mode: String,
    /// The request id of an in-flight set_permission_mode, and the mode to
    /// take once it succeeds.
    pub pending_mode_id: String,
    pub pending_mode_to: String,
    /// The current turn: whether one is running, how many messages were
    /// written and echoed back, and the last result held back while the
    /// agent still had messages to take (with the usage of all held ones).
    pub in_turn: bool,
    pub interrupted: bool,
    pub sent: i64,
    pub seen: i64,
    pub held: Option<Event>,
    /// The prompt of the main conversation's last model request since the
    /// last result: how full the context is.
    pub ctx_tokens: u64,
    /// AskUserQuestion permission requests waiting for an answer, by
    /// request id; ask_calls are their tool calls (no tool events: the
    /// question is the event).
    pub asks: HashMap<String, AskRequest>,
    pub ask_calls: HashSet<String>,
    /// What Claude Code, in one of its own modes, asks permission for, by
    /// request id (工单 #200); r#ref is its session id.
    pub perms: HashMap<String, PermRequest>,
    pub r#ref: String,
    /// Claude Code answered initialize, after which a session_title_changed
    /// is a rename; my_titles: renames Aide asked for whose echo is still
    /// to come (titles.rs).
    pub title_ready: bool,
    pub my_titles: Vec<String>,
    /// The work the main conversation left running in the background, as
    /// Claude Code last listed it (bg_listed: it lists it), what of it
    /// ended between turns since a turn last ran, and Aide's own wake for
    /// that should Claude Code begin no turn (background.rs, 工单 #276).
    pub bg: Vec<BgTask>,
    pub bg_listed: bool,
    pub ended: Vec<String>,
    pub wake_timer: Option<tokio::task::AbortHandle>,
}

pub(super) struct Inner {
    pub me: Weak<Inner>,
    pub proc: Proc,
    pub gate: Gate,
    /// Its mode now: a preset its gate enforces or one of Claude Code's own
    /// (Go's atomic.Value; shared with the gate).
    pub mode: Arc<Mutex<String>>,
    pub log: Log,
    pub mcp_config_path: String,
    /// StartSpec::side.
    pub side: bool,
    /// How the Claude desktop app is to list a new session, once Claude
    /// Code started it (desktop.rs); None after.
    pub desktop: Mutex<Option<DesktopEntry>>,
    pub wake_grace: Duration,
    pub st: Mutex<State>,
    /// The events read and not handed to the reader yet; None once the
    /// output ended and the forwarder is to finish.
    pub emitter: Mutex<Option<mpsc::UnboundedSender<Event>>>,
    /// Closed by close: events are not read any more.
    pub closing: DoneSignal,
}

/// Starts the session's tasks and writes initialize, the title and the
/// first prompt (Go's Start after the process started).
pub(super) async fn start(o: Opts, spec: StartSpec) -> Result<Started, Error> {
    let (ev_tx, ev_rx) = event_channel();
    let (q_tx, q_rx) = mpsc::unbounded_channel();
    let cli_mode = super::modes::cli_mode(&lock(&o.mode));
    let inner = Arc::new_cyclic(|me| Inner {
        me: me.clone(),
        proc: o.proc,
        gate: o.gate,
        mode: o.mode,
        log: o.log,
        mcp_config_path: o.mcp_config_path,
        side: spec.side,
        desktop: Mutex::new(o.desktop),
        wake_grace: o.wake_grace,
        st: Mutex::new(State { cli_mode, ..Default::default() }),
        emitter: Mutex::new(Some(q_tx)),
        closing: DoneSignal::new(),
    });
    // Read before writing: Claude may fill stdout before it reads stdin.
    let (l_tx, l_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let p = inner.proc.clone();
    tokio::spawn(async move {
        let _ = p
            .lines(move |b| {
                let _ = l_tx.send(b.to_vec());
            })
            .await;
    });
    tokio::spawn(inner.clone().read(l_rx));
    tokio::spawn(forward(q_rx, ev_tx, inner.closing.done()));
    // The writes below wait while Claude does not read stdin (a prompt
    // larger than the pipe); giving up this future stops the process
    // (工单 #239 P-01).
    let mut guard = StopOnDrop(Some(inner.clone()));
    let r = first_writes(&inner, &spec).await;
    guard.0 = None;
    let started = Started { session: Arc::new(ClaudeSession(inner.clone())), events: ev_rx };
    match r {
        Ok(()) => Ok(started),
        // The process exited before reading stdin (e.g. auth failure): the
        // reader drains stdout so structured errors like FAILURE_KIND_AUTH
        // or stderr diagnostics are not swallowed as a broken pipe (#126).
        Err(e) if is_stdin_closed(&e) => Ok(started),
        Err(e) => {
            inner.close().await;
            Err(e)
        }
    }
}

async fn first_writes(s: &Arc<Inner>, spec: &StartSpec) -> Result<(), Error> {
    s.write(json!({"type": "control_request", "request_id": titles::TITLE_INIT,
        "request": {"subtype": "initialize",
            "hooks": {"PreToolUse": [{"matcher": null, "hookCallbackIds": ["gate"]}]}}}))
        .await?;
    // A title Aide holds that is not its default is Claude Code's too
    // (titles.rs): given before the first prompt, it makes up none.
    if !spec.auto_title && !spec.title.is_empty() && !spec.ephemeral {
        s.set_title(&spec.title).await?;
    }
    if !spec.standby {
        s.send(Input { text: spec.prompt.clone(), images: spec.images.clone(), ..Default::default() }).await?;
    }
    // A new session titled by default: the title Claude Code makes up.
    if spec.auto_title && spec.resume_ref.is_empty() && !spec.standby {
        s.ask_title(&spec.prompt).await?;
    }
    Ok(())
}

/// Stops the session when Start is given up before it returned.
struct StopOnDrop(Option<Arc<Inner>>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(s) = self.0.take() {
            s.closing.close();
            if let Ok(h) = tokio::runtime::Handle::try_current() {
                h.spawn(async move { s.close().await });
            }
        }
    }
}

/// `isStdinClosed`: a stdin write failed because the child process already
/// exited and closed its stdin pipe (EPIPE on Unix, ERROR_NO_DATA /
/// ERROR_BROKEN_PIPE on Windows, or the pipe closed here once the process
/// was waited for), as the error's text says it.
pub(super) fn is_stdin_closed(e: &Error) -> bool {
    let msg = e.text().to_lowercase();
    ["broken pipe", "file already closed", "read/write on closed pipe", "pipe is being closed", "pipe has been ended"]
        .iter()
        .any(|w| msg.contains(w))
}

/// `forward`: hands the queued events to the reader in order, also once
/// the process ended: what it wrote last (the turn's result) is still to
/// be read. After close an event that does not fit is dropped: nobody
/// reads them. The events end once the output ended and all were handed
/// over.
async fn forward(mut q: mpsc::UnboundedReceiver<Event>, tx: EventSender, closing: Done) {
    while let Some(e) = q.recv().await {
        tokio::select! {
            biased;
            _ = tx.send(e) => {}
            _ = closing.clone().wait() => {}
        }
    }
}

impl Inner {
    pub(super) fn mode_now(&self) -> String {
        lock(&self.mode).clone()
    }

    pub(super) fn store_mode(&self, m: &str) {
        *lock(&self.mode) = m.to_string();
    }

    /// `emit`: queues e for the reader of events. Reading the output never
    /// waits for that reader (工单 #239 P-L03).
    pub(super) fn emit(&self, e: Event) {
        if let Some(tx) = lock(&self.emitter).as_ref() {
            let _ = tx.send(e);
        }
    }

    pub(super) async fn write(&self, v: Value) -> Result<(), Error> {
        self.proc.write_line(v.to_string().as_bytes()).await
    }

    fn remove_mcp_config(&self) {
        if !self.mcp_config_path.is_empty() {
            let _ = std::fs::remove_file(&self.mcp_config_path);
        }
    }

    pub(super) async fn close(&self) {
        self.closing.close();
        if let Some(t) = lock(&self.st).wake_timer.take() {
            t.abort();
        }
        self.proc.stop(Duration::from_secs(3)).await;
        self.remove_mcp_config();
    }

    pub(super) async fn send(&self, input: Input) -> Result<(), Error> {
        {
            let mut st = lock(&self.st);
            st.in_turn = true;
            st.interrupted = false;
            st.sent += 1;
        }
        self.write_user(input).await
    }

    /// `Steer`: writes a message while a turn runs. Claude takes it at the
    /// next tool boundary of the turn; when the turn has no boundary left
    /// it ends with a result and runs the message as one more turn.
    /// Results are held back until every message was taken, so either way
    /// it is one turn here.
    async fn steer(&self, input: Input) -> Result<(), Error> {
        {
            let mut st = lock(&self.st);
            if !st.in_turn {
                return Err(Error::new("no turn is running"));
            }
            st.sent += 1; // with the check: a result read meanwhile is held back
        }
        self.write_user(input).await
    }

    /// `writeUser`: writes a message already counted in sent; images go as
    /// base64 image blocks after the text.
    pub(super) async fn write_user(&self, mut input: Input) -> Result<(), Error> {
        if self.side && input.text.trim_start().starts_with('/') {
            // A command of Claude Code's may run or write what no gate is
            // asked about: in a side chat it is only words.
            input.text.insert_str(0, "The owner asks: ");
        }
        let content = if input.images.is_empty() {
            Value::String(input.text)
        } else {
            let mut blocks = vec![json!({"type": "text", "text": input.text})];
            for img in &input.images {
                if let Ok(b) = std::fs::read(&img.path) {
                    blocks.push(json!({"type": "image", "source": {"type": "base64", "media_type": img.media_type,
                        "data": base64::engine::general_purpose::STANDARD.encode(b)}}));
                }
            }
            Value::Array(blocks)
        };
        let r = self.write(json!({"type": "user", "message": {"role": "user", "content": content}})).await;
        if r.is_err() {
            lock(&self.st).sent -= 1;
        }
        r
    }

    async fn interrupt(&self) -> Result<(), Error> {
        let id = {
            let mut st = lock(&self.st);
            st.interrupted = true;
            st.req_seq += 1;
            format!("aide-int-{}", st.req_seq)
        };
        self.write(json!({"type": "control_request", "request_id": id, "request": {"subtype": "interrupt"}})).await
    }

    /// `Answer`: answers an AskUserQuestion: the permission request is
    /// allowed with the answers (by question text) added to the tool's
    /// input, or denied with the reason; or a permission question.
    async fn answer(&self, id: &str, r: Reply) -> Result<(), Error> {
        if let Some(res) = self.answer_permission(id, &r).await {
            return res;
        }
        let Some(a) = lock(&self.st).asks.remove(id) else { return Err(Error::new("no such question")) };
        let mut resp = json!({"behavior": "deny", "message": r.message});
        if !r.declined {
            let mut answers = Map::new();
            for x in &r.answers {
                if let Some(i) = leading_int(&x.item_id)
                    && i >= 1
                    && (i as usize) <= a.questions.len()
                {
                    answers.insert(a.questions[i as usize - 1].question.clone(), Value::String(x.value()));
                }
            }
            let mut input = a.input.clone();
            input.insert("answers".into(), Value::Object(answers));
            resp = json!({"behavior": "allow", "updatedInput": input});
        }
        self.write(json!({"type": "control_response",
            "response": {"subtype": "success", "request_id": id, "response": resp}}))
            .await
    }

    /// `read`: handles the output's lines in order; once it ended, a result
    /// held back is reported, and the events end after the last.
    async fn read(self: Arc<Self>, mut lines: mpsc::UnboundedReceiver<Vec<u8>>) {
        while let Some(b) = lines.recv().await {
            self.line(&b).await;
        }
        // The process exited with a message it never took (a refused
        // --resume exits before taking the prompt): report the result.
        let held = lock(&self.st).held.take();
        if let Some(e) = held {
            self.emit(e);
        }
        self.remove_mcp_config();
        lock(&self.emitter).take();
    }

    async fn line(&self, b: &[u8]) {
        let Ok(l) = serde_json::from_slice::<Line>(b) else { return };
        match l.r#type.as_str() {
            // Output between turns: a turn Claude Code began by itself.
            "stream_event" | "assistant" => self.wake(),
            "user" if !l.is_replay => self.wake(),
            _ => {}
        }
        match l.r#type.as_str() {
            "system" => self.system(&l, b),
            "stream_event" => {
                let ev = &l.event;
                let text = ev.pointer("/delta/text").and_then(Value::as_str).unwrap_or("");
                if l.parent_tool_id.is_empty()
                    && ev.get("type").and_then(Value::as_str) == Some("content_block_delta")
                    && ev.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta")
                    && !text.is_empty()
                {
                    self.emit(Event { kind: EventKind::AgentDraft, text: text.into(), ..Default::default() });
                }
            }
            "assistant" => self.assistant(&l),
            "user" => self.user(&l),
            "rate_limit_event" => {
                // The window that rejected a request, and when it resets:
                // what claude-agent-acp's -32003 says of a used-up quota
                // (工单 #292).
                if l.rate_limit.status == "rejected" && l.rate_limit.resets_at > 0 {
                    lock(&self.st).quota_reset = Some(aide_base::unixtime::from_unix(l.rate_limit.resets_at, 0));
                }
            }
            "result" => self.result(&l),
            "control_request" => self.handle_control(&l.request_id, &l.request).await,
            "control_response" => self.handle_control_response(&l.response),
            _ => {}
        }
    }

    fn system(&self, l: &Line, b: &[u8]) {
        if self.background(&l.subtype, b) {
            return;
        }
        if l.subtype == "session_title_changed" {
            self.title_changed(&l.title);
            return;
        }
        // It compacted its context (auto, or /compact): the line after
        // which its conversation is the summary (工单 #292). A subagent's
        // own context is not the session's.
        if l.subtype == "compact_boundary" {
            if l.parent_tool_id.is_empty() {
                self.emit(Event { kind: EventKind::Compacted, ..Default::default() });
            }
            return;
        }
        if l.subtype == "init" && !l.session_id.is_empty() {
            let d = {
                let mut d = lock(&self.desktop);
                if d.as_ref().is_some_and(|d| d.id == l.session_id) { d.take() } else { None }
            };
            if let Some(d) = d {
                list_in_desktop(&d, &self.log);
            }
            lock(&self.st).r#ref = l.session_id.clone();
            let mode = self.reported_mode(b);
            self.emit(Event {
                kind: EventKind::Ref,
                r#ref: l.session_id.clone(),
                model: l.model.clone(),
                mode,
                ..Default::default()
            });
        } else {
            let m = self.reported_mode(b);
            if !m.is_empty() {
                // It changed its mode (工单 #200): left plan for the one it
                // was in once the plan was approved, say.
                let r#ref = lock(&self.st).r#ref.clone();
                self.emit(Event { kind: EventKind::Ref, r#ref, mode: m, ..Default::default() });
            }
        }
    }

    fn assistant(&self, l: &Line) {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Msg {
            #[serde(deserialize_with = "nd")]
            content: Vec<Content>,
            usage: Option<LineUsage>,
        }
        let m: Msg = serde_json::from_value(l.message.clone()).unwrap_or_default();
        // A subagent's requests have their own context.
        if let Some(u) = &m.usage
            && l.parent_tool_id.is_empty()
        {
            let n = u.input_tokens + u.cache_create + u.cache_read;
            if n > 0 {
                lock(&self.st).ctx_tokens = n;
            }
        }
        for c in m.content {
            if c.r#type == "text" && !c.text.trim().is_empty() {
                self.emit(Event { kind: EventKind::AgentMessage, text: c.text, ..Default::default() });
            }
        }
    }

    fn user(&self, l: &Line) {
        if l.is_replay {
            lock(&self.st).seen += 1;
            return;
        }
        let content = l.message.get("content").cloned().unwrap_or(Value::Null);
        let Ok(cs) = serde_json::from_value::<Vec<Content>>(content) else { return };
        for c in cs {
            if c.r#type != "tool_result" {
                continue;
            }
            if lock(&self.st).ask_calls.remove(&c.tool_use_id) {
                continue;
            }
            let (summary, truncated) = keep_output(&tool_result_text(&c.content));
            self.emit(Event {
                kind: EventKind::ToolResult,
                call_id: c.tool_use_id,
                summary,
                is_error: c.is_error,
                truncated,
                ..Default::default()
            });
        }
    }

    fn result(&self, l: &Line) {
        let mut e = Event {
            kind: EventKind::TurnCompleted,
            text: l.result.clone(),
            is_error: l.is_error,
            usage: Usage {
                input_tokens: l.usage.input_tokens + l.usage.cache_create + l.usage.cache_read,
                output_tokens: l.usage.output_tokens,
                cost_usd: l.cost_usd,
                ..Default::default()
            },
            ..Default::default()
        };
        let reset = lock(&self.st).quota_reset.take();
        if let Some(mut f) = result_failure(l, &self.proc.stderr_tail()) {
            // A limit the turn's rate_limit_event rejected is a used-up
            // window, not a burst's 429: a quota, until it resets (as
            // claude-agent-acp's -32003, 工单 #292).
            let limited = f.kind == FailureKind::FAILURE_KIND_QUOTA || f.kind == FailureKind::FAILURE_KIND_RATE_LIMIT;
            if limited
                && let Some(r) = reset
                && let Ok(left) = r.duration_since(SystemTime::now())
                && !left.is_zero()
            {
                // Whole seconds, not before it.
                let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
                (f.kind, f.retry_after) = (FailureKind::FAILURE_KIND_QUOTA, Duration::from_secs(secs));
            }
            e.is_error = true;
            if e.text.trim().is_empty() {
                e.text = f.message.clone();
            }
            e.failure = Some(f);
        }
        let mut st = lock(&self.st);
        e.usage.context_tokens = std::mem::take(&mut st.ctx_tokens);
        if let Some(h) = &st.held {
            e.usage = add_usage(&h.usage, &e.usage);
        }
        // Steered messages are next: the turn goes on, also after an error
        // result, which Claude Code goes on from to the next message
        // (工单 #239 P-L01).
        if st.seen < st.sent && !st.interrupted {
            st.held = Some(e);
            return;
        }
        st.seen = st.sent;
        (st.held, st.in_turn, st.interrupted) = (None, false, false);
        drop(st);
        self.emit(e);
    }

    async fn handle_control(&self, id: &str, raw: &Value) {
        let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let subtype = s(raw, "subtype");
        // hook_callback: the hook input; can_use_tool: the tool input.
        let raw_input = raw.get("input").cloned().unwrap_or(Value::Null);
        let tool_name = s(raw, "tool_name");
        let (in_tool, in_input, in_use_id) = if subtype == "hook_callback" {
            (
                s(&raw_input, "tool_name"),
                raw_input.get("tool_input").cloned().unwrap_or(Value::Null),
                s(&raw_input, "tool_use_id"),
            )
        } else {
            Default::default()
        };
        let native = is_native(&self.mode_now());
        let resp = if subtype == "hook_callback" && in_tool == "AskUserQuestion" {
            // Asking is no action the preset limits; the question follows
            // as a permission request.
            lock(&self.st).ask_calls.insert(in_use_id);
            json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow"}})
        } else if subtype == "can_use_tool" && tool_name == "AskUserQuestion" {
            if self.ask(id, &raw_input) {
                return; // answered by answer
            }
            json!({"behavior": "deny", "message": "Aide could not read this question; ask in your reply instead."})
        } else if subtype == "can_use_tool" && native {
            let mut denied = None;
            if tool_name != "ExitPlanMode" {
                let d = self.gate.decide(classify(&tool_name, &raw_input)).await;
                if !d.allow {
                    let why = if d.reason.is_empty() { "not permitted by Aide".to_string() } else { d.reason };
                    denied = Some(json!({"behavior": "deny", "message": why}));
                }
            }
            match denied {
                Some(r) => r,
                // In one of its own modes, what Claude Code would ask the
                // person is asked (工单 #200): a call, or its plan once it
                // has one.
                None if self.ask_permission(id, raw) => return, // answered by answer
                None => json!({"behavior": "deny", "message": "Aide could not read this permission request."}),
            }
        } else if subtype == "can_use_tool" && tool_name == "ExitPlanMode" {
            json!({"behavior": "deny", "message": "This session does not use plan mode: go ahead with the plan."})
        } else if subtype == "hook_callback" {
            let mut a = classify(&in_tool, &in_input);
            a.call_id = in_use_id;
            let d = self.gate.decide(a.clone()).await;
            self.emit(Event {
                kind: EventKind::ToolCall,
                call_id: a.call_id.clone(),
                tool_kind: a.kind,
                tool_name: a.name.clone(),
                summary: a.summary.clone(),
                decision: Some(d.clone()),
                ..Default::default()
            });
            if d.allow && is_native(&self.mode_now()) {
                // No say: Claude Code's own mode decides; an allow would
                // skip it (工单 #200).
                json!({})
            } else {
                json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                    "permissionDecision": if d.allow { "allow" } else { "deny" },
                    "permissionDecisionReason": d.reason}})
            }
        } else {
            // Other permission prompts: deny, as without a permission host.
            // The hook already decided on the tool.
            json!({"behavior": "deny", "message": "not permitted by Aide"})
        };
        let _ = self
            .write(json!({"type": "control_response",
                "response": {"subtype": "success", "request_id": id, "response": resp}}))
            .await;
    }

    /// `ask`: turns an AskUserQuestion permission request into a question.
    fn ask(&self, id: &str, raw: &Value) -> bool {
        let Value::Object(input) = raw else { return false };
        #[derive(Deserialize)]
        struct In {
            #[serde(default, deserialize_with = "nd")]
            questions: Vec<AskQuestion>,
        }
        let Ok(parsed) = serde_json::from_value::<In>(raw.clone()) else { return false };
        if parsed.questions.is_empty() {
            return false;
        }
        let items = parsed
            .questions
            .iter()
            .enumerate()
            .map(|(i, x)| QuestionItem {
                id: (i + 1).to_string(),
                header: x.header.clone(),
                text: x.question.clone(),
                multi_select: x.multi_select,
                allow_other: true,
                options: x
                    .options
                    .iter()
                    .map(|o| QuestionOption { label: o.label.clone(), description: o.description.clone() })
                    .collect(),
                ..Default::default()
            })
            .collect();
        lock(&self.st).asks.insert(id.into(), AskRequest { input: input.clone(), questions: parsed.questions });
        self.emit(Event {
            kind: EventKind::Question,
            question: Some(Question { id: id.into(), items }),
            ..Default::default()
        });
        true
    }
}

/// The integer an id starts with (Go's Sscanf "%d").
fn leading_int(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let (sign, digits) = match s.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let n: String = digits.chars().take_while(|c| c.is_ascii_digit()).collect();
    n.parse::<i64>().ok().map(|n| sign * n)
}

/// `addUsage`: b, the later result's usage, added to a; the context is
/// the later one's (a's when b's says none).
fn add_usage(a: &Usage, b: &Usage) -> Usage {
    Usage {
        input_tokens: a.input_tokens + b.input_tokens,
        output_tokens: a.output_tokens + b.output_tokens,
        cost_usd: a.cost_usd + b.cost_usd,
        context_tokens: if b.context_tokens != 0 { b.context_tokens } else { a.context_tokens },
        ..Default::default()
    }
}

/// `ResultFailure`: classifies a result line (None: the turn succeeded).
/// The stderr tail is consulted only when the result itself says nothing
/// recognizable.
pub fn result_failure(l: &Line, stderr: &str) -> Option<Failure> {
    let mut msg = l.errors.join("; ").trim().to_string();
    if msg.is_empty() {
        msg = l.result.trim().to_string();
    }
    if l.terminal_reason == "prompt_too_long" {
        if msg.is_empty() {
            msg = "the conversation exceeds the model's context window".into();
        }
        let mut f = Failure::new(FailureKind::FAILURE_KIND_CONTEXT_OVERFLOW, msg);
        f.http_status = l.api_error_status;
        return Some(f);
    }
    if !l.is_error {
        return None;
    }
    if l.subtype == "error_max_turns" {
        let m = if msg.is_empty() { "maximum number of turns reached".to_string() } else { msg };
        return Some(Failure::new(FailureKind::FAILURE_KIND_LIMIT_REACHED, m));
    }
    let mut f = Failure { message: msg.clone(), http_status: l.api_error_status, ..Default::default() };
    f.kind = if is_resume_rejected(&msg) {
        FailureKind::FAILURE_KIND_RESUME_REJECTED
    } else if l.api_error_status != 0 {
        from_http_status(l.api_error_status, &msg)
    } else {
        classify_text(&msg)
    };
    if f.kind == FailureKind::FAILURE_KIND_UNKNOWN && !stderr.is_empty() {
        let tail = stderr.trim().rsplit('\n').next().unwrap_or("").trim().to_string();
        let k = classify_text(&tail);
        if k != FailureKind::FAILURE_KIND_UNKNOWN {
            f.kind = k;
            f.message = if msg.is_empty() { tail } else { msg };
        }
    }
    if f.message.is_empty() {
        let why = [l.subtype.as_str(), l.terminal_reason.as_str(), "no details"]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        f.message = format!("claude reported an error ({why})");
    }
    Some(f)
}

/// `toolResultText`: a tool result's text, however its content comes.
fn tool_result_text(raw: &Value) -> String {
    match raw {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(_) => match serde_json::from_value::<Vec<Content>>(raw.clone()) {
            Ok(parts) => parts.into_iter().filter(|p| p.r#type == "text").map(|p| p.text).collect(),
            Err(_) => raw.to_string(),
        },
        _ => raw.to_string(),
    }
}

/// `Classify`: maps a Claude tool call to a normalized action.
pub fn classify(name: &str, input: &Value) -> ToolAction {
    let f = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let raw = if input.is_null() { Vec::new() } else { input.to_string().into_bytes() };
    let mut a = ToolAction { name: name.into(), raw, ..Default::default() };
    match name {
        "Read" => (a.kind, a.paths, a.summary) = (ToolKind::Read, vec![f("file_path")], f("file_path")),
        "Glob" | "Grep" | "LS" => {
            a.kind = ToolKind::Search;
            a.summary = format!("{} {}", f("pattern"), f("path")).trim().to_string();
            if !f("path").is_empty() {
                a.paths = vec![f("path")];
            }
        }
        "Edit" | "MultiEdit" | "Write" => {
            (a.kind, a.paths, a.summary) = (ToolKind::Edit, vec![f("file_path")], f("file_path"))
        }
        "NotebookEdit" => (a.kind, a.paths, a.summary) = (ToolKind::Edit, vec![f("notebook_path")], f("notebook_path")),
        "Bash" | "BashOutput" | "KillShell" | "PowerShell" | "pwsh" => {
            (a.kind, a.command, a.summary) = (ToolKind::Shell, f("command"), f("command"))
        }
        "WebFetch" | "WebSearch" => (a.kind, a.summary) = (ToolKind::Network, f("url") + &f("query")),
        _ => {
            a.kind = if name.starts_with("mcp__") { ToolKind::Mcp } else { ToolKind::Other };
            a.summary = f("description");
        }
    }
    a.summary = truncate(&a.summary, 500).0;
    a
}

/// A Claude Code session.
pub struct ClaudeSession(pub(super) Arc<Inner>);

impl ClaudeSession {
    /// Its mode now (tests).
    #[doc(hidden)]
    pub fn mode_now(&self) -> String {
        self.0.mode_now()
    }

    /// The request id of a set_permission_mode not answered yet (tests).
    #[doc(hidden)]
    pub fn pending_mode(&self) -> String {
        lock(&self.0.st).pending_mode_id.clone()
    }
}

#[async_trait]
impl Session for ClaudeSession {
    async fn send(&self, input: Input) -> Result<(), Error> {
        self.0.send(input).await
    }

    async fn steer(&self, input: Input) -> Result<(), Error> {
        self.0.steer(input).await
    }

    async fn answer(&self, question_id: &str, reply: Reply) -> Result<(), Error> {
        self.0.answer(question_id, reply).await
    }

    async fn interrupt(&self) -> Result<(), Error> {
        self.0.interrupt().await
    }

    async fn close(&self) -> Result<(), Error> {
        self.0.close().await;
        Ok(())
    }

    fn done(&self) -> Done {
        self.0.proc.done()
    }

    fn err(&self) -> Option<Error> {
        self.0.proc.err()
    }

    fn pgid(&self) -> i32 {
        self.0.proc.pgid()
    }

    fn last_activity(&self) -> Option<SystemTime> {
        self.0.proc.last_output()
    }

    fn diagnose(&self) -> Diagnosis {
        self.0.proc.diagnose()
    }

    fn as_mode_setter(&self) -> Option<&dyn ModeSetter> {
        Some(self)
    }

    fn as_titler(&self) -> Option<&dyn Titler> {
        Some(self)
    }

    fn as_backgrounder(&self) -> Option<&dyn Backgrounder> {
        Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[async_trait]
impl ModeSetter for ClaudeSession {
    /// `SetMode`: its mode from its next tool call on (工单 #180 C): a
    /// preset Aide's gate enforces, or one of Claude Code's own, which
    /// Claude Code is told to take while it runs (工单 #200).
    async fn set_mode(&self, mode: &str) -> Result<(), Error> {
        if mode.is_empty() || !super::valid_mode(mode) {
            return Err(Error::new(format!("mode {mode:?}: not offered (available: {})", super::modes::mode_list())));
        }
        self.0.set_mode(mode).await
    }
}

#[async_trait]
impl Titler for ClaudeSession {
    async fn set_title(&self, title: &str) -> Result<(), Error> {
        self.0.set_title(title).await
    }
}

impl Backgrounder for ClaudeSession {
    /// Whether work the agent left running in the background goes on.
    fn background(&self) -> bool {
        !lock(&self.0.st).bg.is_empty()
    }
}
