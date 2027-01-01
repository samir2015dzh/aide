//! A Codex session: one `codex app-server` process and the thread it runs
//! (session).

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, oneshot};

use super::{TurnError, str_of};
use crate::{
    Decision, Diagnosis, Done, DoneSignal, Error, Event, EventKind, EventSender, Events, Gate, Input, Proc, Question,
    QuestionItem, QuestionOption, Reply, Session, StartSpec, Started, Titler, ToolAction, ToolKind, Usage,
    event_channel, fail, is_resume_rejected, keep_output, truncate,
};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// High-volume notifications nothing here uses: skipped unparsed.
const SKIP_NOTIFICATIONS: [&str; 4] = [
    r#""method":"item/commandExecution/outputDelta""#,
    r#""method":"item/reasoning/"#,
    r#""method":"account/rateLimits/updated""#,
    r#""method":"mcpServer/startupStatus/updated""#,
];

fn contains(b: &[u8], s: &str) -> bool {
    b.windows(s.len()).any(|w| w == s.as_bytes())
}

/// `notProgress`: notifications Codex sends without doing any work.
pub(super) fn not_progress(method: &str) -> bool {
    matches!(method, "error" | "warning" | "thread/status/changed" | "thread/tokenUsage/updated")
        || method.starts_with("account/")
        || method.starts_with("mcpServer/")
        || method.starts_with("remoteControl/")
}

/// `isOpenElsewhere`: Codex refusing a thread another running Codex
/// process has open.
fn is_open_elsewhere<T>(r: &Result<T, Error>) -> bool {
    r.as_ref().err().is_some_and(|e| e.text().contains("already has an active writer"))
}

/// `input`: the app-server's UserInput list: text, then local images.
fn input(i: &Input) -> Value {
    let mut out = vec![json!({"type": "text", "text": i.text})];
    for img in &i.images {
        out.push(json!({"type": "localImage", "path": img.path}));
    }
    Value::Array(out)
}

/// `tokens`: a token count of the app-server's (TokenUsageBreakdown);
/// input_tokens includes the cached ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Tokens {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Tokens {
    fn from_value(v: Option<&Value>) -> Tokens {
        let n = |k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_u64).unwrap_or(0);
        Tokens { input_tokens: n("inputTokens"), output_tokens: n("outputTokens") }
    }

    /// `minus`: t less o, never below 0 (a total that went back counts
    /// from 0).
    fn minus(self, o: Tokens) -> Tokens {
        Tokens {
            input_tokens: self.input_tokens.saturating_sub(o.input_tokens),
            output_tokens: self.output_tokens.saturating_sub(o.output_tokens),
        }
    }
}

/// A requestUserInput waiting for its answer: the request's id, and its
/// questions' ids.
struct InputAsk {
    req_id: Value,
    ids: Vec<String>,
}

#[derive(Default)]
struct State {
    next_id: i64,
    pending: HashMap<i64, oneshot::Sender<Result<Value, Error>>>,
    thread_id: String,
    turn_id: String,
    last_msg: String,
    /// The turn's failure from an "error" notification, which
    /// turn/completed reports again.
    turn_err: Option<TurnError>,
    // Codex reports the thread's running token total (and its latest
    // model request's, last); a turn's usage is the total less base, the
    // total before the turn. base is the last total this process saw, or,
    // in a process that saw none yet (a resumed thread's first total holds
    // its earlier turns), the turn's first total less its last request.
    in_turn: bool,
    total: Tokens,
    saw_total: bool,
    base: Option<Tokens>,
    /// The turn's latest request's input: how full the context is.
    context_tokens: u64,
    /// Questions waiting for an answer: asked asynchronously in a message
    /// (answered by steering the turn) or blocking (requestUserInput,
    /// answered by replying to the request).
    async_asks: HashMap<String, Vec<String>>,
    input_asks: HashMap<String, InputAsk>,
    /// Compactions told by each of the two ways Codex says it compacted
    /// the context: a contextCompaction item, and the older
    /// thread/compacted it may send beside it (工单 #292); told is the
    /// most either said.
    compact_items: u32,
    compact_notes: u32,
}

