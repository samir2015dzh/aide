//! An ACP session (`session`): the agent's process, JSON-RPC over its
//! stdio, and what it says made events; and `Provider.Start`.
//!
//! Its stdout is read line by line on a task of its own and handled in
//! order on another, which awaits the gate (as Go's reader goroutine calls
//! it); events go through a queue a third task hands to the events channel,
//! so reading the agent never waits for the reader of events (工单 #239
//! P-L03).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

use super::autoallow::{action_paths, classify_auto_allow, is_destructive};
use super::banner::{backend_failure, maybe_banner, streamed_failure};
use super::classify::{ToolCall, ToolCallWire, classify, decision_sig, has_input};
use super::config::{SessionConfig, SetPlan};
use super::{
    BY_ITSELF, CallError, DshRun, IN_DESKTOP, PERM_ALLOW_ONCE, PERM_ALLOW_SESSION, PERM_DENY, Provider, RpcError,
    base64, classified, file_uri, go_quote, lock, resume_error,
};
use crate::{
    AutoAllowSetter, Backgrounder, Decision, Diagnosis, Done, DoneSignal, Error, Event, EventKind, EventSender, Events,
    Failure, File, Gate, Input, ModeSetter, ModelSetter, Offers, PRESET_FULL_ACCESS, PRESET_READ_ONLY,
    PRESET_WORKSPACE_WRITE, Proc, Question, QuestionItem, QuestionOption, Reply, SHOWN_AS_IMAGE, StartSpec, Started,
    Steerer, Titler, ToolAction, Usage, err_mode_fixed, event_channel, fail, failure_of, keep_output,
};

mod background;
mod dsh;

pub(crate) use background::Timing;

/// `closeWait`: how long Close waits for session/close.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// `maxInlineAudio`: the largest audio file sent inline (base64).
const MAX_INLINE_AUDIO: i64 = 3584 << 10;