impl State {
    /// `beginTurn`: starts counting a turn's tokens; again in the same
    /// turn (turn/start's answer, then turn/started) it does nothing.
    fn begin_turn(&mut self) {
        if self.in_turn {
            return;
        }
        (self.in_turn, self.base, self.context_tokens) = (true, None, 0);
        if self.saw_total {
            self.base = Some(self.total);
        }
    }

    /// `sawTokens`: a thread/tokenUsage/updated. One outside a turn (as a
    /// thread resumes) only moves the total: none of it is a turn's.
    fn saw_tokens(&mut self, total: Tokens, last: Tokens) {
        if self.in_turn && self.base.is_none() {
            self.base = Some(total.minus(last));
        }
        (self.total, self.saw_total) = (total, true);
        if self.in_turn && last.input_tokens > 0 {
            self.context_tokens = last.input_tokens;
        }
    }

    /// `endTurn`: the turn's usage; nothing when Codex reported no tokens
    /// during it.
    fn end_turn(&mut self) -> Usage {
        let mut u = Usage::default();
        if let Some(base) = self.base {
            let t = self.total.minus(base);
            u = Usage {
                input_tokens: t.input_tokens,
                output_tokens: t.output_tokens,
                context_tokens: self.context_tokens,
                ..Default::default()
            };
        }
        (self.in_turn, self.base, self.context_tokens) = (false, None, 0);
        u
    }
}

/// The events read and not handed to the reader yet; closed once the
/// output ended.
#[derive(Default)]
struct Queue {
    items: VecDeque<Event>,
    closed: bool,
}

pub(super) struct Inner {
    pub proc: Proc,
    gate: Option<Gate>,
    st: Mutex<State>,
    /// When the app-server last reported work (unix nanos): status
    /// notifications do not count, nor do the retries it keeps sending
    /// while it waits for the network (Codex 0.162 retries forever).
    progress: AtomicI64,
    queue: Mutex<Queue>,
    wake: Notify,
    /// Closed by close: events are not handed over any more.
    closing: DoneSignal,
}

/// Starts the process, initializes it, starts or resumes its thread and
/// sends the first prompt (Go's Start).
pub(super) async fn start(bin: &str, spec: StartSpec) -> Result<Started, Error> {
    let env = if spec.env.is_empty() { None } else { Some(&spec.env[..]) };
    let proc = Proc::start(bin, &["app-server".to_string()], &spec.work_dir, env)?;
    let (inner, events) = Inner::spawn(proc, spec.gate.clone());
    // No limit of its own: a busy machine makes Codex slow to start, not
    // stuck. Giving up this future (an interrupt, or the session's start
    // limit) stops Codex, which ends a write it does not read (工单 #239,
    // P-01's kind).
    let mut guard = StopOnDrop(Some(inner.clone()));
    let r = first_calls(&inner, &spec).await;
    guard.0 = None;
    match r {
        Ok(()) => Ok(Started { session: Arc::new(CodexSession(inner)), events }),
        Err(e) => {
            inner.proc.stop(Duration::from_secs(1)).await;
            Err(e)
        }
    }
}

/// Stops Codex when Start is given up before it returned.
struct StopOnDrop(Option<Arc<Inner>>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        if let Some(s) = self.0.take()
            && let Ok(h) = tokio::runtime::Handle::try_current()
        {
            h.spawn(async move { s.proc.stop(Duration::from_secs(1)).await });
        }
    }
}