/// `acpInitResult`: initialize's result.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct InitResult {
    #[serde(deserialize_with = "super::nul")]
    pub protocol_version: u32,
    pub agent_info: AgentInfo,
    pub agent_capabilities: AgentCapabilities,
    #[serde(deserialize_with = "super::nul")]
    pub auth_methods: Vec<AuthMethod>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct AgentInfo {
    #[serde(deserialize_with = "super::nul")]
    pub name: String,
    #[serde(deserialize_with = "super::nul")]
    pub title: String,
    #[serde(deserialize_with = "super::nul")]
    pub version: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct AgentCapabilities {
    #[serde(deserialize_with = "super::nul")]
    pub load_session: bool,
    pub prompt_capabilities: PromptCapabilities,
    pub session_capabilities: SessionCapabilities,
    pub auth: AuthCapabilities,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct PromptCapabilities {
    #[serde(deserialize_with = "super::nul")]
    pub image: bool,
    #[serde(deserialize_with = "super::nul")]
    pub audio: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct SessionCapabilities {
    pub resume: Option<Value>,
    pub close: Option<Value>,
    pub fork: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct AuthCapabilities {
    pub logout: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct AuthMethod {
    #[serde(deserialize_with = "super::nul")]
    pub id: String,
}

/// `hasCap`: a capability that is there (not null, not false).
pub(crate) fn has_cap(v: &Option<Value>) -> bool {
    !matches!(v, None | Some(Value::Null) | Some(Value::Bool(false)))
}

impl InitResult {
    /// `toCapabilities`: what Aide can do with the agent, as initialize
    /// says: a model is chosen (and changed between turns) through the
    /// session's model option or session/set_model; reasoning efforts and
    /// modes only once a session's configuration shows them; native fork
    /// when advertised (#206).
    pub fn capabilities(&self) -> crate::Capabilities {
        let c = &self.agent_capabilities;
        crate::Capabilities {
            select_model: true,
            switch_model_in_session: true,
            fork: has_cap(&c.session_capabilities.fork),
            rollback: true, // Aide's worktree rollback, a fresh conversation after (审计 F)
            resume: c.load_session || has_cap(&c.session_capabilities.resume),
            images: c.prompt_capabilities.image,
            audio: c.prompt_capabilities.audio,
            relogin: has_cap(&c.auth.logout), // its sign-out, to sign in afresh (工单 #238)
            ..Default::default()
        }
    }

    /// `authMethod`: the first of want the agent offers.
    pub fn auth_method(&self, want: &[String]) -> Option<String> {
        want.iter().find(|w| self.auth_methods.iter().any(|o| &o.id == *w)).cloned()
    }
}

/// The sessionId a result names ("" none).
pub(crate) fn session_id_of(res: &[u8]) -> String {
    serde_json::from_slice::<Value>(res)
        .ok()
        .and_then(|v| v.get("sessionId").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

type RpcResult = Result<Vec<u8>, CallError>;

/// What waits for a response.
enum Pending {
    /// A call's: its result goes to the sender; the method it was.
    Call(oneshot::Sender<RpcResult>, &'static str),
    /// session/prompt's: it ends the turn.
    Prompt,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PermOption {
    #[serde(deserialize_with = "super::nul")]
    option_id: String,
    #[serde(deserialize_with = "super::nul")]
    kind: String,
}

/// `pendingPerm`: a permission request the owner is asked about.
struct PendingPerm {
    req_id: Value,
    options: Vec<PermOption>,
    tc: ToolCall,
    act: ToolAction,
    session_key: String,
    destructive: bool,
}

/// `form`: an elicitation waiting for an answer: its request id and fields
/// in order.
struct Form {
    req_id: Value,
    fields: Vec<FormField>,
}

struct FormField {
    name: String,
    typ: String,
    multi: bool,
    /// Option label → value.
    values: HashMap<String, Value>,
}

/// The session's state under its lock (Go's `mu`).
#[derive(Default)]
struct State {
    next_id: i64,
    pending: HashMap<i64, Pending>,
    /// Per turn, for its time to first output and streaming (工单 #208).
    prompt_sent_at: Option<Instant>,
    first_output_at: Option<Instant>,
    /// How large the agent says its context is (the latest usage_update's
    /// size, 工单 #287); 0 until one says.
    ctx_window: u64,
    /// The current turn: streamed message text not yet emitted, and the
    /// last complete message (the turn's result).
    msg: String,
    last: String,
    /// The tool calls the turn made, and the last one's title (工单 #201).
    turn_calls: usize,
    turn_tool: String,
    /// The message so far may be a failure banner still coming: its drafts
    /// are held back until it is not, or the turn ends.
    held: bool,
    /// Tool calls seen: what is known so far, the gate's decision and its
    /// fingerprint, and whether the result was reported.
    known: HashMap<String, ToolCall>,
    calls: HashMap<String, Decision>,
    call_sigs: HashMap<String, String>,
    finished: HashSet<String>,
    /// Calls the agent asked permission for; denied calls it ran anyway
    /// (reported once).
    asked: HashSet<String>,
    overran: HashSet<String>,
    /// What the owner allowed for the session, and the questions asked of
    /// them (工单 #210).
    session_allowed: HashSet<String>,
    perms: HashMap<String, PendingPerm>,
    perm_seq: i64,
    forms: HashMap<String, Form>,
    /// Shows what the agent says by itself between turns once it pauses.
    wake: Option<JoinHandle<()>>,
    /// Turns sent in this process, and the first one's request (DSH's,
    /// sent again for a key not loaded yet).
    sent: usize,
    first_prompt: Option<Value>,
}

#[derive(Default)]
struct Queue {
    events: Vec<Event>,
    ended: bool,
    closed: bool,
}

struct Inner {
    name: String,
    proc: Proc,
    gate: Option<Gate>,
    /// The mode Aide's own gate enforces (Antigravity's), changed while it
    /// runs (工单 #170).
    live_mode: Option<Arc<Mutex<String>>>,
    /// A one-off turn (工单 #222): Antigravity's server forgets it as it
    /// closes.
    ephemeral: bool,
    /// Sees each session's answer and configuration update (Antigravity's
    /// catalogs): its data, and whether it is a new session's.
    catalog: Mutex<Option<Catalog>>,
    /// Sees every session/update as it came (the plan usage's ask).
    on_update: Mutex<Option<OnUpdate>>,
    /// The gate as the start was given it (auto-allow checks it first).
    orig_gate: Option<Gate>,
    work_dir: String,
    start_mode: String,
    /// The agent's mode is set as its process starts (DSH's presets).
    fixed_mode: bool,
    /// The DSH Host in DSH Desktop runs it (Native); waking: the turn under
    /// way is one begun there.
    native: bool,
    waking: AtomicBool,
    /// DeepSeek Harness: its first turn is sent again once if it failed for
    /// a key not loaded yet; its compactions are read from its log, in the
    /// home env names. interrupted: set by Interrupt until the next Send,
    /// and a stopped turn is not sent again; stop_mu orders the two.
    dsh: bool,
    env: Vec<String>,
    interrupted: AtomicBool,
    stop_mu: tokio::sync::Mutex<()>,
    compact: Mutex<dsh::Compact>,
    /// Calls running in the background (Antigravity's).
    bg: Mutex<background::Bg>,
    bg_running: AtomicBool,
    timing: Timing,
    session_id: Mutex<String>,
    /// The agent takes image or audio content blocks; session/close.
    images: AtomicBool,
    audio: AtomicBool,
    closes: AtomicBool,
    /// session/load replays the conversation: not new events.
    replaying: AtomicBool,
    /// "", "once" or "session".
    auto_allow: Mutex<String>,
    /// A turn (session/prompt) is in progress; woke: when the agent last
    /// said something outside one (unix nanoseconds).
    prompting: AtomicBool,
    woke: AtomicI64,
    /// What the session said of its options (工单 #170).
    cfg: Mutex<Option<SessionConfig>>,
    /// One setting changed at a time.
    set_mu: tokio::sync::Mutex<()>,
    q: Mutex<Queue>,
    qwake: Notify,
    closing: DoneSignal,
    st: Mutex<State>,
}

/// What a connection is opened with.
pub(crate) struct Opts {
    pub name: String,
    pub proc: Proc,
    pub gate: Option<Gate>,
    pub live_mode: Option<Arc<Mutex<String>>>,
    pub ephemeral: bool,
    pub orig_gate: Option<Gate>,
    pub work_dir: String,
    pub start_mode: String,
    pub fixed_mode: bool,
    pub native: bool,
    pub dsh: bool,
    pub env: Vec<String>,
    pub timing: Timing,
}

/// A connection to an agent's process: the JSON-RPC and the session state.
#[derive(Clone)]
pub(crate) struct Conn(Arc<Inner>);

impl Conn {
    /// A connection of a process that answers to nothing but the handshake.
    pub fn open(name: String, proc: Proc, gate: Option<Gate>) -> (Conn, Events) {
        Conn::open_with(Opts {
            name,
            proc,
            orig_gate: gate.clone(),
            gate,
            live_mode: None,
            ephemeral: false,
            work_dir: String::new(),
            start_mode: String::new(),
            fixed_mode: false,
            native: false,
            dsh: false,
            env: Vec::new(),
            timing: Timing::default(),
        })
    }

    /// Starts reading the process and handing its events over.
    pub fn open_with(o: Opts) -> (Conn, Events) {
        let inner = Arc::new(Inner {
            name: o.name,
            proc: o.proc,
            gate: o.gate,
            live_mode: o.live_mode,
            ephemeral: o.ephemeral,
            catalog: Mutex::new(None),
            on_update: Mutex::new(None),
            orig_gate: o.orig_gate,
            work_dir: o.work_dir,
            start_mode: o.start_mode,
            fixed_mode: o.fixed_mode,
            native: o.native,
            waking: AtomicBool::new(false),
            dsh: o.dsh,
            env: o.env,
            interrupted: AtomicBool::new(false),
            stop_mu: tokio::sync::Mutex::new(()),
            compact: Mutex::new(dsh::Compact { since: unix_nanos() / 1_000_000, ..Default::default() }),
            bg: Mutex::new(background::Bg::default()),
            bg_running: AtomicBool::new(false),
            timing: o.timing,
            session_id: Mutex::new(String::new()),
            images: AtomicBool::new(false),
            audio: AtomicBool::new(false),
            closes: AtomicBool::new(false),
            replaying: AtomicBool::new(false),
            auto_allow: Mutex::new(String::new()),
            prompting: AtomicBool::new(false),
            woke: AtomicI64::new(0),
            cfg: Mutex::new(None),
            set_mu: tokio::sync::Mutex::new(()),
            q: Mutex::new(Queue::default()),
            qwake: Notify::new(),
            closing: DoneSignal::new(),
            st: Mutex::new(State::default()),
        });
        let (tx, rx) = event_channel();
        tokio::spawn(forward(inner.clone(), tx));
        let (ltx, mut lrx) = mpsc::unbounded_channel::<Vec<u8>>();
        let proc = inner.proc.clone();
        tokio::spawn(async move {
            let _ = proc
                .lines(|b| {
                    let _ = ltx.send(b.to_vec());
                })
                .await;
        });
        let handler = inner.clone();
        tokio::spawn(async move {
            while let Some(line) = lrx.recv().await {
                handler.handle_line(&line).await;
            }
            lock(&handler.st).perms.clear();
            // Nothing follows its background tasks now: said before events
            // close (the reader keeps reading them).
            handler.end_background();
            handler.end_queue();
        });
        (Conn(inner), rx)
    }

    pub fn proc(&self) -> &Proc {
        &self.0.proc
    }

    /// `call`: a request and its result.
    pub async fn call(&self, method: &str, params: Value) -> RpcResult {
        self.0.call(method, params).await
    }

    /// Has f see each session's answer and configuration update.
    pub fn set_catalog(&self, f: Catalog) {
        *lock(&self.0.catalog) = Some(f);
    }

    /// Has f see every session/update as it comes.
    pub fn set_on_update(&self, f: impl Fn(&[u8]) + Send + Sync + 'static) {
        *lock(&self.0.on_update) = Some(Box::new(f));
    }

    /// The session's id, for what follows it.
    pub fn set_session_id(&self, id: &str) {
        *lock(&self.0.session_id) = id.to_string();
    }

    /// A turn is under way (its drafts are drafts).
    pub fn set_prompting(&self, on: bool) {
        self.0.prompting.store(on, Ordering::SeqCst);
    }
}

/// What sees a session's offered models: its data, and whether it is a
/// new session's.
pub(crate) type Catalog = Arc<dyn Fn(&[u8], bool) + Send + Sync>;

/// What sees each session/update as it is read (`onUpdate`).
type OnUpdate = Box<dyn Fn(&[u8]) + Send + Sync>;

/// The methods whose answer says the session's configuration (its
/// catalog's), else "".
fn catalog_method(method: &str) -> &'static str {
    ["session/new", "session/fork", "session/load", "session/resume", "session/set_config_option"]
        .into_iter()
        .find(|m| *m == method)
        .unwrap_or("")
}

/// `forward`: hands the queued events to the reader of events in order,
/// also once the process ended, and closes events once the reading ended
/// and all were handed over. After Close an event that does not fit is
/// dropped: nobody reads them.
async fn forward(inner: Arc<Inner>, tx: EventSender) {
    let closing = inner.closing.done();
    loop {
        let q = {
            let mut g = lock(&inner.q);
            let q = std::mem::take(&mut g.events);
            if q.is_empty() && g.ended {
                g.closed = true;
                return; // tx dropped: events closed
            }
            q
        };
        let empty = q.is_empty();
        for e in q {
            match tx.try_send(e) {
                Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
                Err(mpsc::error::TrySendError::Full(e)) => {
                    tokio::select! {
                        biased;
                        _ = tx.send(e) => {}
                        _ = closing.clone().wait() => {}
                    }
                }
            }
        }
        if empty {
            inner.qwake.notified().await;
        }
    }
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default, deserialize_with = "super::nul")]
    method: String,
    #[serde(default)]
    params: Option<Box<RawValue>>,
    #[serde(default)]
    result: Option<Box<RawValue>>,
    #[serde(default)]
    error: Option<ErrorWire>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ErrorWire {
    #[serde(deserialize_with = "super::nul")]
    code: i64,
    #[serde(deserialize_with = "super::nul")]
    message: String,
    data: Option<Value>,
}

fn raw(r: &Option<Box<RawValue>>) -> &[u8] {
    r.as_ref().map(|r| r.get().as_bytes()).unwrap_or_default()
}

/// Removes a call's pending entry when the call is given up.
struct PendingGuard<'a> {
    inner: &'a Inner,
    id: i64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        lock(&self.inner.st).pending.remove(&self.id);
    }
}

fn unix_nanos() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

impl Inner {
    fn session_id(&self) -> String {
        lock(&self.session_id).clone()
    }

    /// `emit`: queues e for forward.
    fn emit(&self, e: Event) {
        let mut g = lock(&self.q);
        if g.closed {
            return;
        }
        g.events.push(e);
        drop(g);
        self.qwake.notify_one();
    }

    /// `endQueue`: the reading ended: forward closes events once it handed
    /// over what is queued.
    fn end_queue(&self) {
        lock(&self.q).ended = true;
        self.qwake.notify_one();
    }

    async fn write(&self, v: &Value) -> Result<(), Error> {
        self.proc.write_line(v.to_string().as_bytes()).await
    }

    /// `requestID`: sends a request; its response goes to done.
    async fn request(&self, method: &str, params: Value, done: Pending) -> Result<i64, Error> {
        let id = {
            let mut st = lock(&self.st);
            st.next_id += 1;
            let id = st.next_id;
            st.pending.insert(id, done);
            id
        };
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(e) = self.write(&msg).await {
            lock(&self.st).pending.remove(&id);
            return Err(e);
        }
        Ok(id)
    }

    async fn call(&self, method: &str, params: Value) -> RpcResult {
        let (tx, rx) = oneshot::channel();
        let id = self.request(method, params, Pending::Call(tx, catalog_method(method))).await?;
        let _guard = PendingGuard { inner: self, id };
        let exited = || {
            let why = self.proc.err().map_or_else(|| "<nil>".to_string(), |e| e.to_string());
            CallError::Other(Error::new(format!("exited: {why}")))
        };
        tokio::select! {
            r = rx => r.unwrap_or_else(|_| Err(exited())),
            _ = self.proc.done().wait() => Err(exited()),
        }
    }

    async fn handle_line(self: &Arc<Self>, line: &[u8]) {
        let Ok(m) = serde_json::from_slice::<Message>(line) else { return };
        match (&m.id, m.method.as_str()) {
            (Some(id), "") => {
                let id = id.as_i64().unwrap_or(0);
                let done = lock(&self.st).pending.remove(&id);
                let r = match &m.error {
                    Some(e) => {
                        Err(CallError::Rpc(RpcError { code: e.code, message: e.message.clone(), data: e.data.clone() }))
                    }
                    None => Ok(raw(&m.result).to_vec()),
                };
                match done {
                    Some(Pending::Call(tx, method)) => {
                        // Observed on the reader, before the next
                        // notification: the caller must not overwrite a
                        // newer config_option_update.
                        if let (Ok(res), false) = (&r, method.is_empty()) {
                            let f = lock(&self.catalog).clone();
                            if let Some(f) = f {
                                f(res, method == "session/new");
                            }
                        }
                        let _ = tx.send(r);
                    }
                    Some(Pending::Prompt) => self.turn_done(r),
                    None => {}
                }
            }
            (Some(id), method) => self.handle_request(id.clone(), method, raw(&m.params)).await,
            (None, "session/update") => {
                if let Some(f) = lock(&self.on_update).as_ref() {
                    f(raw(&m.params));
                }
                if !self.replaying.load(Ordering::SeqCst) {
                    self.handle_update(raw(&m.params)).await;
                }
            }
            (None, "_aide/turn") if self.native => self.host_turn(raw(&m.params)),
            _ => {}
        }
    }

    async fn handle_request(self: &Arc<Self>, id: Value, method: &str, params: &[u8]) {
        match method {
            "session/request_permission" => self.permission(id, params).await,
            "elicitation/create" | "session/create_elicitation" => {
                if let Err(e) = self.elicit(&id, params) {
                    let _ = self
                        .write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": format!("Aide: {e}")}}))
                        .await;
                }
            }
            _ => {
                // fs/*, terminal/* (not advertised) and vendor extensions.
                let _ = self
                    .write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not supported by Aide: {method}")}}))
                    .await;
            }
        }
    }

    fn mark_first_output(&self) {
        if !self.prompting.load(Ordering::SeqCst) {
            return;
        }
        let mut st = lock(&self.st);
        if st.first_output_at.is_none() {
            st.first_output_at = Some(Instant::now());
        }
    }

    async fn handle_update(self: &Arc<Self>, params: &[u8]) {
        #[derive(Deserialize)]
        struct P {
            #[serde(default)]
            update: Option<Box<RawValue>>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct Head {
            #[serde(deserialize_with = "super::nul")]
            session_update: String,
            content: Option<Box<RawValue>>,
            #[serde(deserialize_with = "super::nul")]
            size: u64,
            #[serde(deserialize_with = "super::nul")]
            used: u64,
        }
        let Ok(p) = serde_json::from_slice::<P>(params) else { return };
        let Some(u) = p.update else { return };
        let Ok(head) = serde_json::from_str::<Head>(u.get()) else { return };
        if !self.prompting.load(Ordering::SeqCst) {
            self.woke.store(unix_nanos(), Ordering::SeqCst);
        }
        match head.session_update.as_str() {
            "usage_update" => {
                // The window the agent's model really has, which no catalog
                // may know (工单 #287): kept for the turn's usage.
                if head.size > 0 {
                    lock(&self.st).ctx_window = head.size;
                }
                if self.dsh {
                    self.dsh_used(head.used);
                }
            }
            "agent_thought_chunk" => self.mark_first_output(),
            "agent_message_chunk" => {
                self.mark_first_output();
                #[derive(Deserialize)]
                struct Block {
                    #[serde(default, deserialize_with = "super::nul")]
                    r#type: String,
                    #[serde(default, deserialize_with = "super::nul")]
                    text: String,
                }
                let Some(c) = head.content.and_then(|c| serde_json::from_str::<Option<Block>>(c.get()).ok().flatten())
                else {
                    return;
                };
                if c.r#type != "text" {
                    return;
                }
                let prompting = self.prompting.load(Ordering::SeqCst);
                let draft = {
                    let mut st = lock(&self.st);
                    st.msg.push_str(&c.text);
                    if !prompting {
                        // Shown once it pauses.
                        if let Some(w) = st.wake.take() {
                            w.abort();
                        }
                        let s = self.clone();
                        let quiet = self.timing.wake_quiet;
                        st.wake = Some(tokio::spawn(async move {
                            tokio::time::sleep(quiet).await;
                            s.flush();
                        }));
                    }
                    if prompting && maybe_banner(&st.msg) {
                        // A failure banner, maybe: not shown yet.
                        st.held = true;
                        String::new()
                    } else if st.held {
                        // It was not: what was held goes out with this.
                        st.held = false;
                        st.msg.clone()
                    } else {
                        c.text
                    }
                };
                if !draft.is_empty() {
                    self.emit(Event { kind: EventKind::AgentDraft, text: draft, ..Default::default() });
                }
            }
            "tool_call" | "tool_call_update" => {
                self.mark_first_output();
                let Ok(wire) = serde_json::from_str::<ToolCallWire>(u.get()) else { return };
                let u = wire.into_call();
                self.flush();
                let tc = self.merge(&u);
                // Decided once the call has its input, or at the latest when
                // it runs.
                let done = u.status == "completed" || u.status == "failed";
                let ran = u.status == "in_progress" || u.status == "completed";
                if self.is_auto_allow_workspace_write() {
                    // Scoped auto-allow waits for session/request_permission
                    // before deciding a pending call; an unasked one is
                    // decided once it starts or ends.
                    if u.status == "in_progress" || done {
                        let d = match self.get_decision(&tc) {
                            Some(d) => d,
                            None => self.decide_unasked_auto_allow(&tc).await,
                        };
                        if !d.allow && ran {
                            self.unasked_denied(&tc, &d).await;
                        }
                    }
                } else if has_input(&tc.raw_input) || !tc.locations.is_empty() || u.status == "in_progress" || done {
                    let d = self.decide(&tc).await;
                    if !d.allow && ran {
                        self.unasked_denied(&tc, &d).await;
                    }
                }
                if done {
                    self.result(&u);
                }
                if u.status == "completed" {
                    self.stopped(&tc);
                }
            }
            "config_option_update" => {
                let f = lock(&self.catalog).clone();
                if let Some(f) = f {
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct U {
                        #[serde(default)]
                        config_options: Option<Box<RawValue>>,
                    }
                    let opts = serde_json::from_str::<U>(u.get()).ok().and_then(|x| x.config_options);
                    let null = RawValue::from_string("null".into()).expect("null");
                    f(&super::models::params_for_options(opts.as_deref().unwrap_or(&null)), false);
                }
            }
            _ => {}
        }
    }

    /// `merge`: folds an update into what is known of its tool call.
    fn merge(&self, u: &ToolCall) -> ToolCall {
        let mut st = lock(&self.st);
        if u.tool_call_id.is_empty() {
            st.turn_calls += 1;
            if !u.title.is_empty() {
                st.turn_tool = u.title.clone();
            }
            return u.clone();
        }
        let st = &mut *st;
        let tc = match st.known.get_mut(&u.tool_call_id) {
            Some(tc) => tc,
            None => {
                st.turn_calls += 1;
                st.known
                    .entry(u.tool_call_id.clone())
                    .or_insert_with(|| ToolCall { tool_call_id: u.tool_call_id.clone(), ..Default::default() })
            }
        };
        if !u.name.is_empty() {
            tc.name = u.name.clone();
        }
        if !u.title.is_empty() {
            tc.title = u.title.clone();
            st.turn_tool = u.title.clone();
        }
        if !u.kind.is_empty() {
            tc.kind = u.kind.clone();
        }
        if !u.status.is_empty() {
            tc.status = u.status.clone();
        }
        if !u.locations.is_empty() {
            tc.locations = u.locations.clone();
        }
        if has_input(&u.raw_input) {
            tc.raw_input = u.raw_input.clone();
        }
        if !u.content.is_empty() {
            tc.content = u.content.clone();
        }
        tc.clone()
    }

    fn get_decision(&self, tc: &ToolCall) -> Option<Decision> {
        if tc.tool_call_id.is_empty() {
            return None;
        }
        let sig = decision_sig(tc);
        let st = lock(&self.st);
        let d = st.calls.get(&tc.tool_call_id)?;
        (st.call_sigs.get(&tc.tool_call_id) == Some(&sig)).then(|| d.clone())
    }

    /// `recordDecision`: keeps the decision of a call (one kept for the
    /// same fingerprint stands) and reports the call.
    fn record_decision(&self, tc: &ToolCall, a: &ToolAction, d: Decision) -> Decision {
        if !a.call_id.is_empty() {
            let sig = decision_sig(tc);
            let mut st = lock(&self.st);
            if let Some(prev) = st.calls.get(&a.call_id)
                && st.call_sigs.get(&a.call_id) == Some(&sig)
            {
                return prev.clone();
            }
            st.calls.insert(a.call_id.clone(), d.clone());
            st.call_sigs.insert(a.call_id.clone(), sig);
        }
        self.emit(Event {
            kind: EventKind::ToolCall,
            call_id: a.call_id.clone(),
            tool_kind: a.kind,
            tool_name: a.name.clone(),
            summary: a.summary.clone(),
            decision: Some(d.clone()),
            ..Default::default()
        });
        d
    }

    /// `decide`: the gate decides once per call (again when its action's
    /// fingerprint changes), and the call is reported.
    async fn decide(&self, tc: &ToolCall) -> Decision {
        if let Some(d) = self.get_decision(tc) {
            return d;
        }
        let a = classify(tc);
        let d = match &self.gate {
            Some(g) => g.decide(a.clone()).await,
            None => Decision::allow(),
        };
        self.record_decision(tc, &a, d)
    }

    async fn decide_unasked_auto_allow(&self, tc: &ToolCall) -> Decision {
        let act = classify(tc);
        if let Some(g) = &self.orig_gate {
            let gd = g.decide(act.clone()).await;
            if !gd.allow {
                return self.record_decision(tc, &act, gd);
            }
        }
        let destructive = is_destructive(&act, &tc.kind, &self.work_dir);
        let (cat, read_only_safe, key) = classify_auto_allow(&act, &tc.kind, &self.work_dir);
        if read_only_safe {
            return self.record_decision(tc, &act, Decision { allow: true, reason: format!("auto-allow:{cat}") });
        }
        if !destructive && !key.is_empty() && self.is_session_allowed(&key) {
            return self.record_decision(tc, &act, Decision { allow: true, reason: format!("session-allow:{key}") });
        }
        self.record_decision(tc, &act, Decision::deny("auto-allow: unasked non-whitelisted tool call denied"))
    }

    /// `unaskedDenied`: a call the gate denied that the agent reports
    /// running: unless it asked permission (and ignored the refusal), the
    /// denial could not stop it. Said so, rather than leave the call shown
    /// as blocked, and the turn is cancelled so it goes no further.
    async fn unasked_denied(&self, tc: &ToolCall, d: &Decision) {
        let asked = {
            let mut st = lock(&self.st);
            if !st.overran.insert(tc.tool_call_id.clone()) {
                return;
            }
            st.asked.contains(&tc.tool_call_id)
        };
        let what = super::first_non_empty(&[&tc.title, &tc.kind, &tc.tool_call_id]);
        let text = if asked {
            format!(
                "Aide denied {} ({}), but the agent ran it anyway; Aide cancelled the turn",
                go_quote(what),
                d.reason
            )
        } else {
            format!(
                "Aide denied {} ({}), but the agent ran it without asking permission, so the denial could not stop it; Aide cancelled the turn",
                go_quote(what),
                d.reason
            )
        };
        self.emit(Event {
            kind: EventKind::Error,
            text: text.clone(),
            failure: Some(Failure::new(FailureKind::FAILURE_KIND_UNKNOWN, text)),
            ..Default::default()
        });
        let _ = self.interrupt().await;
    }

    /// `result`: reports a call's result once.
    fn result(self: &Arc<Self>, tc: &ToolCall) {
        if !lock(&self.st).finished.insert(tc.tool_call_id.clone()) {
            return;
        }
        let mut out = String::new();
        for c in &tc.content {
            if c.r#type == "content" && c.block_type == "text" {
                out.push_str(&c.text);
            } else if c.r#type == "diff" {
                out.push_str(&format!("edited {}\n", c.path));
            }
        }
        if out.is_empty() && !tc.raw_output.is_empty() && tc.raw_output != b"null" {
            out = raw_text(&tc.raw_output);
        }
        if tc.status == "completed" && self.launched(&tc.tool_call_id, &out) {
            return;
        }
        if out.is_empty() {
            out = tc.status.clone();
        }
        let (summary, truncated) = keep_output(&out);
        self.emit(Event {
            kind: EventKind::ToolResult,
            call_id: tc.tool_call_id.clone(),
            summary,
            is_error: tc.status == "failed",
            truncated,
            ..Default::default()
        });
    }

    async fn reply_permission(&self, id: &Value, options: &[PermOption], allow: bool) -> Result<bool, Error> {
        // Never allow_always/reject_always: the agent would remember the
        // choice beyond this session.
        let want = if allow { "allow_once" } else { "reject_once" };
        if let Some(o) = options.iter().find(|o| o.kind == want) {
            let reply = json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "selected", "optionId": o.option_id}}});
            return self.write(&reply).await.map(|_| true);
        }
        let reply = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": format!("Aide: no {want} option offered")}});
        self.write(&reply).await.map(|_| false)
    }

    /// `permission`: session/request_permission.
    async fn permission(&self, id: Value, params: &[u8]) {
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct P {
            tool_call: Option<ToolCallWire>,
            #[serde(deserialize_with = "super::nul")]
            options: Vec<PermOption>,
        }
        let p = serde_json::from_slice::<P>(params).unwrap_or_default();
        let u = p.tool_call.map(ToolCallWire::into_call).unwrap_or_default();
        if !u.tool_call_id.is_empty() {
            lock(&self.st).asked.insert(u.tool_call_id.clone());
        }
        let tc = self.merge(&u);
        if !self.is_auto_allow_workspace_write() {
            let d = self.decide(&tc).await;
            let _ = self.reply_permission(&id, &p.options, d.allow).await;
            return;
        }
        if let Some(d) = self.get_decision(&tc) {
            let _ = self.reply_permission(&id, &p.options, d.allow).await;
            return;
        }
        let act = classify(&tc);
        if let Some(g) = &self.orig_gate {
            let gd = g.decide(act.clone()).await;
            if !gd.allow {
                self.record_decision(&tc, &act, gd);
                let _ = self.reply_permission(&id, &p.options, false).await;
                return;
            }
        }
        let destructive = is_destructive(&act, &tc.kind, &self.work_dir);
        let (cat, read_only_safe, session_key) = classify_auto_allow(&act, &tc.kind, &self.work_dir);
        let allowed = if read_only_safe {
            Some(format!("auto-allow:{cat}"))
        } else if !destructive && !session_key.is_empty() && self.is_session_allowed(&session_key) {
            Some(format!("session-allow:{session_key}"))
        } else {
            None
        };
        if let Some(reason) = allowed {
            let d = if has_perm_option(&p.options, true) {
                Decision { allow: true, reason }
            } else {
                Decision::deny("no allow_once option offered")
            };
            self.record_decision(&tc, &act, d);
            let _ = self.reply_permission(&id, &p.options, true).await;
            return;
        }
        // Another call in workspace-write mode: the owner is asked, without
        // holding up the reading of the agent.
        let mut opts =
            vec![QuestionOption { label: PERM_ALLOW_ONCE.into(), description: "Allow this tool call once".into() }];
        if self.auto_allow_scope() == "session" && !destructive && !session_key.is_empty() {
            opts.push(QuestionOption {
                label: PERM_ALLOW_SESSION.into(),
                description: "Allow similar calls in this session".into(),
            });
        }
        opts.push(QuestionOption { label: PERM_DENY.into(), description: "Deny this tool call".into() });
        let what = super::first_non_empty(&[&act.summary, &tc.title, act.kind.as_str()]);
        let mut text = format!("Allow {what}?");
        if !act.command.is_empty() && !text.contains(&act.command) {
            text += &format!("\n{}", act.command);
        }
        for pth in action_paths(&act) {
            if !text.contains(&pth) {
                text += &format!("\n{pth}");
            }
        }
        let q_id = {
            let mut st = lock(&self.st);
            st.perm_seq += 1;
            let q_id = format!("perm:{}", st.perm_seq);
            st.perms.insert(
                q_id.clone(),
                PendingPerm {
                    req_id: id,
                    options: p.options,
                    tc: tc.clone(),
                    act: act.clone(),
                    session_key,
                    destructive,
                },
            );
            q_id
        };
        let q = Question {
            id: q_id,
            items: vec![QuestionItem {
                id: "1".into(),
                header: "Permission".into(),
                text,
                options: opts,
                ..Default::default()
            }],
        };
        self.emit(Event {
            kind: EventKind::Question,
            call_id: act.call_id.clone(),
            question: Some(q),
            ..Default::default()
        });
    }

    fn auto_allow_scope(&self) -> String {
        lock(&self.auto_allow).clone()
    }

    /// `SetAutoAllow` (工单 #210).
    fn set_auto_allow(&self, scope: &str) {
        let mut norm = scope.trim().to_lowercase();
        if norm == "off" {
            norm.clear();
        }
        let session = norm == "session";
        *lock(&self.auto_allow) = norm;
        if !session {
            lock(&self.st).session_allowed.clear();
        }
    }

    /// `currentMode`: the mode Aide's own gate enforces (Antigravity's),
    /// else the one the session says it runs in, else the one it started
    /// with.
    fn current_mode(&self) -> String {
        if let Some(l) = &self.live_mode {
            return lock(l).clone();
        }
        let m = lock(&self.cfg).as_ref().map(SessionConfig::mode).unwrap_or_default();
        if m.is_empty() { self.start_mode.clone() } else { m }
    }

    fn is_auto_allow_workspace_write(&self) -> bool {
        let scope = self.auto_allow_scope();
        if scope != "once" && scope != "session" {
            return false;
        }
        let mode = self.current_mode();
        if mode == PRESET_READ_ONLY || mode == PRESET_FULL_ACCESS {
            return false;
        }
        mode == PRESET_WORKSPACE_WRITE || (mode.is_empty() && self.live_mode.is_none())
    }

    fn is_session_allowed(&self, key: &str) -> bool {
        !key.is_empty() && self.auto_allow_scope() == "session" && lock(&self.st).session_allowed.contains(key)
    }

    /// `elicit`: a form elicitation as a question (URL mode is not offered,
    /// so not taken).
    fn elicit(&self, id: &Value, params: &[u8]) -> Result<(), String> {
        let p: Map<String, Value> = match serde_json::from_slice::<Value>(params) {
            Ok(Value::Object(m)) => m,
            Ok(Value::Null) => Map::new(),
            Ok(_) => return Err("json: cannot unmarshal the elicitation's parameters".into()),
            Err(e) => return Err(e.to_string()),
        };
        let mode = p.get("mode").and_then(Value::as_str).unwrap_or("");
        if !mode.is_empty() && mode != "form" {
            return Err(format!("elicitation mode {} is not supported", go_quote(mode)));
        }
        let message = p.get("message").and_then(Value::as_str).unwrap_or("");
        let schema = p.get("requestedSchema");
        let required: Vec<&str> = schema
            .and_then(|s| s.get("required"))
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let props = match ordered_object(params) {
            Some(fields) if !fields.is_empty() => fields,
            _ => return Err("the form has no fields".into()),
        };
        let mut q = Question { id: format!("form:{id}"), items: Vec::new() };
        let mut f = Form { req_id: id.clone(), fields: Vec::new() };
        let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        for (i, (name, sc)) in props.iter().enumerate() {
            let (typ, title, description) = (str_of(sc, "type"), str_of(sc, "title"), str_of(sc, "description"));
            let mut it = QuestionItem {
                id: name.clone(),
                header: super::first_non_empty(&[&title, name]).to_string(),
                text: super::first_non_empty(&[&description, &title, name]).to_string(),
                ..Default::default()
            };
            if i == 0 && !message.is_empty() {
                it.text = format!("{message}\n{description}").trim().to_string();
            }
            let mut ff = FormField { name: name.clone(), typ: typ.clone(), multi: false, values: HashMap::new() };
            let mut add = |label: String, v: Value| {
                let label = if label.is_empty() { go_sprint(&v) } else { label };
                it.options.push(QuestionOption { label: label.clone(), ..Default::default() });
                ff.values.insert(label, v);
            };
            let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
            let consts = |v: Option<&Value>| {
                list(v)
                    .into_iter()
                    .map(|o| (str_of(&o, "title"), o.get("const").cloned().unwrap_or(Value::Null)))
                    .collect::<Vec<_>>()
            };
            match typ.as_str() {
                "array" => {
                    ff.multi = true;
                    let items = sc.get("items");
                    for e in list(items.and_then(|x| x.get("enum"))) {
                        add(String::new(), e);
                    }
                    for (t, c) in consts(items.and_then(|x| x.get("anyOf"))) {
                        add(t, c);
                    }
                }
                "boolean" => {
                    add("Yes".into(), Value::Bool(true));
                    add("No".into(), Value::Bool(false));
                }
                _ => {
                    for e in list(sc.get("enum")) {
                        add(String::new(), e);
                    }
                    for (t, c) in consts(sc.get("oneOf")) {
                        add(t, c);
                    }
                }
            }
            it.multi_select = ff.multi;
            it.allow_other = it.options.is_empty();
            it.optional = !required.contains(&name.as_str());
            q.items.push(it);
            f.fields.push(ff);
        }
        lock(&self.st).forms.insert(q.id.clone(), f);
        self.emit(Event { kind: EventKind::Question, question: Some(q), ..Default::default() });
        Ok(())
    }

    /// `Answer`: resolves a permission question, or fills in an elicitation
    /// form (accept or decline).
    async fn answer(&self, id: &str, r: Reply) -> Result<(), Error> {
        let (perm, form) = {
            let mut st = lock(&self.st);
            match st.perms.remove(id) {
                Some(p) => (Some(p), None),
                None => (None, st.forms.remove(id)),
            }
        };
        if let Some(perm) = perm {
            return self.answer_permission(perm, r).await;
        }
        let Some(f) = form else { return Err(Error::new("no such question")) };
        let mut result = json!({"action": "decline"});
        if !r.declined {
            let mut content = Map::new();
            for a in &r.answers {
                for ff in &f.fields {
                    if ff.name == a.item_id {
                        content.insert(ff.name.clone(), ff.value(a));
                    }
                }
            }
            result = json!({"action": "accept", "content": content});
        }
        self.write(&json!({"jsonrpc": "2.0", "id": f.req_id, "result": result})).await
    }

    async fn answer_permission(&self, perm: PendingPerm, r: Reply) -> Result<(), Error> {
        let (mut allow, mut remember, mut reason) = (false, false, "denied by owner".to_string());
        let allow_session = self.auto_allow_scope() == "session";
        if !r.declined {
            for a in &r.answers {
                let txt = a.text.trim();
                let said = |label: &str| a.selected.iter().any(|s| s == label) || txt == label;
                if said(PERM_ALLOW_SESSION) && allow_session && !perm.destructive && !perm.session_key.is_empty() {
                    allow = true;
                    remember = true;
                    reason = format!("owner-allow-session:{}", perm.session_key);
                } else if said(PERM_ALLOW_ONCE) {
                    allow = true;
                    reason = "owner-allow".into();
                } else if said(PERM_DENY) {
                    allow = false;
                    remember = false;
                    reason = "denied by owner".into();
                }
            }
        }
        if allow && !has_perm_option(&perm.options, true) {
            self.record_decision(&perm.tc, &perm.act, Decision::deny("no allow_once option offered"));
            return self.reply_permission(&perm.req_id, &perm.options, true).await.map(|_| ());
        }
        if allow && remember {
            lock(&self.st).session_allowed.insert(perm.session_key.clone());
        }
        self.record_decision(&perm.tc, &perm.act, Decision { allow, reason });
        self.reply_permission(&perm.req_id, &perm.options, allow).await.map(|_| ())
    }

    /// `cancelPendingPerms`: the questions asked of the owner are refused
    /// (and the agent told, with send_wire).
    async fn cancel_pending_perms(&self, reason: &str, send_wire: bool) {
        let pending: Vec<PendingPerm> = lock(&self.st).perms.drain().map(|(_, v)| v).collect();
        for perm in pending {
            self.record_decision(&perm.tc, &perm.act, Decision::deny(reason));
            if send_wire {
                if has_perm_option(&perm.options, false) {
                    let _ = self.reply_permission(&perm.req_id, &perm.options, false).await;
                } else {
                    let _ = self
                        .write(&json!({"jsonrpc": "2.0", "id": perm.req_id, "result": {"outcome": {"outcome": "cancelled"}}}))
                        .await;
                }
            }
        }
    }

    /// `flush`: the streamed message text as one agent message.
    fn flush(&self) {
        let text = {
            let mut st = lock(&self.st);
            let text = std::mem::take(&mut st.msg);
            st.held = false;
            if !text.trim().is_empty() {
                st.last = text.clone();
            }
            text
        };
        if !text.trim().is_empty() {
            self.emit(Event { kind: EventKind::AgentMessage, text, ..Default::default() });
        }
    }

    /// `beginTurnLocked`: forgets what the last turn left.
    fn begin_turn(st: &mut State) {
        if let Some(w) = st.wake.take() {
            w.abort();
        }
        st.msg.clear();
        st.last.clear();
        st.turn_calls = 0;
        st.turn_tool.clear();
        // Calls that finished in earlier turns take no more updates: forgot,
        // or a long session keeps every input and output (工单 #239 P-05).
        let ended: Vec<String> = st
            .known
            .iter()
            .filter(|(_, tc)| tc.status == "completed" || tc.status == "failed")
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            st.known.remove(&id);
            st.calls.remove(&id);
            st.call_sigs.remove(&id);
            st.finished.remove(&id);
            st.asked.remove(&id);
            st.overran.remove(&id);
        }
        st.held = false;
        st.prompt_sent_at = Some(Instant::now());
        st.first_output_at = None;
    }

    /// `prompt`: a message as ACP content blocks: its text, then each
    /// attached file. Images go as image blocks and audio as audio blocks
    /// to an agent that takes them; any other file goes as a resource_link
    /// to the saved file (every ACP agent takes those), which the text
    /// lists by path too.
    fn prompt(&self, input: &Input) -> Value {
        let images = self.images.load(Ordering::SeqCst);
        let audio = self.audio.load(Ordering::SeqCst);
        let mut text = input.text.clone();
        if !images && !input.images.is_empty() {
            text = text.replace(SHOWN_AS_IMAGE, ""); // it is not shown them
        }
        let mut prompt = vec![json!({"type": "text", "text": text})];
        let mut files = input.files.clone();
        for img in &input.images {
            if !images {
                files.push(File {
                    path: img.path.clone(),
                    name: super::base_name(&img.path),
                    media_type: img.media_type.clone(),
                    ..Default::default()
                });
                continue;
            }
            if let Ok(b) = std::fs::read(&img.path) {
                prompt.push(json!({"type": "image", "mimeType": img.media_type, "data": base64(&b)}));
            }
        }
        for f in &files {
            if audio
                && f.media_type.starts_with("audio/")
                && f.size <= MAX_INLINE_AUDIO
                && let Ok(b) = std::fs::read(&f.path)
            {
                prompt.push(json!({"type": "audio", "mimeType": f.media_type, "data": base64(&b)}));
                continue;
            }
            let mut link = json!({"type": "resource_link", "uri": file_uri(&f.path), "name": f.name});
            if !f.media_type.is_empty() {
                link["mimeType"] = json!(f.media_type);
            }
            if f.size > 0 {
                link["size"] = json!(f.size);
            }
            prompt.push(link);
        }
        Value::Array(prompt)
    }

    async fn send(&self, input: Input) -> Result<(), Error> {
        self.flush(); // what the agent said by itself since its last turn
        self.interrupted.store(false, Ordering::SeqCst);
        let params = {
            let mut st = lock(&self.st);
            self.waking.store(false, Ordering::SeqCst);
            Inner::begin_turn(&mut st);
            self.prompting.store(true, Ordering::SeqCst);
            let params = json!({"sessionId": self.session_id(), "prompt": self.prompt(&input)});
            st.sent += 1;
            if st.sent == 1 {
                st.first_prompt = Some(params.clone());
            }
            params
        };
        let r = self.request("session/prompt", params, Pending::Prompt).await;
        if r.is_err() {
            self.prompting.store(false, Ordering::SeqCst);
        }
        r.map(|_| ())
    }

    async fn interrupt(&self) -> Result<(), Error> {
        {
            let _stop = self.stop_mu.lock().await;
            self.interrupted.store(true, Ordering::SeqCst);
        }
        self.cancel_pending_perms("interrupted", true).await;
        self.write(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": self.session_id()}}))
            .await
    }

    async fn close(&self) -> Result<(), Error> {
        self.closing.close();
        self.cancel_pending_perms("session closed", true).await;
        let id = self.session_id();
        if self.closes.load(Ordering::SeqCst) && !id.is_empty() {
            // session/close cancels the turn in progress and has the agent
            // keep what it keeps of the session before its process goes; an
            // agent that does not answer in time is stopped.
            let _ = tokio::time::timeout(CLOSE_WAIT, self.call("session/close", json!({"sessionId": id}))).await;
        }
        self.proc.stop(Duration::from_secs(3)).await;
        if self.ephemeral && self.name == "antigravity" && !id.is_empty() {
            super::agyusage::forget_acp_session(&self.env, &id);
        }
        Ok(())
    }

    /// `turnDone`: session/prompt's response, which ends the turn.
    fn turn_done(self: &Arc<Self>, r: RpcResult) {
        let end_at = Instant::now();
        self.prompting.store(false, Ordering::SeqCst);
        if self.dsh {
            self.dsh_turn_ended();
        }
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct UsageWire {
            #[serde(deserialize_with = "super::nul")]
            input_tokens: u64,
            #[serde(deserialize_with = "super::nul")]
            output_tokens: u64,
            #[serde(deserialize_with = "super::nul")]
            cached_read_tokens: u64,
            #[serde(deserialize_with = "super::nul")]
            cached_write_tokens: u64,
            #[serde(deserialize_with = "super::nul")]
            thinking_tokens: u64,
            #[serde(deserialize_with = "super::nul")]
            thought_tokens: u64,
        }
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct PromptResult {
            #[serde(deserialize_with = "super::nul")]
            stop_reason: String,
            usage: UsageWire,
        }
        let p = match &r {
            Ok(res) => serde_json::from_slice::<Option<PromptResult>>(res).ok().flatten().unwrap_or_default(),
            Err(_) => PromptResult::default(),
        };
        // A turn that ends on a failure banner fails with it (工单 #182):
        // the banner is not the agent's reply.
        let mut banner = None;
        if r.is_ok() && (p.stop_reason == "end_turn" || p.stop_reason.is_empty()) {
            let mut st = lock(&self.st);
            banner = streamed_failure(&st.msg);
            if banner.is_none() && self.name == "antigravity" {
                banner = backend_failure(&st.msg, &st.last, st.turn_calls, &st.turn_tool);
            }
            if banner.is_some() {
                st.msg.clear();
            }
            st.held = false;
        }
        self.flush();
        if let Some(b) = banner {
            self.emit(Event {
                kind: EventKind::TurnCompleted,
                is_error: true,
                text: b.message.clone(),
                failure: Some(b),
                ..Default::default()
            });
            return;
        }
        let (last, sent_at, first_at, ctx_window) = {
            let st = lock(&self.st);
            (st.last.clone(), st.prompt_sent_at, st.first_output_at, st.ctx_window)
        };
        let mut e = Event { kind: EventKind::TurnCompleted, text: last.clone(), ..Default::default() };
        if let Err(err) = r {
            e.is_error = true;
            e.text = err.to_string();
            let c = classified(&err, FailureKind::FAILURE_KIND_UNKNOWN);
            e.failure = Some(failure_of(&c, FailureKind::FAILURE_KIND_UNKNOWN));
            if let Some(again) = self.key_not_loaded(e.failure.as_ref()) {
                self.prompting.store(true, Ordering::SeqCst);
                tokio::spawn(self.clone().retry_for_key(again, e)); // asks DSH: not on the reader
                return;
            }
            self.emit(e);
            return;
        }
        let u = &p.usage;
        let total_input = u.input_tokens + u.cached_read_tokens + u.cached_write_tokens;
        let (mut ttft_ms, mut streaming_ms) = (0, 0);
        if let (Some(sent), Some(first)) = (sent_at, first_at) {
            ttft_ms = first.saturating_duration_since(sent).as_millis() as u64;
            streaming_ms = end_at.saturating_duration_since(first).as_millis() as u64;
        }
        e.usage = Usage {
            input_tokens: total_input,
            output_tokens: u.output_tokens,
            cache_read_tokens: u.cached_read_tokens,
            cache_write_tokens: u.cached_write_tokens,
            thinking_tokens: if u.thinking_tokens != 0 { u.thinking_tokens } else { u.thought_tokens },
            context_tokens: total_input,
            context_window: ctx_window,
            ttft_ms,
            streaming_ms,
            ..Default::default()
        };
        match p.stop_reason.as_str() {
            "end_turn" | "" => {}
            "cancelled" => {
                e.is_error = true;
                e.text = "interrupted".into();
                if self.native {
                    // Aide's own stop has ended the turn already: this one
                    // came from one of DSH's windows (工单 #323).
                    e.failure = Some(Failure::new(FailureKind::FAILURE_KIND_INTERRUPTED, e.text.clone()));
                }
            }
            reason => {
                // max_tokens, max_turn_requests, refusal
                e.is_error = true;
                e.text = format!("stopped ({reason}) {last}").trim().to_string();
                let kind = if reason == "refusal" {
                    FailureKind::FAILURE_KIND_REFUSED
                } else {
                    FailureKind::FAILURE_KIND_LIMIT_REACHED
                };
                e.failure = Some(Failure::new(kind, e.text.clone()));
            }
        }
        self.emit(e);
    }

    /// `set`: sets one of the session's settings; c then says what it runs
    /// with.
    async fn set(
        &self,
        c: &mut SessionConfig,
        category: &str,
        value: &str,
        method: &str,
        param: &str,
    ) -> Result<(), CallError> {
        match c.plan_set(category, value) {
            SetPlan::Method => {
                if method.is_empty() {
                    return Err(CallError::Other(Error::new("the agent offers no choice of it")));
                }
                self.call(method, json!({"sessionId": self.session_id(), param: value})).await?;
                match (category, c.models.as_mut(), c.modes.as_mut()) {
                    ("model", Some(m), _) => m.current_model_id = value.to_string(),
                    ("mode", _, Some(m)) => m.current_mode_id = value.to_string(),
                    _ => {}
                }
                Ok(())
            }
            SetPlan::NotOffered(values) => Err(CallError::Other(Error::new(format!(
                "not offered by the agent (available: {})",
                values.join(", ")
            )))),
            SetPlan::Option(idx, config_id) => {
                let res = self
                    .call(
                        "session/set_config_option",
                        json!({"sessionId": self.session_id(), "configId": config_id, "value": value}),
                    )
                    .await?;
                // The result is every option as it now is (one may depend on
                // another).
                let now = SessionConfig::parse(&res);
                if !now.config_options.is_empty() {
                    c.config_options = now.config_options;
                } else {
                    c.set_current(idx, value);
                }
                Ok(())
            }
        }
    }

    /// `configure`: selects the session's model, reasoning effort and mode,
    /// each through its config option when the session offers one, else
    /// (model and mode) through session/set_model or session/set_mode. One
    /// the agent does not offer fails the start: running on another
    /// silently is worse.
    async fn configure(&self, c: &mut SessionConfig, spec: &StartSpec) -> Result<(), Error> {
        for (category, name, value, method, param, kind) in [
            (
                "model",
                "model",
                &spec.model,
                "session/set_model",
                "modelId",
                FailureKind::FAILURE_KIND_MODEL_UNAVAILABLE,
            ),
            ("thought_level", "reasoning effort", &spec.effort, "", "", FailureKind::FAILURE_KIND_INVALID_REQUEST),
            ("mode", "mode", &spec.mode, "session/set_mode", "modeId", FailureKind::FAILURE_KIND_INVALID_REQUEST),
        ] {
            if value.is_empty() {
                continue;
            }
            if let Err(e) = self.set(c, category, value, method, param).await {
                return Err(fail(kind, format!("{name} {}: {e}", go_quote(value))));
            }
        }
        Ok(())
    }

    /// `setLive`: sets one of a running session's settings on a copy of
    /// its configuration, not under the lock the reading takes for a call
    /// the agent reports before its answer (工单 #239 P-02).
    async fn set_live(&self, category: &str, value: &str, method: &str, param: &str) -> Result<(), Error> {
        let _one = self.set_mu.lock().await;
        let Some(mut c) = lock(&self.cfg).clone() else { return Err(Error::new("the session is not started yet")) };
        self.set(&mut c, category, value, method, param).await.map_err(|e| e.error())?;
        *lock(&self.cfg) = Some(c);
        Ok(())
    }
}

fn has_perm_option(options: &[PermOption], allow: bool) -> bool {
    let want = if allow { "allow_once" } else { "reject_once" };
    options.iter().any(|o| o.kind == want)
}

/// `rawText`: a tool's raw output as text.
fn raw_text(raw: &[u8]) -> String {
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::String(s)) => return s,
        Ok(Value::Object(o)) => {
            let s = |k: &str| match o.get(k) {
                Some(Value::String(v)) => Some(v.as_str()),
                None | Some(Value::Null) => Some(""),
                _ => None,
            };
            if let (Some(out), Some(stdout), Some(combined)) = (s("output"), s("stdout"), s("combinedOutput")) {
                if !out.is_empty() || !stdout.is_empty() {
                    return format!("{out}{stdout}");
                }
                if !combined.is_empty() {
                    return combined.to_string();
                }
            }
        }
        _ => {}
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// Go's `fmt.Sprint` of a decoded JSON value.
fn go_sprint(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "<nil>".into(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

/// `orderedObject` of the form's requestedSchema.properties: its fields in
/// order, with their schemas.
fn ordered_object(params: &[u8]) -> Option<Vec<(String, Value)>> {
    use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};

    struct Fields;
    impl<'de> Visitor<'de> for Fields {
        type Value = Vec<(String, Value)>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some((k, v)) = m.next_entry::<String, Value>()? {
                out.push((k, v));
            }
            Ok(out)
        }
    }
    impl<'de> DeserializeSeed<'de> for Fields {
        type Value = Vec<(String, Value)>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_map(self)
        }
    }
    // Walks params → requestedSchema → properties, keeping the order.
    struct Path<'a>(&'a [&'a str]);
    impl<'de> DeserializeSeed<'de> for Path<'_> {
        type Value = Option<Vec<(String, Value)>>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            if self.0.is_empty() {
                return Fields.deserialize(d).map(Some);
            }
            d.deserialize_map(self)
        }
    }
    impl<'de> Visitor<'de> for Path<'_> {
        type Value = Option<Vec<(String, Value)>>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
            let mut found = None;
            while let Some(k) = m.next_key::<String>()? {
                if k == self.0[0] {
                    found = m.next_value_seed(Path(&self.0[1..]))?;
                } else {
                    m.next_value::<IgnoredAny>()?;
                }
            }
            Ok(found)
        }
    }
    let mut d = serde_json::Deserializer::from_slice(params);
    Path(&["requestedSchema", "properties"]).deserialize(&mut d).ok().flatten()
}