async fn first_calls(s: &Arc<Inner>, spec: &StartSpec) -> Result<(), Error> {
    s.call("initialize", json!({"clientInfo": {"name": "aide", "version": "0.1.0"}}))
        .await
        .map_err(|e| e.wrap("codex initialize"))?;
    let _ = s.notify("initialized", None).await;
    let mut params = serde_json::Map::new();
    params.insert("cwd".into(), json!(spec.work_dir));
    params.insert("sandbox".into(), json!(if spec.side { "read-only" } else { "danger-full-access" }));
    params.insert("approvalPolicy".into(), json!("never"));
    if !spec.model.is_empty() {
        params.insert("model".into(), json!(spec.model));
    }
    let mut config = serde_json::Map::new();
    if !spec.effort.is_empty() {
        config.insert("model_reasoning_effort".into(), json!(spec.effort));
    }
    if spec.side {
        // The sandbox holds the commands Codex runs, not what an MCP server
        // or a connected app does for it: a side chat has none.
        config.insert("mcp_servers".into(), no_mcp_servers(s, &spec.work_dir).await?);
        config.insert("features".into(), json!({"apps": false, "plugins": false}));
    } else if !spec.mcp_servers.is_empty() {
        let mut servers = serde_json::Map::new();
        for m in &spec.mcp_servers {
            // Go's nil slice and map are null.
            let args = if m.args.is_empty() { Value::Null } else { json!(m.args) };
            let env = if m.env.is_empty() { Value::Null } else { json!(m.env) };
            servers.insert(m.name.clone(), json!({"command": m.command, "args": args, "env": env}));
        }
        config.insert("mcp_servers".into(), Value::Object(servers));
    }
    if !spec.instructions.is_empty() {
        config.insert("developer_instructions".into(), json!(spec.instructions));
    }
    if !config.is_empty() {
        params.insert("config".into(), Value::Object(config));
    }
    use aide_proto::aide::identity::v1::AgentSpeed;
    if spec.speed == AgentSpeed::AGENT_SPEED_FAST {
        params.insert("serviceTier".into(), json!("fast"));
    } else if spec.speed == AgentSpeed::AGENT_SPEED_STANDARD {
        params.insert("serviceTier".into(), Value::Null); // no tier, whatever the configuration says
    }
    let mut method = "thread/start";
    if !spec.resume_ref.is_empty() {
        method = "thread/resume";
        params.insert("threadId".into(), json!(spec.resume_ref));
        // Codex resumes no archived thread: one archived with its session,
        // or by the user in the Codex app, comes back first. An error is
        // left to the resume to report (a thread not archived, or a Codex
        // without the method).
        let _ = s.call("thread/unarchive", json!({"threadId": spec.resume_ref})).await;
    } else if !spec.fork_ref.is_empty() {
        method = "thread/fork";
        params.insert("threadId".into(), json!(spec.fork_ref));
    }
    let params = Value::Object(params);
    let mut res = s.call(method, params.clone()).await;
    let mut copied = false;
    if method == "thread/resume" && is_open_elsewhere(&res) {
        // Codex (0.169) lets one process write a thread, and that process
        // keeps it while it runs. This session's last process may still be
        // on its way out: once more, a moment later.
        tokio::time::sleep(Duration::from_secs(1)).await;
        res = s.call(method, params.clone()).await;
        if is_open_elsewhere(&res) {
            // Another Codex program has it (the Codex app, once the user
            // opens the thread there, for as long as it runs): go on in a
            // copy, which has the whole conversation.
            match s.call("thread/fork", params.clone()).await {
                Ok(r) => (res, copied) = (Ok(r), true),
                Err(ferr) => {
                    let err = res.err().map(|e| e.text().to_string()).unwrap_or_default();
                    res = Err(Error::new(format!(
                        "{err}; it is open in another Codex program on this machine (the Codex app?), and copying it failed: {ferr}"
                    )));
                }
            }
        }
    }
    let res = match res {
        Ok(r) => r,
        Err(mut e) => {
            if method == "thread/resume" && is_resume_rejected(e.text()) {
                e = fail(FailureKind::FAILURE_KIND_RESUME_REJECTED, e.text());
            }
            return Err(e.wrap(format!("codex {method}")));
        }
    };
    let thread = res.get("thread").map_or("", |t| str_of(t, "id")).to_string();
    if thread.is_empty() {
        return Err(Error::new("codex did not return a thread id"));
    }
    lock(&s.st).thread_id = thread.clone();
    s.emit(Event {
        kind: EventKind::Ref,
        r#ref: thread,
        model: str_of(&res, "model").into(),
        effort: str_of(&res, "reasoningEffort").into(),
        ..Default::default()
    });
    if copied {
        s.emit(Event {
            kind: EventKind::Error,
            text: "the session's Codex conversation is open in another Codex program on this machine (the Codex app?), which keeps it to itself; the session goes on in a copy of it, with everything so far".into(),
            ..Default::default()
        });
    }
    if !spec.title.is_empty() {
        // The Codex apps list the thread by this name, not by its
        // directory.
        let _ = s.set_title(&spec.title).await;
    }
    if !spec.standby {
        s.send(Input { text: spec.prompt.clone(), images: spec.images.clone(), ..Default::default() }, None).await?;
    }
    Ok(())
}