impl FormField {
    /// `value`: an answer in the field's schema type.
    fn value(&self, a: &crate::Answer) -> Value {
        if self.multi {
            return Value::Array(
                a.selected.iter().map(|l| self.values.get(l).cloned().unwrap_or(Value::Null)).collect(),
            );
        }
        if let Some(first) = a.selected.first() {
            return self.values.get(first).cloned().unwrap_or(Value::Null);
        }
        let t = a.text.trim();
        match self.typ.as_str() {
            "integer" => {
                if let Ok(n) = t.parse::<i64>() {
                    return json!(n);
                }
            }
            "number" => {
                if let Ok(n) = t.parse::<f64>()
                    && n.is_finite()
                {
                    if n.fract() == 0.0 && n.abs() < 9e15 {
                        return json!(n as i64); // as Go writes a whole float64
                    }
                    return json!(n);
                }
            }
            _ => {}
        }
        Value::String(t.to_string())
    }
}

/// An ACP session (Go's `*acp.session`).
pub struct AcpSession {
    conn: Conn,
}

impl AcpSession {
    /// The agent's session id (the provider session ref).
    pub fn session_id(&self) -> String {
        self.conn.0.session_id()
    }

    /// `currentMode`: the mode the session runs in.
    pub fn current_mode(&self) -> String {
        self.conn.0.current_mode()
    }

    /// When the agent last said something between turns, by itself (None:
    /// never).
    pub fn woke(&self) -> Option<SystemTime> {
        match self.conn.0.woke.load(Ordering::SeqCst) {
            0 => None,
            n => Some(UNIX_EPOCH + Duration::from_nanos(n as u64)),
        }
    }
}

#[async_trait]
impl crate::Session for AcpSession {
    async fn send(&self, input: Input) -> Result<(), Error> {
        self.conn.0.send(input).await
    }

    /// `Steer`: not part of ACP: a session takes one prompt a turn. The
    /// DSH Host takes it into the turn under way.
    async fn steer(&self, input: Input) -> Result<(), Error> {
        let s = &self.conn.0;
        if !s.native {
            return Err(Error::new(format!("{} (ACP) takes input only between turns", s.name)));
        }
        s.call("_aide/steer", json!({"sessionId": s.session_id(), "prompt": s.prompt(&input)}))
            .await
            .map(|_| ())
            .map_err(|e| e.error())
    }

    async fn answer(&self, question_id: &str, reply: Reply) -> Result<(), Error> {
        self.conn.0.answer(question_id, reply).await
    }

    async fn interrupt(&self) -> Result<(), Error> {
        self.conn.0.interrupt().await
    }

    async fn close(&self) -> Result<(), Error> {
        self.conn.0.close().await
    }