/// Each MCP server the user's configuration has in work_dir, turned off.
async fn no_mcp_servers(s: &Inner, work_dir: &str) -> Result<Value, Error> {
    let res = s.call("config/read", json!({"cwd": work_dir})).await.map_err(|e| e.wrap("codex config/read"))?;
    let servers = res.get("config").and_then(|c| c.get("mcp_servers")).and_then(Value::as_object);
    let off = servers.into_iter().flat_map(|m| m.keys()).map(|name| (name.clone(), json!({"enabled": false})));
    Ok(Value::Object(off.collect()))
}

/// f within d: Go's context.WithTimeout of a call.
async fn within<T>(d: Duration, f: impl std::future::Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(d, f).await.unwrap_or_else(|_| Err(Error::deadline()))
}

/// Forgets a call's answer once its caller stopped waiting.
struct Forget<'a>(&'a Inner, i64);

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        lock(&self.0.st).pending.remove(&self.1);
    }
}

impl Inner {
    /// The session's tasks on proc: the output read into a queue, its lines
    /// handled in order, the events handed over.
    pub(super) fn spawn(proc: Proc, gate: Option<Gate>) -> (Arc<Inner>, Events) {
        let (tx, events) = event_channel();
        let inner = Arc::new(Inner {
            proc,
            gate,
            st: Mutex::new(State::default()),
            progress: AtomicI64::new(0),
            queue: Mutex::new(Queue::default()),
            wake: Notify::new(),
            closing: DoneSignal::new(),
        });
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
        tokio::spawn(inner.clone().deliver(tx));
        (inner, events)
    }

    /// `deliverEvents`: hands the queued events to the reader in order,
    /// until the output ended and all were handed over, or close.
    async fn deliver(self: Arc<Self>, tx: EventSender) {
        let closing = self.closing.done();
        loop {
            let next = {
                let mut q = lock(&self.queue);
                match q.items.pop_front() {
                    Some(e) => Some(e),
                    None if q.closed => return,
                    None => None,
                }
            };
            match next {
                Some(e) => tokio::select! {
                    biased;
                    _ = closing.clone().wait() => return,
                    r = tx.send(e) => if r.is_err() { return },
                },
                None => tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = closing.clone().wait() => return,
                },
            }
        }
    }

    /// `emit`: queues e for the reader of events. Consecutive drafts are
    /// merged, so reading the output never waits on the reader (which
    /// would hold up the answers Start and Steer wait for).
    pub(super) fn emit(&self, e: Event) {
        {
            let mut q = lock(&self.queue);
            if q.closed {
                return;
            }
            if e.kind == EventKind::AgentDraft
                && let Some(last) = q.items.back_mut()
                && last.kind == EventKind::AgentDraft
            {
                last.text += &e.text;
                return;
            }
            q.items.push_back(e);
        }
        self.wake.notify_one();
    }

    async fn write(&self, v: &Value) -> Result<(), Error> {
        self.proc.write_line(v.to_string().as_bytes()).await
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), Error> {
        let mut m = json!({"method": method});
        if let Some(p) = params {
            m["params"] = p;
        }
        self.write(&m).await
    }

    /// `call`: one request, and its answer.
    pub(super) async fn call(&self, method: &str, params: Value) -> Result<Value, Error> {
        let (id, rx) = {
            let mut st = lock(&self.st);
            st.next_id += 1;
            let id = st.next_id;
            let (tx, rx) = oneshot::channel();
            st.pending.insert(id, tx);
            (id, rx)
        };
        let _forget = Forget(self, id);
        self.write(&json!({"id": id, "method": method, "params": params})).await?;
        let exited = || {
            let why = self.proc.err().map_or_else(|| "<nil>".to_string(), |e| e.to_string());
            Error::new(format!("codex exited: {why}"))
        };
        tokio::select! {
            biased;
            r = rx => r.unwrap_or_else(|_| Err(exited())),
            _ = self.proc.done().wait() => Err(exited()),
        }
    }

    /// A call's answer slot, for tests that answer it from a file.
    #[cfg(test)]
    pub(super) fn expect_answer(&self, id: i64) -> oneshot::Receiver<Result<Value, Error>> {
        let (tx, rx) = oneshot::channel();
        lock(&self.st).pending.insert(id, tx);
        rx
    }

    /// `send`: a turn of in; limit is Send's (none for the first turn,
    /// part of the start).
    pub(super) async fn send(&self, i: Input, limit: Option<Duration>) -> Result<(), Error> {
        let thread = {
            let mut st = lock(&self.st);
            st.last_msg.clear();
            st.begin_turn();
            st.thread_id.clone()
        };
        let call = self.call("turn/start", json!({"threadId": thread, "input": input(&i)}));
        let res = match limit {
            Some(d) => within(d, call).await,
            None => call.await,
        };
        let mut st = lock(&self.st);
        match res {
            Err(e) => {
                st.in_turn = false;
                st.turn_id.clear();
                Err(e)
            }
            Ok(r) => {
                let id = r.get("turn").map_or("", |t| str_of(t, "id"));
                if st.in_turn && !id.is_empty() {
                    st.turn_id = id.into();
                }
                Ok(())
            }
        }
    }

    /// `Steer`: adds input to the active turn (turn/steer). Codex refuses
    /// it once the turn has ended ("no active turn to steer") or when the
    /// turn cannot take input (activeTurnNotSteerable, e.g. a review).
    async fn steer(&self, i: Input) -> Result<(), Error> {
        let (thread, tid) = {
            let st = lock(&self.st);
            (st.thread_id.clone(), st.turn_id.clone())
        };
        if tid.is_empty() {
            return Err(Error::new("no active turn"));
        }
        let params = json!({"threadId": thread, "expectedTurnId": tid, "input": input(&i)});
        within(Duration::from_secs(30), self.call("turn/steer", params)).await.map(|_| ())
    }

    async fn interrupt(&self) -> Result<(), Error> {
        let (thread, tid) = {
            let st = lock(&self.st);
            (st.thread_id.clone(), st.turn_id.clone())
        };
        if tid.is_empty() {
            return Ok(());
        }
        let params = json!({"threadId": thread, "turnId": tid});
        within(Duration::from_secs(10), self.call("turn/interrupt", params)).await.map(|_| ())
    }

    /// `SetTitle`: names the thread in the Codex apps.
    async fn set_title(&self, title: &str) -> Result<(), Error> {
        let thread = lock(&self.st).thread_id.clone();
        let params = json!({"threadId": thread, "name": title});
        within(Duration::from_secs(10), self.call("thread/name/set", params)).await.map(|_| ())
    }

    async fn close(&self) {
        self.closing.close();
        self.proc.stop(Duration::from_secs(3)).await;
    }

    /// `Answer`: a question answered: a message's questions by steering
    /// the turn (Codex sleeps until input arrives), requestUserInput by its
    /// reply.
    async fn answer(&self, id: &str, r: Reply) -> Result<(), Error> {
        let (titles, ask) = {
            let mut st = lock(&self.st);
            (st.async_asks.remove(id), st.input_asks.remove(id))
        };
        let values: HashMap<&str, String> = r.answers.iter().map(|a| (a.item_id.as_str(), a.value())).collect();
        if let Some(titles) = titles {
            let mut text = r.message.clone();
            if !r.declined {
                let lines: Vec<String> = titles
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let v = values.get((i + 1).to_string().as_str()).cloned().unwrap_or_default();
                        if titles.len() == 1 { v } else { format!("{t}: {v}") }
                    })
                    .collect();
                text = lines.join("\n");
            }
            return self.steer(Input { text, ..Default::default() }).await;
        }
        if let Some(ask) = ask {
            let mut answers = serde_json::Map::new();
            for qid in &ask.ids {
                let mut list = vec![r.message.clone()]; // never an empty answer
                if !r.declined {
                    list.clear();
                    for a in r.answers.iter().filter(|a| &a.item_id == qid) {
                        list.extend(a.selected.iter().cloned());
                        let t = a.text.trim();
                        if !t.is_empty() {
                            list.push(t.to_string());
                        }
                    }
                }
                answers.insert(qid.clone(), json!({"answers": list}));
            }
            return self.write(&json!({"id": ask.req_id, "result": {"answers": answers}})).await;
        }
        Err(Error::new("no such question"))
    }

    fn saw_progress(&self) {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(1);
        self.progress.store(n.max(1), Ordering::Relaxed);
    }

    fn last_activity(&self) -> Option<SystemTime> {
        match self.progress.load(Ordering::Relaxed) {
            0 => None,
            n => Some(UNIX_EPOCH + Duration::from_nanos(n as u64)),
        }
    }

    /// `read`: handles the output's lines in order; the events end after
    /// the last.
    async fn read(self: Arc<Self>, mut lines: mpsc::UnboundedReceiver<Vec<u8>>) {
        while let Some(b) = lines.recv().await {
            self.line(&b).await;
        }
        lock(&self.queue).closed = true;
        self.wake.notify_one();
    }

    async fn line(&self, b: &[u8]) {
        // High-volume notifications nothing uses: skipped without parsing.
        if SKIP_NOTIFICATIONS.iter().any(|s| contains(b, s)) {
            if !contains(b, r#""method":"account/"#) && !contains(b, r#""method":"mcpServer/"#) {
                self.saw_progress(); // reasoning or output deltas
            }
            return;
        }
        let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(b) else { return };
        let method = m.get("method").and_then(Value::as_str).unwrap_or("");
        if !not_progress(method) {
            self.saw_progress();
        }
        let params = m.get("params").unwrap_or(&Value::Null);
        match m.get("id").filter(|id| !id.is_null()) {
            // A response.
            Some(id) if method.is_empty() => {
                let ch = lock(&self.st).pending.remove(&id.as_i64().unwrap_or(0));
                if let Some(ch) = ch {
                    let r = match m.get("error").filter(|e| !e.is_null()) {
                        Some(e) => Err(Error::new(format!(
                            "{} (code {})",
                            str_of(e, "message"),
                            e.get("code").and_then(Value::as_i64).unwrap_or(0)
                        ))),
                        None => Ok(m.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = ch.send(r);
                }
            }
            // A request of Codex's (approvals and the like).
            Some(id) => self.server_request(id.clone(), method, params).await,
            None => self.notification(method, params).await,
        }
    }

    async fn server_request(&self, id: Value, method: &str, params: &Value) {
        if method == "item/tool/requestUserInput" && self.ask_input(&id, params) {
            return; // answered by answer
        }
        // approvalPolicy is "never", so these should not arrive; any that
        // do are declined.
        let result = if method.contains("requestUserInput") || method.contains("elicitation") {
            json!({"action": "decline"})
        } else {
            json!({"decision": "decline"})
        };
        let _ = self.write(&json!({"id": id, "result": result})).await;
    }

    /// `askInput`: a requestUserInput as a question.
    fn ask_input(&self, id: &Value, params: &Value) -> bool {
        let Some(qs) = params.get("questions").and_then(Value::as_array).filter(|q| !q.is_empty()) else {
            return false;
        };
        let mut q = Question { id: format!("input:{id}"), items: Vec::new() };
        let mut ids = Vec::new();
        for x in qs {
            let options: Vec<QuestionOption> = x
                .get("options")
                .and_then(Value::as_array)
                .map(|os| {
                    os.iter()
                        .map(|o| QuestionOption {
                            label: str_of(o, "label").into(),
                            description: str_of(o, "description").into(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let flag = |k: &str| x.get(k).and_then(Value::as_bool).unwrap_or(false);
            q.items.push(QuestionItem {
                id: str_of(x, "id").into(),
                header: str_of(x, "header").into(),
                text: str_of(x, "question").into(),
                allow_other: flag("isOther") || options.is_empty(),
                secret: flag("isSecret"),
                options,
                ..Default::default()
            });
            ids.push(str_of(x, "id").to_string());
        }
        lock(&self.st).input_asks.insert(q.id.clone(), InputAsk { req_id: id.clone(), ids });
        self.emit(Event { kind: EventKind::Question, question: Some(q), ..Default::default() });
        true
    }

    async fn notification(&self, method: &str, params: &Value) {
        match method {
            "item/agentMessage/delta" => {
                let delta = str_of(params, "delta");
                if !delta.is_empty() {
                    self.emit(Event { kind: EventKind::AgentDraft, text: delta.into(), ..Default::default() });
                }
            }
            "item/started" | "item/completed" => {
                let item = params.get("item").unwrap_or(&Value::Null);
                self.item(method == "item/completed", item).await;
            }
            "thread/tokenUsage/updated" => {
                // The thread's total so far, not the turn's.
                let u = params.get("tokenUsage");
                let (total, last) = (
                    Tokens::from_value(u.and_then(|u| u.get("total"))),
                    Tokens::from_value(u.and_then(|u| u.get("last"))),
                );
                lock(&self.st).saw_tokens(total, last);
            }
            "turn/started" => {
                let id = params.get("turn").map_or("", |t| str_of(t, "id"));
                if !id.is_empty() {
                    let mut st = lock(&self.st);
                    (st.turn_id, st.turn_err) = (id.into(), None);
                    st.begin_turn();
                }
            }
            "turn/completed" => {
                let turn = params.get("turn").unwrap_or(&Value::Null);
                let status = str_of(turn, "status");
                let (last, usage, turn_err) = {
                    let mut st = lock(&self.st);
                    let r = (st.last_msg.clone(), st.end_turn(), st.turn_err.take());
                    st.turn_id.clear(); // nothing left to interrupt
                    r
                };
                let mut e = Event { kind: EventKind::TurnCompleted, text: last, usage, ..Default::default() };
                if status != "completed" {
                    e.is_error = true;
                    let err = turn.get("error").filter(|e| e.is_object()).map(TurnError::from_value).or(turn_err);
                    if let Some(err) = err {
                        e.text = err.message.clone();
                        e.failure = Some(err.failure());
                    } else if e.text.is_empty() {
                        e.text = format!("turn {status}");
                    }
                }
                self.emit(e);
            }
            // Deprecated by the contextCompaction item, which a newer Codex
            // sends too.
            "thread/compacted" => self.compacted(false),
            "error" => {
                let err = params.get("error").map(TurnError::from_value).unwrap_or_default();
                if err.message.is_empty() {
                    return;
                }
                if !params.get("willRetry").and_then(Value::as_bool).unwrap_or(false) {
                    // The turn's failure: told once, as the turn ends.
                    lock(&self.st).turn_err = Some(err);
                    return;
                }
                // Its retries ("Reconnecting... waiting for network"): the
                // caller sees what the agent is stuck on.
                let f = err.failure();
                self.emit(Event {
                    kind: EventKind::Error,
                    text: f.message.clone(),
                    failure: Some(f),
                    ..Default::default()
                });
            }
            _ => {}
        }
    }

    /// `compacted`: one compaction said, by its item or by
    /// thread/compacted: told once, whichever of the two ways comes first,
    /// or alone.
    fn compacted(&self, item: bool) {
        let more = {
            let mut st = lock(&self.st);
            let before = st.compact_items.max(st.compact_notes);
            if item {
                st.compact_items += 1;
            } else {
                st.compact_notes += 1;
            }
            st.compact_items.max(st.compact_notes) > before
        };
        if more {
            self.emit(Event { kind: EventKind::Compacted, ..Default::default() });
        }
    }

    async fn item(&self, completed: bool, it: &Value) {
        let id = str_of(it, "id");
        let status = str_of(it, "status");
        match str_of(it, "type") {
            "contextCompaction" => {
                if completed {
                    self.compacted(true);
                }
            }
            "agentMessage" => {
                let text = str_of(it, "text");
                if completed && !text.trim().is_empty() {
                    lock(&self.st).last_msg = text.into();
                    self.emit(Event { kind: EventKind::AgentMessage, text: text.into(), ..Default::default() });
                }
                // An agent message that asks: Codex then waits (sleeping)
                // for input.
                let questions = it.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
                if completed && str_of(it, "delivery") == "async" && !questions.is_empty() {
                    let mut q = Question { id: format!("async:{id}"), items: Vec::new() };
                    let mut titles = Vec::new();
                    for (i, x) in questions.iter().enumerate() {
                        let options = x
                            .get("options")
                            .and_then(Value::as_array)
                            .map(|os| {
                                os.iter()
                                    .map(|o| QuestionOption {
                                        label: o.as_str().unwrap_or("").into(),
                                        ..Default::default()
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        q.items.push(QuestionItem {
                            id: (i + 1).to_string(),
                            text: str_of(x, "title").into(),
                            allow_other: true,
                            options,
                            ..Default::default()
                        });
                        titles.push(str_of(x, "title").to_string());
                    }
                    lock(&self.st).async_asks.insert(q.id.clone(), titles);
                    self.emit(Event { kind: EventKind::Question, question: Some(q), ..Default::default() });
                }
            }
            "commandExecution" => {
                if !completed {
                    self.tool_call(id, ToolKind::Shell, "shell", str_of(it, "command"), Vec::new()).await;
                    return;
                }
                let (out, truncated) = keep_output(str_of(it, "aggregatedOutput"));
                let exit = it.get("exitCode").and_then(Value::as_i64);
                let is_error = status != "completed" || exit.is_some_and(|c| c != 0);
                self.emit(Event {
                    kind: EventKind::ToolResult,
                    call_id: id.into(),
                    summary: out,
                    is_error,
                    truncated,
                    ..Default::default()
                });
            }
            "fileChange" => {
                let paths: Vec<String> = it
                    .get("changes")
                    .and_then(Value::as_array)
                    .map(|cs| cs.iter().map(|c| str_of(c, "path").to_string()).collect())
                    .unwrap_or_default();
                if !completed {
                    let summary = paths.join(", ");
                    self.tool_call(id, ToolKind::Edit, "edit", &summary, paths).await;
                    return;
                }
                self.result(id, status, status != "completed");
            }
            "mcpToolCall" => {
                let name = format!("{}/{}", str_of(it, "server"), str_of(it, "tool"));
                if !completed {
                    self.tool_call(id, ToolKind::Mcp, &name, &name, Vec::new()).await;
                    return;
                }
                self.result(id, status, status != "completed");
            }
            "webSearch" => {
                if !completed {
                    self.tool_call(id, ToolKind::Network, "web_search", str_of(it, "query"), Vec::new()).await;
                    return;
                }
                self.result(id, "done", false);
            }
            _ => {}
        }
    }

    fn result(&self, id: &str, summary: &str, is_error: bool) {
        self.emit(Event {
            kind: EventKind::ToolResult,
            call_id: id.into(),
            summary: summary.into(),
            is_error,
            ..Default::default()
        });
    }

    /// `toolCall`: an action recorded; the gate here only observes
    /// (approvalPolicy is "never").
    async fn tool_call(&self, id: &str, kind: ToolKind, name: &str, summary: &str, paths: Vec<String>) {
        let a = ToolAction {
            call_id: id.into(),
            kind,
            name: name.into(),
            paths,
            command: if kind == ToolKind::Shell { summary.into() } else { String::new() },
            summary: summary.into(),
            ..Default::default()
        };
        let d = match &self.gate {
            Some(g) => g.decide(a).await,
            None => Decision::allow(),
        };
        self.emit(Event {
            kind: EventKind::ToolCall,
            call_id: id.into(),
            tool_kind: kind,
            tool_name: name.into(),
            summary: truncate(summary, 500).0,
            decision: Some(d),
            ..Default::default()
        });
    }
}

/// A Codex session.
pub struct CodexSession(pub(super) Arc<Inner>);

#[async_trait]
impl Session for CodexSession {
    async fn send(&self, input: Input) -> Result<(), Error> {
        self.0.send(input, Some(Duration::from_secs(30))).await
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
        self.0.last_activity()
    }

    fn diagnose(&self) -> Diagnosis {
        self.0.proc.diagnose()
    }

    fn as_titler(&self) -> Option<&dyn Titler> {
        Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[async_trait]
impl Titler for CodexSession {
    async fn set_title(&self, title: &str) -> Result<(), Error> {
        self.0.set_title(title).await
    }
}