    fn done(&self) -> Done {
        self.conn.0.proc.done()
    }

    fn err(&self) -> Option<Error> {
        self.conn.0.proc.err()
    }

    fn pgid(&self) -> i32 {
        self.conn.0.proc.pgid()
    }

    fn last_activity(&self) -> Option<SystemTime> {
        self.conn.0.proc.last_output()
    }

    fn diagnose(&self) -> Diagnosis {
        self.conn.0.proc.diagnose()
    }

    fn as_auto_allow_setter(&self) -> Option<&dyn AutoAllowSetter> {
        Some(self)
    }

    fn as_mode_setter(&self) -> Option<&dyn ModeSetter> {
        Some(self)
    }

    fn as_model_setter(&self) -> Option<&dyn ModelSetter> {
        Some(self)
    }

    fn as_steerer(&self) -> Option<&dyn Steerer> {
        Some(self)
    }

    fn as_titler(&self) -> Option<&dyn Titler> {
        Some(self)
    }

    fn as_backgrounder(&self) -> Option<&dyn Backgrounder> {
        Some(self)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl Backgrounder for AcpSession {
    /// `Background`: a task the agent left running is still followed, or
    /// it was at work by itself a moment ago.
    fn background(&self) -> bool {
        self.conn.0.background()
    }
}

impl AutoAllowSetter for AcpSession {
    fn set_auto_allow(&self, scope: &str) {
        self.conn.0.set_auto_allow(scope);
    }
}

#[async_trait]
impl ModeSetter for AcpSession {
    /// `SetMode` (工单 #170): through ACP, as the start set it; DSH's
    /// preset stays as its process started.
    async fn set_mode(&self, mode: &str) -> Result<(), Error> {
        if let Some(l) = &self.conn.0.live_mode {
            // Aide's own gate's, at once: its next tool call is decided by it.
            if !super::antigravity::valid_mode(mode) {
                return Err(Error::new(format!("mode {}: {}", go_quote(mode), super::antigravity::MODES_OFFERED)));
            }
            *lock(l) = if mode.is_empty() { super::antigravity::DEFAULT_MODE.into() } else { mode.into() };
            return Ok(());
        }
        if self.conn.0.fixed_mode {
            return Err(err_mode_fixed());
        }
        self.conn.0.set_live("mode", mode, "session/set_mode", "modeId").await
    }
}

#[async_trait]
impl ModelSetter for AcpSession {
    /// `SetModel` (工单 #296): its next turn runs on it, in the same
    /// conversation; the reasoning efforts the session then offers are the
    /// model's.
    async fn set_model(&self, model: &str) -> Result<Option<Vec<String>>, Error> {
        self.conn.0.set_live("model", model, "session/set_model", "modelId").await?;
        let mut o =
            Offers { models: vec![crate::Model { id: model.to_string(), ..Default::default() }], ..Default::default() };
        if let Some(c) = lock(&self.conn.0.cfg).as_ref() {
            c.add_efforts_for(&mut o, model);
        }
        Ok(o.models.remove(0).efforts)
    }

    /// `SetEffort` (工单 #296): through its thought_level option.
    async fn set_effort(&self, effort: &str) -> Result<(), Error> {
        self.conn.0.set_live("thought_level", effort, "", "").await
    }
}

impl Steerer for AcpSession {
    /// `CanSteer`: only a session the DSH Host runs.
    fn can_steer(&self) -> bool {
        self.conn.0.native
    }
}

#[async_trait]
impl Titler for AcpSession {
    /// `SetTitle`: renames the session in DSH Desktop; another ACP agent
    /// has no name for it to change.
    async fn set_title(&self, title: &str) -> Result<(), Error> {
        let s = &self.conn.0;
        if !s.native {
            return Ok(());
        }
        s.call("_aide/set_title", json!({"sessionId": s.session_id(), "title": title}))
            .await
            .map(|_| ())
            .map_err(|e| e.error())
    }
}

/// Stops the process when the start is given up (Go's context.AfterFunc
/// on the start's ctx), unless disarmed.
pub(crate) struct StopOnDrop(pub Option<Proc>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(p) = self.0.take()
            && let Ok(h) = tokio::runtime::Handle::try_current()
        {
            h.spawn(async move { p.stop(Duration::from_secs(1)).await });
        }
    }
}

#[cfg(all(test, unix))] // its agents are shell scripts, reached by links
mod tests;

/// `Provider.Start`.
pub(crate) async fn start(p: &Provider, spec: StartSpec) -> Result<Started, Error> {
    let name = &p.agent.name;
    let run = match &p.native {
        Some(n) => {
            n.native(&spec).await.map_err(|e| fail(FailureKind::FAILURE_KIND_START_FAILED, format!("{name}: {e}")))?
        }
        None => DshRun::Own,
    };
    match run {
        DshRun::Own => start_in(p, spec, None, "").await,
        DshRun::Desktop(n) => start_in(p, spec, Some(n), IN_DESKTOP).await,
        DshRun::Instead(why) => start_in(p, spec, None, BY_ITSELF).await.map_err(|e| {
            e.with_suffix(format!("a DSH of Aide's own was started, as DSH Desktop can't take the session: {why}"))
        }),
    }
}

/// Starts it in DSH Desktop (native), or by a process of its own; runs_in,
/// if not "", is told.
async fn start_in(
    p: &Provider,
    mut spec: StartSpec,
    native: Option<super::Native>,
    runs_in: &str,
) -> Result<Started, Error> {
    let name = p.agent.name.clone();
    // DSH's own process: its preset and providers are set as it starts.
    let own = p.agent.dsh_presets && native.is_none();
    let (mut bin, pre, mut env) = p.command();
    if let Some(n) = &native {
        bin = n.command.first().cloned().unwrap_or_default();
        env = Vec::new();
    }
    if bin.is_empty() {
        return Err(Error::new(format!("{} not found", p.agent.command)));
    }
    if !env.is_empty() || !p.agent.env.is_empty() {
        if spec.env.is_empty() {
            spec.env = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
        }
        spec.env.extend(env);
        spec.env.extend(p.agent.env.iter().cloned());
    }
    let mut args = match &native {
        Some(n) => n.command[1..].to_vec(),
        None => p.args(&bin, &pre),
    };
    // DSH's configuration, as dsh composes it: read when its presets or the
    // desktop profile's providers need it.
    let (mut dump, mut dump_err, mut desktop) = (None, None, None);
    if own {
        desktop = super::dsh::dsh_desktop_providers(&spec.env);
        if spec.resume_ref.is_empty() || desktop.is_some() {
            let mut cmd = vec![bin.clone()];
            cmd.extend(args.iter().cloned());
            match super::dsh::dump_dsh(&spec.env, &cmd, None).await {
                Ok(d) => dump = Some(d),
                Err(e) => dump_err = Some(e),
            }
        }
    }
    // Read as the process starts, before it answers: removed once the
    // start is done.
    let mut overlays = Vec::new();
    // The DSH desktop app's providers (工单 #129), for new and resumed
    // sessions alike: a session resumed on one of their models needs them.
    if let (Some(d), Some(desk)) = (&dump, &desktop)
        && let Ok(Some((more, f))) = super::dsh::dsh_provider_args(d, desk, &spec.temp_dir)
    {
        overlays.push(f);
        args.extend(more);
    }
    // DSH's presets: a new session's is chosen as its process starts.
    let mut presets = None;
    let mut start_mode = spec.mode.clone();
    if own && spec.resume_ref.is_empty() {
        let parsed = match (&dump, dump_err) {
            (Some(d), _) => super::dsh::parse_dsh_presets(d, Some(&spec.env)).map_err(Error::new),
            (None, Some(e)) => Err(e),
            (None, None) => Ok(None),
        };
        match parsed {
            Err(e) if !spec.mode.is_empty() => {
                return Err(fail(
                    FailureKind::FAILURE_KIND_START_FAILED,
                    format!("{name}: mode {}: {e}", go_quote(&spec.mode)),
                ));
            }
            Err(_) => {}
            Ok(ps) => presets = ps,
        }
        if let Some(ps) = &presets {
            // None chosen: its own default, named all the same (工单 #280: a
            // session started with none exited as it started, where the same
            // preset named ran).
            if start_mode.is_empty() {
                start_mode = ps.own.clone();
            }
            let (more, f) = super::dsh::dsh_preset_args(ps, &start_mode, &spec.temp_dir).map_err(|e| {
                fail(FailureKind::FAILURE_KIND_INVALID_REQUEST, format!("{name}: mode {}: {e}", go_quote(&start_mode)))
            })?;
            overlays.push(f);
            args.extend(more);
            spec.mode.clear(); // not set over ACP
        }
    }
    // The mode Aide's own gate enforces, changed while it runs (工单 #170).
    let orig_gate = spec.gate.clone();
    let mut live = None;
    if name == "antigravity" {
        if !super::antigravity::valid_mode(&spec.mode) {
            return Err(fail(
                FailureKind::FAILURE_KIND_INVALID_REQUEST,
                format!("{name}: mode {}: {}", go_quote(&spec.mode), super::antigravity::MODES_OFFERED),
            ));
        }
        let mode = if spec.mode.is_empty() { super::antigravity::DEFAULT_MODE } else { spec.mode.as_str() };
        let l = Arc::new(Mutex::new(mode.to_string()));
        spec.gate = Some(super::antigravity::live_gate(l.clone(), &spec.work_dir, spec.gate.take()));
        spec.mode.clear(); // enforced through Aide's gate while the wire's mode stays "default"
        live = Some(l);
    }
    let dir = if p.agent.dir.is_empty() { &spec.work_dir } else { &p.agent.dir };
    let penv = (!spec.env.is_empty()).then_some(spec.env.as_slice());
    let proc = Proc::start(&bin, &args, dir, penv)?;
    let mut guard = StopOnDrop(Some(proc.clone()));
    let (conn, events) = Conn::open_with(Opts {
        name: name.clone(),
        proc: proc.clone(),
        gate: spec.gate.clone(),
        orig_gate,
        live_mode: live,
        ephemeral: spec.ephemeral,
        work_dir: spec.work_dir.clone(),
        start_mode,
        fixed_mode: own,
        native: native.is_some(),
        dsh: p.agent.dsh_presets,
        env: spec.env.clone(),
        timing: p.timing,
    });
    conn.0.set_auto_allow(&spec.acp_auto_allow);
    if name == "antigravity" {
        let key = super::models::model_context(&bin, &spec.env);
        let scope = if spec.model_scope.is_empty() {
            format!("workspace:{}", super::models::model_hash(&spec.work_dir))
        } else {
            spec.model_scope.clone()
        };
        let cats = p.catalogs.clone();
        conn.set_catalog(Arc::new(move |data: &[u8], initial: bool| {
            cats.observe(&key, &scope, "acp_session", data, initial);
        }));
    }
    if !runs_in.is_empty() {
        conn.0.emit(Event { kind: EventKind::RunsIn, text: runs_in.into(), ..Default::default() });
    }
    let r = open(p, &conn, &mut spec, presets.as_ref(), native.as_ref()).await;
    drop(overlays);
    match r {
        Ok(()) => {
            guard.0 = None;
            Ok(Started { session: Arc::new(AcpSession { conn }), events })
        }
        Err(mut e) => {
            guard.0 = None;
            proc.stop(Duration::from_secs(1)).await;
            if name == "antigravity"
                && failure_of(&e, FailureKind::FAILURE_KIND_UNKNOWN).kind == FailureKind::FAILURE_KIND_AUTH
            {
                e = fail(
                    FailureKind::FAILURE_KIND_AUTH,
                    format!("{e}; run `aide agent login antigravity` on this machine to sign in"),
                );
            }
            Err(e.wrap(name))
        }
    }
}

/// The handshake, the session and its first turn.
async fn open(
    p: &Provider,
    conn: &Conn,
    spec: &mut StartSpec,
    presets: Option<&super::dsh::DshPresets>,
    native: Option<&super::Native>,
) -> Result<(), Error> {
    let s = &conn.0;
    // No limit of its own: node-based agents can take a while to boot and
    // load their configuration, longer on a busy machine. Giving up the
    // start ends it (an interrupt, or the session's start limit).
    let init = p
        .initialize(conn)
        .await
        .map_err(|e| classified(&e, FailureKind::FAILURE_KIND_START_FAILED).wrap("initialize"))?;
    let caps = &init.agent_capabilities;
    s.images.store(caps.prompt_capabilities.image, Ordering::SeqCst);
    s.audio.store(caps.prompt_capabilities.audio, Ordering::SeqCst);
    s.closes.store(has_cap(&caps.session_capabilities.close), Ordering::SeqCst);
    if let Some(m) = init.auth_method(&p.agent.auth)
        && let Err(e) = conn.call("authenticate", json!({"methodId": m})).await
    {
        return Err(fail(
            FailureKind::FAILURE_KIND_AUTH,
            format!("authenticate ({m}): {e}; run `{}` once as this user to log in", p.agent.command),
        ));
    }
    let servers: Vec<Value> = spec
        .mcp_servers
        .iter()
        .map(|m| {
            let env: Vec<Value> = m.env.iter().map(|(k, v)| json!({"name": k, "value": v})).collect();
            json!({"name": m.name, "command": m.command, "args": m.args, "env": env})
        })
        .collect();
    let mut params = json!({"cwd": spec.work_dir, "mcpServers": servers});
    if let Some(n) = native {
        let mut aide = json!({"title": spec.title, "workspaceTitle": n.workspace_title});
        if !spec.new_ref.is_empty() {
            aide["sessionId"] = json!(super::dshnative::session_id(&spec.new_ref));
        }
        params["_meta"] = json!({"aide": aide});
    }
    let set_id = |id: &str| *lock(&s.session_id) = id.to_string();
    let mut fork_native = false;
    let mut res = Vec::new();
    if spec.resume_ref.is_empty() {
        if !spec.fork_ref.is_empty() && has_cap(&caps.session_capabilities.fork) {
            let fork = json!({"sessionId": spec.fork_ref, "cwd": spec.work_dir, "mcpServers": servers});
            if let Ok(r) = conn.call("session/fork", fork).await {
                let id = session_id_of(&r);
                if !id.is_empty() {
                    set_id(&id);
                    res = r;
                    fork_native = true;
                }
            }
        }
        if !fork_native {
            res = conn
                .call("session/new", params)
                .await
                .map_err(|e| classified(&e, FailureKind::FAILURE_KIND_START_FAILED).wrap("session/new"))?;
            let id = session_id_of(&res);
            if id.is_empty() {
                return Err(Error::new("session/new returned no session id"));
            }
            set_id(&id);
        }
    } else if caps.session_capabilities.resume.as_ref().is_some_and(|v| !v.is_null()) {
        params["sessionId"] = json!(spec.resume_ref);
        res = conn.call("session/resume", params).await.map_err(|e| resume_error(&e).wrap("session/resume"))?;
        set_id(&spec.resume_ref);
    } else if caps.load_session {
        // session/load replays the conversation as session/update
        // notifications before it answers; they are not new events.
        params["sessionId"] = json!(spec.resume_ref);
        s.replaying.store(true, Ordering::SeqCst);
        let r = conn.call("session/load", params).await;
        s.replaying.store(false, Ordering::SeqCst);
        res = r.map_err(|e| resume_error(&e).wrap("session/load"))?;
        set_id(&spec.resume_ref);
    } else {
        return Err(fail(FailureKind::FAILURE_KIND_RESUME_REJECTED, "the agent cannot resume sessions"));
    }
    if p.agent.name == "antigravity" {
        // A saved auto-edit/YOLO mode must not bypass Aide's gate, including
        // when resuming a session whose mode was changed in another client.
        conn.call("session/set_mode", json!({"sessionId": s.session_id(), "modeId": "default"}))
            .await
            .map_err(|e| e.error().wrap("set permission mode"))?;
    }
    let mut cfg = SessionConfig::parse(&res);
    let mut offers = None;
    if spec.resume_ref.is_empty() {
        let mut o = cfg.offers();
        if let Some(ps) = presets {
            o.modes = ps.modes.clone();
            o.own.mode = ps.own.clone();
        } else if p.agent.name == "antigravity" {
            o.modes = super::antigravity::modes();
            o.own.mode = super::antigravity::DEFAULT_MODE.into();
        }
        offers = Some(o);
    } else if p.agent.dsh_presets && cfg.option("mode").is_none() && cfg.modes.is_none() {
        spec.mode.clear(); // a resumed DSH session keeps its own preset
    }
    s.configure(&mut cfg, spec).await?;
    let (model, effort) = (cfg.model(), cfg.effort());
    if let Some(o) = offers.as_mut() {
        cfg.add_efforts(o); // those of the model chosen, too
        p.refine_capabilities(cfg.option("thought_level").is_some(), !o.modes.is_empty());
    }
    *lock(&s.cfg) = Some(cfg);
    s.emit(Event {
        kind: EventKind::Ref,
        r#ref: s.session_id(),
        model,
        effort,
        offers,
        fork_native,
        ..Default::default()
    });
    if !spec.standby {
        s.send(Input { text: spec.prompt.clone(), images: spec.images.clone(), files: spec.files.clone() }).await?;
    }
    Ok(())
}
