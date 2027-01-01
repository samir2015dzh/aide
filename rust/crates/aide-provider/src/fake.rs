//! `fake`: an in-process provider for tests (feature `fake`). Prompts are
//! scripts: each line is a command:
//!
//! ```text
//! say <text>          agent message (\n in text, here and in write and run, is a line break)
//! draft <a>|<b>|...   reply text still being written: pieces a, b, ... 30 ms
//!                     apart (the say that follows is the whole message)
//! warn <text>         an agent error that does not end the turn
//! write <path> <text> edit tool call that writes a file (through the gate)
//! shell <command>     shell tool call (through the gate; not executed)
//! run <command>|<out> shell tool call that printed out (not executed)
//! tokens <in> <out> [<ctx> [<window>]]  the turn's usage (default 10 and 5),
//!                     how full the context is (default 0: not said) and
//!                     how large the agent says it is (工单 #287)
//! sleep <duration>    pause
//! fail <text>         end the turn with an error
//! fail-times <n> <t>  end the turn with error t the first n times this
//!                     line runs in the conversation, then go on
//! quota <d>           end the turn with a usage-limit error that says the
//!                     limit resets in d (its retry-after, 工单 #293)
//! crash               the process exits mid-turn
//! oom                 the memory guard stops the process mid-turn (工单 #249),
//!                     as the process says it (Proc)
//! oom-told            the same, the turn ending first with that error, as
//!                     an ACP agent's or Codex's request reports it
//! oom-idle <d>        d after this line, the memory guard stops the process,
//!                     whatever it is doing (between turns, say)
//! hang                no output until stopped
//! refuse-steer        the turn takes no more steered messages (as Codex's
//!                     review does not: activeTurnNotSteerable)
//! tool-sleep <d>      a shell tool that runs for d without output
//! output <n>          a shell tool printing n bytes (numbered lines, then END)
//! chatter <d>         output that is not an event (thinking) for d
//! overflow            end the turn with a context-overflow error
//! retry-forever <t>   keep reporting error t without doing anything (as
//!                     Codex does while it waits for the network)
//! refuse-resume       end the first turn of a resumed process with a
//!                     refused-resume error (as Claude Code does), then exit
//! handoff             agent message "handoff: <what a moved session was
//!                     told>" ("handoff: no" when nothing, 工单 #250)
//! notice              agent message "notice: yes|no" (was the prompt
//!                     prefixed with Aide's continuity notice)
//! resumed             agent message "resumed: <ref>" ("" when fresh)
//! forked              agent message "forked: <ref>" ("" when no fork)
//! env <name>          agent message "<name>=<value>" from the agent's
//!                     environment ("" when unset)
//! images              agent message "images: <file names>" (the images
//!                     this turn got, comma-separated)
//! files               agent message "files: <file names>" (the other
//!                     files this turn got, comma-separated)
//! ask <h>|<q>|<a,b>   ask question q (header h, options a and b) and wait;
//!                     then agent message "answer: <value>" or
//!                     "declined: <message>"
//! ask-secret <h>|<q>  the same, a secret free-text question
//! ask-multi <h>|<q>|<a;b>  the same, a multiple choice with typed text
//!                     besides, its options ";"-separated (a label may
//!                     hold ", "); then agent message "picked: <JSON
//!                     {selected, text}>", what it was given
//! message <to>|<text> call the session's message_send tool (Aide's MCP
//!                     server) to write text to agent to ("" for the
//!                     session's creator); its result is the turn's
//! tool <name> <json>  call Aide's tool name with the JSON arguments; its
//!                     result is the turn's ("error: " and it, when it failed)
//! tools               agent message "tools: <names>" (Aide's tools, sorted)
//! instructions        agent message: what the system prompt was given
//!                     (StartSpec::instructions; "instructions: none" when empty)
//! background <d> <w>  leave work w running in the background (工单 #276):
//!                     it is listed (EventKind::Background, Backgrounder)
//!                     until, d later and between turns, it ends and the
//!                     agent begins a turn by itself (EventKind::Wake
//!                     "<w> completed"), says "woke: <w>" and ends the turn;
//!                     stopped with the process
//! rename <text>       the agent renames its conversation (EventKind::Title,
//!                     as Claude Code's /rename)
//! made-up-title <t>   the agent names its conversation t itself
//!                     (EventKind::Title, generated)
//! ```
//!
//! Steer appends a script to the running turn, run before it completes.
//!
//! Aide's automatic retry after a rate limit (a prompt saying "automatic
//! retry") runs the conversation's last script again, then the rest of the
//! prompt: the agent goes on with what it was doing.
//!
//! AIDE_FAKE_SCRIPTS names a JSON object of prompts and their scripts: a
//! prompt ending in one of them runs its script instead, so a demo world's
//! conversations read as a person wrote them (e2e TestScreens).
//!
//! Start itself fails on a resume when the prompt has a line
//! "resume-start-reject" (refused).
//!
//! Go's session goroutine and its channels (inbox, interrupt, woken, done)
//! are a Tokio task here with mpsc channels of the same sizes and a
//! [`DoneSignal`]; the event channel closes when the task ends.

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};

use crate::mcpclient::Client;
use crate::{
    Backgrounder, Check, Decision, Diagnosis, Done, DoneSignal, Error, Event, EventKind, EventSender, Failure, Info,
    Input, Question, QuestionItem, QuestionOption, Reply, Session, StartSpec, Started, ToolAction, ToolKind, Usage,
    classify, event_channel, fail, keep_output,
};

/// The fake provider.
#[derive(Clone, Copy, Debug, Default)]
pub struct Provider;

/// Per conversation (provider ref), across its processes: the last script
/// it ran, and how often each fail-times line has failed.
static LAST_SCRIPTS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);
static FAIL_TIMES: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[async_trait]
impl crate::Provider for Provider {
    fn name(&self) -> String {
        "fake".into()
    }

    async fn discover(&self, _check: Check) -> Info {
        Info { name: "fake".into(), available: true, version: "1.0.0".into(), logged_in: true, ..Default::default() }
    }

    async fn start(&self, mut spec: StartSpec) -> Result<Started, Error> {
        if !spec.resume_ref.is_empty() && spec.prompt.split('\n').any(|l| l.trim() == "resume-start-reject") {
            return Err(fail(
                FailureKind::FAILURE_KIND_RESUME_REJECTED,
                format!("no rollout found for thread id {}", spec.resume_ref),
            ));
        }
        if spec.side {
            spec.gate = Some(crate::preset_gate(crate::PRESET_READ_ONLY, &spec.work_dir, spec.gate.take()));
        }
        let r#ref = if !spec.resume_ref.is_empty() {
            spec.resume_ref.clone()
        } else if !spec.fork_ref.is_empty() {
            static FORKS: AtomicU64 = AtomicU64::new(1);
            format!("{}-fork-{}", spec.fork_ref, FORKS.fetch_add(1, Ordering::SeqCst))
        } else {
            spec.new_ref.clone()
        };
        let (events, rx) = event_channel();
        let (inbox_tx, inbox) = mpsc::channel(4);
        let (interrupt_tx, interrupt) = mpsc::channel(1);
        let (woken_tx, woken) = mpsc::channel(8);
        let standby = spec.standby;
        let first = Input { text: spec.prompt.clone(), images: spec.images.clone(), files: spec.files.clone() };
        let inner = Arc::new(Inner {
            spec,
            r#ref: r#ref.clone(),
            done: DoneSignal::new(),
            inbox: inbox_tx,
            interrupt: interrupt_tx,
            woken: woken_tx,
            st: Mutex::new(State::default()),
        });
        let _ = events.try_send(Event { kind: EventKind::Ref, r#ref, ..Default::default() });
        if !standby {
            let _ = inner.inbox.try_send(first);
            lock(&inner.st).in_turn = true; // from the start, as an agent reading its input
        }
        let runner = Runner { s: inner.clone(), events, inbox, interrupt, woken, n: 0, turns: 0 };
        tokio::spawn(runner.run());
        Ok(Started { session: Arc::new(FakeSession(inner)), events: rx })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct Inner {
    spec: StartSpec,
    r#ref: String,
    done: DoneSignal,
    inbox: mpsc::Sender<Input>,
    interrupt: mpsc::Sender<()>,
    woken: mpsc::Sender<String>,
    st: Mutex<State>,
}

#[derive(Default)]
struct State {
    last: Option<SystemTime>,
    err: Option<Error>,
    /// A turn is running and takes steered scripts, which run after its
    /// own script, before it completes.
    in_turn: bool,
    steered: Vec<String>,
    /// refuse-steer.
    refuses: bool,
    /// This turn's.
    images: Vec<crate::Image>,
    files: Vec<crate::File>,
    usage: Usage,
    asked: HashMap<String, oneshot::Sender<Reply>>,
    /// The work left running in the background.
    bg: Vec<String>,
}

impl Inner {
    fn touch(&self) {
        lock(&self.st).last = Some(SystemTime::now());
    }

    /// `exit`: ends the process: no more events, done closed.
    fn exit(&self, err: Error) {
        lock(&self.st).err = Some(err);
        self.done.close();
    }
}

/// A fake session.
pub struct FakeSession(Arc<Inner>);

#[async_trait]
impl Session for FakeSession {
    async fn send(&self, input: Input) -> Result<(), Error> {
        tokio::select! {
            r = self.0.inbox.send(input) => r.map_err(|_| Error::new("closed")),
            _ = self.0.done.done().wait() => Err(Error::new("closed")),
        }
    }

    async fn steer(&self, input: Input) -> Result<(), Error> {
        let mut st = lock(&self.0.st);
        if !st.in_turn {
            return Err(Error::new("no turn is running"));
        }
        if st.refuses {
            return Err(Error::new("this turn takes no input"));
        }
        st.steered.push(input.text);
        st.images.extend(input.images);
        st.files.extend(input.files);
        Ok(())
    }

    async fn answer(&self, question_id: &str, reply: Reply) -> Result<(), Error> {
        let ch = lock(&self.0.st).asked.remove(question_id);
        match ch {
            Some(ch) => {
                let _ = ch.send(reply);
                Ok(())
            }
            None => Err(Error::new("no such question")),
        }
    }

    async fn interrupt(&self) -> Result<(), Error> {
        let _ = self.0.interrupt.try_send(());
        Ok(())
    }

    async fn close(&self) -> Result<(), Error> {
        self.0.done.close();
        Ok(())
    }

    fn done(&self) -> Done {
        self.0.done.done()
    }

    fn err(&self) -> Option<Error> {
        lock(&self.0.st).err.clone()
    }

    fn pgid(&self) -> i32 {
        0
    }

    fn last_activity(&self) -> Option<SystemTime> {
        lock(&self.0.st).last
    }

    /// Nothing to see: the fake runs in this process.
    fn diagnose(&self) -> Diagnosis {
        Diagnosis::default()
    }

    fn as_backgrounder(&self) -> Option<&dyn Backgrounder> {
        Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Backgrounder for FakeSession {
    /// Whether work left running in the background goes on.
    fn background(&self) -> bool {
        !lock(&self.0.st).bg.is_empty()
    }
}

/// `guardStop`: how a process the memory guard stopped ends (Proc).
fn guard_stop() -> Error {
    Error::new(format!(
        "signal: killed: {}: it and the programs it ran went over 64 MB, the limit for each agent on this machine",
        aide_sys::memguard::STOPPED
    ))
}

/// The session's task: Go's `run` goroutine, holding the receiving ends.
struct Runner {
    s: Arc<Inner>,
    events: EventSender,
    inbox: mpsc::Receiver<Input>,
    interrupt: mpsc::Receiver<()>,
    woken: mpsc::Receiver<String>,
    n: usize,
    turns: usize,
}

/// How a script line ended the turn early.
struct Ended;

impl Runner {
    async fn run(mut self) {
        let done = self.s.done.done();
        loop {
            tokio::select! {
                biased;
                _ = done.clone().wait() => return,
                Some(input) = self.inbox.recv() => self.turn(input).await,
                Some(w) = self.woken.recv() => self.wake(w).await,
            }
        }
        // The event channel closes as self.events drops.
    }

    async fn emit(&self, e: Event) -> bool {
        if e.kind != EventKind::Error {
            // a retry is not progress
            self.s.touch();
        }
        tokio::select! {
            r = self.events.send(e) => r.is_ok(),
            _ = self.s.done.done().wait() => false,
        }
    }

    async fn msg(&self, text: &str) -> bool {
        self.emit(Event { kind: EventKind::AgentMessage, text: text.into(), ..Default::default() }).await
    }

    /// `wake`: ends work w left in the background, and begins a turn for
    /// it.
    async fn wake(&mut self, w: String) {
        let left = {
            let mut st = lock(&self.s.st);
            if let Some(i) = st.bg.iter().position(|x| *x == w) {
                st.bg.remove(i);
            }
            st.in_turn = true;
            st.bg.clone()
        };
        self.emit(Event { kind: EventKind::Background, tasks: left, ..Default::default() }).await;
        self.emit(Event { kind: EventKind::Wake, text: format!("{w} completed"), ..Default::default() }).await;
        self.msg(&format!("woke: {w}")).await;
        self.emit(Event {
            kind: EventKind::TurnCompleted,
            text: format!("woke: {w}"),
            usage: Usage { input_tokens: 10, output_tokens: 5, ..Default::default() },
            ..Default::default()
        })
        .await;
        lock(&self.s.st).in_turn = false;
    }

    async fn turn(&mut self, input: Input) {
        self.turns += 1;
        let mut prompt = input.text;
        {
            let mut st = lock(&self.s.st);
            st.in_turn = true;
            st.images = input.images;
            st.files = input.files;
            st.usage = Usage { input_tokens: 10, output_tokens: 5, ..Default::default() };
        }
        if let Ok(path) = std::env::var("AIDE_FAKE_SCRIPTS")
            && let Ok(b) = std::fs::read(path)
        {
            let scripts: HashMap<String, String> = serde_json::from_slice(&b).unwrap_or_default();
            for (p, script) in scripts {
                if prompt.trim().ends_with(&p) {
                    prompt = script;
                }
            }
        }
        if prompt.contains("automatic retry") {
            if let Some(last) = lock(&LAST_SCRIPTS).get(&self.s.r#ref) {
                prompt = format!("{last}\n{prompt}");
            }
        } else {
            lock(&LAST_SCRIPTS).insert(self.s.r#ref.clone(), prompt.clone());
        }
        let completed = self.turn_scripts(prompt).await;
        {
            let mut st = lock(&self.s.st);
            st.in_turn = false;
            st.steered.clear();
            st.refuses = false;
        }
        if let Some(last) = completed {
            let usage = lock(&self.s.st).usage.clone();
            self.emit(Event { kind: EventKind::TurnCompleted, text: last, usage, ..Default::default() }).await;
        }
    }

    /// The turn's script and what was steered into it; the last message,
    /// or None when the turn already ended.
    async fn turn_scripts(&mut self, mut prompt: String) -> Option<String> {
        let mut last = String::new();
        loop {
            let l = self.script(&prompt).await.ok()?;
            if !l.is_empty() {
                last = l;
            }
            let mut st = lock(&self.s.st);
            if st.steered.is_empty() {
                st.in_turn = false;
                return Some(last);
            }
            prompt = st.steered.join("\n");
            st.steered.clear();
        }
    }

    /// Waits d, or until the process stops (Err).
    async fn pause(&self, d: Duration) -> Result<(), Ended> {
        tokio::select! {
            _ = tokio::time::sleep(d) => Ok(()),
            _ = self.s.done.done().wait() => Err(Ended),
        }
    }

    async fn interrupted(&self) -> Result<String, Ended> {
        self.emit(Event {
            kind: EventKind::TurnCompleted,
            text: "interrupted".into(),
            is_error: true,
            ..Default::default()
        })
        .await;
        Err(Ended)
    }

    async fn end_with(&self, e: Event) -> Result<String, Ended> {
        self.emit(e).await;
        Err(Ended)
    }

    /// `script`: runs one prompt's commands; Err: the turn already ended
    /// (an error, a crash, the process stopping).
    async fn script(&mut self, prompt: &str) -> Result<String, Ended> {
        let mut last = String::new();
        for line in prompt.split('\n') {
            let trimmed = line.trim();
            let (cmd, arg) = trimmed.split_once(' ').unwrap_or((trimmed, ""));
            self.n += 1;
            let id = format!("call-{}", (b'a' + (self.n % 26) as u8) as char);
            match cmd {
                "Reply" => {
                    // Test's fixed prompt (machine's agent test): answered
                    // as a model would.
                    last = "ready".into();
                    self.msg(&last).await;
                }
                "background" => {
                    let (ds, w) = arg.split_once(' ').unwrap_or((arg, ""));
                    let d = parse_duration(ds);
                    let w = w.to_string();
                    let tasks = {
                        let mut st = lock(&self.s.st);
                        st.bg.push(w.clone());
                        st.bg.clone()
                    };
                    self.emit(Event { kind: EventKind::Background, tasks, ..Default::default() }).await;
                    let s = self.s.clone();
                    tokio::spawn(async move {
                        let done = s.done.done();
                        tokio::select! {
                            _ = tokio::time::sleep(d) => {
                                tokio::select! {
                                    _ = s.woken.send(w) => {}
                                    _ = done.wait() => {}
                                }
                            }
                            _ = done.clone().wait() => {}
                        }
                    });
                }
                "say" => {
                    last = arg.replace("\\n", "\n");
                    self.msg(&last).await;
                }
                "draft" => {
                    for piece in arg.split('|') {
                        self.emit(Event { kind: EventKind::AgentDraft, text: piece.into(), ..Default::default() })
                            .await;
                        self.pause(Duration::from_millis(30)).await?;
                    }
                }
                "warn" => {
                    self.emit(Event { kind: EventKind::Error, text: arg.into(), ..Default::default() }).await;
                }
                "message" => {
                    // message <to>|<text>: through the session's
                    // message_send tool.
                    let (to, text) = arg.split_once('|').unwrap_or((arg, ""));
                    self.emit(Event {
                        kind: EventKind::ToolCall,
                        call_id: id.clone(),
                        tool_kind: ToolKind::Other,
                        tool_name: "message_send".into(),
                        summary: to.into(),
                        ..Default::default()
                    })
                    .await;
                    let (res, is_error) =
                        self.call_tool("message_send", Some(serde_json::json!({"to": to, "message": text}))).await;
                    last = res.clone();
                    self.emit(Event {
                        kind: EventKind::ToolResult,
                        call_id: id,
                        summary: res,
                        is_error,
                        ..Default::default()
                    })
                    .await;
                }
                "tool" => {
                    let (name, js) = arg.split_once(' ').unwrap_or((arg, ""));
                    let args = match serde_json::from_str::<serde_json::Value>(js) {
                        Ok(v @ serde_json::Value::Object(_)) => Some(v),
                        _ => None,
                    };
                    self.emit(Event {
                        kind: EventKind::ToolCall,
                        call_id: id.clone(),
                        tool_kind: ToolKind::Mcp,
                        tool_name: name.into(),
                        summary: name.into(),
                        ..Default::default()
                    })
                    .await;
                    let (mut res, is_error) = self.call_tool(name, args).await;
                    if is_error {
                        res = format!("error: {res}");
                    }
                    last = res.clone();
                    self.emit(Event {
                        kind: EventKind::ToolResult,
                        call_id: id,
                        summary: res.clone(),
                        is_error,
                        ..Default::default()
                    })
                    .await;
                    self.msg(&res).await;
                }
                "tools" => {
                    last = format!("tools: {}", self.tool_names().await.join(","));
                    self.msg(&last).await;
                }
                "instructions" => {
                    last = self.s.spec.instructions.clone();
                    if last.is_empty() {
                        last = "instructions: none".into();
                    }
                    self.msg(&last).await;
                }
                "write" => {
                    let (path, text) = arg.split_once(' ').unwrap_or((arg, ""));
                    let text = text.replace("\\n", "\n");
                    let a = ToolAction {
                        call_id: id.clone(),
                        kind: ToolKind::Edit,
                        name: "Write".into(),
                        paths: vec![path.into()],
                        summary: path.into(),
                        ..Default::default()
                    };
                    let d = self.decide(a.clone()).await;
                    self.emit(Event {
                        kind: EventKind::ToolCall,
                        call_id: id.clone(),
                        tool_kind: a.kind,
                        tool_name: a.name,
                        summary: a.summary,
                        decision: Some(d.clone()),
                        ..Default::default()
                    })
                    .await;
                    let res = if d.allow {
                        let p = if std::path::Path::new(path).is_absolute() {
                            path.to_string()
                        } else {
                            aide_base::paths::join(&[&self.s.spec.work_dir, path])
                        };
                        if let Some(dir) = std::path::Path::new(&p).parent() {
                            let _ = std::fs::create_dir_all(dir);
                        }
                        match std::fs::write(&p, format!("{text}\n")) {
                            Ok(()) => "ok".to_string(),
                            Err(e) => format!("open {p}: {}", aide_proc::gosys::error_text(&e)),
                        }
                    } else {
                        format!("denied: {}", d.reason)
                    };
                    self.emit(Event {
                        kind: EventKind::ToolResult,
                        call_id: id,
                        summary: res,
                        is_error: !d.allow,
                        ..Default::default()
                    })
                    .await;
                }
                "shell" => {
                    let a = ToolAction {
                        call_id: id.clone(),
                        kind: ToolKind::Shell,
                        name: "Bash".into(),
                        command: arg.into(),
                        summary: arg.into(),
                        ..Default::default()
                    };
                    let d = self.decide(a.clone()).await;
                    let allow = d.allow;
                    self.emit(Event {
                        kind: EventKind::ToolCall,
                        call_id: id.clone(),
                        tool_kind: a.kind,
                        tool_name: a.name,
                        summary: a.summary,
                        decision: Some(d),
                        ..Default::default()
                    })
                    .await;
                    self.emit(Event {
                        kind: EventKind::ToolResult,
                        call_id: id,
                        summary: "simulated".into(),
                        is_error: !allow,
                        ..Default::default()
                    })
                    .await;
                }
                "run" => {
                    let (command, out) = arg.split_once('|').unwrap_or((arg, ""));
                    self.emit(Event {
                        kind: EventKind::ToolCall,
                        call_id: id.clone(),
                        tool_kind: ToolKind::Shell,
                        tool_name: "Bash".into(),
                        summary: command.into(),
                        decision: Some(Decision::allow()),
                        ..Default::default()
                    })
                    .await;
                    self.emit(Event {
                        kind: EventKind::ToolResult,
                        call_id: id,
                        summary: out.replace("\\n", "\n"),
                        ..Default::default()
                    })
                    .await;
                }
                "tokens" => {
                    // window: how large the agent says its context is (工单 #287).
                    let mut f = arg.splitn(4, ' ').map(|x| x.parse::<u64>().unwrap_or(0));
                    let mut next = || f.next().unwrap_or(0);
                    let usage = Usage {
                        input_tokens: next(),
                        output_tokens: next(),
                        context_tokens: next(),
                        context_window: next(),
                        ..Default::default()
                    };
                    lock(&self.s.st).usage = usage;
                }
                "sleep" => {
                    let d = parse_duration(arg);
                    let done = self.s.done.done();
                    tokio::select! {
                        _ = tokio::time::sleep(d) => {}
                        Some(()) = self.interrupt.recv() => return self.interrupted().await,
                        _ = done.wait() => return Err(Ended),
                    }
                }
                "fail" => {
                    return self
                        .end_with(Event {
                            kind: EventKind::TurnCompleted,
                            text: arg.into(),
                            is_error: true,
                            ..Default::default()
                        })
                        .await;
                }
                "quota" => {
                    let f = Failure {
                        kind: FailureKind::FAILURE_KIND_QUOTA,
                        message: format!("usage limit reached; resets in {arg}"),
                        retry_after: parse_duration(arg),
                        ..Default::default()
                    };
                    return self
                        .end_with(Event {
                            kind: EventKind::TurnCompleted,
                            text: "usage limit reached".into(),
                            is_error: true,
                            failure: Some(f),
                            ..Default::default()
                        })
                        .await;
                }
                "rename" | "made-up-title" => {
                    self.emit(Event {
                        kind: EventKind::Title,
                        text: arg.into(),
                        generated: cmd == "made-up-title",
                        ..Default::default()
                    })
                    .await;
                }
                "fail-times" => {
                    let (n, text) = arg.split_once(' ').unwrap_or((arg, ""));
                    let times: usize = n.parse().unwrap_or(0);
                    let key = format!("{}\0{line}", self.s.r#ref);
                    let failed = {
                        let mut ft = lock(&FAIL_TIMES);
                        let v = ft.entry(key).or_insert(0);
                        if *v < times {
                            *v += 1;
                            true
                        } else {
                            false
                        }
                    };
                    if failed {
                        return self
                            .end_with(Event {
                                kind: EventKind::TurnCompleted,
                                text: text.into(),
                                is_error: true,
                                ..Default::default()
                            })
                            .await;
                    }
                }
                "crash" => {
                    self.s.exit(Error::new("exit status 1: fake crash"));
                    return Err(Ended);
                }
                "oom" => {
                    self.s.exit(guard_stop());
                    return Err(Ended);
                }
                "oom-told" => {
                    self.emit(Event {
                        kind: EventKind::TurnCompleted,
                        text: format!("exited: {}", guard_stop()),
                        is_error: true,
                        ..Default::default()
                    })
                    .await;
                    self.s.exit(guard_stop());
                    return Err(Ended);
                }
                "oom-idle" => {
                    let d = parse_duration(arg);
                    let s = self.s.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(d).await;
                        s.exit(guard_stop());
                    });
                }
                "hang" => {
                    self.s.done.done().wait().await;
                    return Err(Ended);
                }
                "refuse-steer" => lock(&self.s.st).refuses = true,
                "output" => {
                    // A shell command printing arg bytes, numbered lines
                    // ending "END".
                    let n: i64 = arg.parse().unwrap_or(0);
                    let mut b = String::new();
                    let mut i = 1;
                    while (b.len() as i64) < n - 4 {
                        b += &format!("line {i:07} of the output\n");
                        i += 1;
                    }
                    let out = format!("{}END\n", &b[..(n - 4).max(0) as usize]);
                    self.emit(Event {
                        kind: EventKind::ToolCall,
                        call_id: id.clone(),
                        tool_kind: ToolKind::Shell,
                        tool_name: "Bash".into(),
                        summary: format!("print {arg}"),
                        decision: Some(Decision::allow()),
                        ..Default::default()
                    })
                    .await;
                    let (kept, cut) = keep_output(&out);
                    self.emit(Event {
                        kind: EventKind::ToolResult,
                        call_id: id,
                        summary: kept,
                        truncated: cut,
                        ..Default::default()
                    })
                    .await;
                }
                "tool-sleep" => {
                    self.emit(Event {
                        kind: EventKind::ToolCall,
                        call_id: id.clone(),
                        tool_kind: ToolKind::Shell,
                        tool_name: "Bash".into(),
                        summary: format!("sleep {arg}"),
                        decision: Some(Decision::allow()),
                        ..Default::default()
                    })
                    .await;
                    self.pause(parse_duration(arg)).await?;
                    self.emit(Event {
                        kind: EventKind::ToolResult,
                        call_id: id,
                        summary: "slept".into(),
                        ..Default::default()
                    })
                    .await;
                }
                "chatter" => {
                    let end = tokio::time::Instant::now() + parse_duration(arg);
                    while tokio::time::Instant::now() < end {
                        self.s.touch();
                        self.pause(Duration::from_millis(20)).await?;
                    }
                }
                "retry-forever" => loop {
                    self.emit(Event {
                        kind: EventKind::Error,
                        text: arg.into(),
                        failure: Some(Failure::new(classify(arg), arg)),
                        ..Default::default()
                    })
                    .await;
                    self.pause(Duration::from_millis(50)).await?;
                },
                "overflow" => {
                    return self
                        .end_with(Event {
                            kind: EventKind::TurnCompleted,
                            text: "Prompt is too long".into(),
                            is_error: true,
                            failure: Some(Failure::new(
                                FailureKind::FAILURE_KIND_CONTEXT_OVERFLOW,
                                "Prompt is too long",
                            )),
                            ..Default::default()
                        })
                        .await;
                }
                "refuse-resume" => {
                    if !self.s.spec.resume_ref.is_empty() && self.turns == 1 {
                        let msg = format!("No conversation found with session ID: {}", self.s.spec.resume_ref);
                        self.emit(Event {
                            kind: EventKind::TurnCompleted,
                            text: msg.clone(),
                            is_error: true,
                            failure: Some(Failure::new(FailureKind::FAILURE_KIND_RESUME_REJECTED, msg)),
                            ..Default::default()
                        })
                        .await;
                        self.s.exit(Error::new("exit status 1"));
                        return Err(Ended);
                    }
                }
                "handoff" => {
                    // What a session moved from another machine was told
                    // (工单 #250), on one line.
                    last = "handoff: no".into();
                    if let Some(i) = prompt.find("[Aide] This session moved here") {
                        let told = prompt[i..].split("\nhandoff").next().unwrap_or("");
                        last = format!("handoff: {}", told.split_whitespace().collect::<Vec<_>>().join(" "));
                    }
                    self.msg(&last).await;
                }
                "notice" => {
                    last =
                        if prompt.contains("[Aide] The earlier conversation") { "notice: yes" } else { "notice: no" }
                            .into();
                    self.msg(&last).await;
                }
                "ask" | "ask-secret" | "ask-multi" => {
                    let mut parts: Vec<&str> = arg.splitn(3, '|').collect();
                    parts.resize(3, "");
                    let multi = cmd == "ask-multi";
                    let sep = if multi { ';' } else { ',' };
                    let item = QuestionItem {
                        id: "q1".into(),
                        header: parts[0].into(),
                        text: parts[1].into(),
                        allow_other: true,
                        secret: cmd == "ask-secret",
                        multi_select: multi,
                        options: parts[2]
                            .split(sep)
                            .filter(|o| !o.is_empty())
                            .map(|o| QuestionOption { label: o.into(), ..Default::default() })
                            .collect(),
                        ..Default::default()
                    };
                    let (tx, rx) = oneshot::channel();
                    let qid = format!("fq-{id}");
                    lock(&self.s.st).asked.insert(qid.clone(), tx);
                    let q = Question { id: qid, items: vec![item] };
                    if !self.emit(Event { kind: EventKind::Question, question: Some(q), ..Default::default() }).await {
                        return Err(Ended);
                    }
                    let done = self.s.done.done();
                    tokio::select! {
                        r = rx => {
                            let Ok(r) = r else { return Err(Ended) };
                            if r.declined {
                                last = format!("declined: {}", r.message);
                            } else {
                                for a in &r.answers {
                                    last = format!("answer: {}", a.value());
                                    if multi {
                                        let selected = if a.selected.is_empty() {
                                            serde_json::Value::Null
                                        } else {
                                            serde_json::json!(a.selected)
                                        };
                                        let b = serde_json::json!({"selected": selected, "text": a.text});
                                        last = format!("picked: {b}");
                                    }
                                }
                            }
                            self.msg(&last).await;
                        }
                        Some(()) = self.interrupt.recv() => return self.interrupted().await,
                        _ = done.wait() => return Err(Ended),
                    }
                }
                "images" => {
                    let names: Vec<String> = lock(&self.s.st)
                        .images
                        .iter()
                        .map(|i| {
                            let name = std::path::Path::new(&i.path).file_name();
                            name.map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| i.path.clone())
                        })
                        .collect();
                    last = format!("images: {}", names.join(","));
                    self.msg(&last).await;
                }
                "files" => {
                    let names: Vec<String> = lock(&self.s.st).files.iter().map(|f| f.name.clone()).collect();
                    last = format!("files: {}", names.join(","));
                    self.msg(&last).await;
                }
                "resumed" => {
                    last = format!("resumed: {}", self.s.spec.resume_ref);
                    self.msg(&last).await;
                }
                "forked" => {
                    last = format!("forked: {}", self.s.spec.fork_ref);
                    self.msg(&last).await;
                }
                "env" => {
                    let mut v = "";
                    for kv in &self.s.spec.env {
                        if let Some((name, val)) = kv.split_once('=')
                            && name == arg
                        {
                            v = val;
                        }
                    }
                    last = format!("{arg}={v}");
                    self.msg(&last).await;
                }
                _ => {}
            }
        }
        Ok(last)
    }

    async fn decide(&self, a: ToolAction) -> Decision {
        match &self.s.spec.gate {
            None => Decision::allow(),
            Some(g) => g.decide(a).await,
        }
    }

    /// `connect`: starts Aide's MCP server, the way an agent does.
    async fn connect(&self) -> Result<Client, Error> {
        let Some(m) = self.s.spec.mcp_servers.first() else {
            return Err(Error::new("no Aide tools in this session"));
        };
        Client::connect(m).await
    }

    /// `toolNames`: the names of the tools Aide gave the session, sorted.
    async fn tool_names(&self) -> Vec<String> {
        let Ok(mut c) = self.connect().await else { return Vec::new() };
        let mut names = c.tool_names().await.unwrap_or_default();
        names.sort();
        names
    }

    /// `callTool`: calls one of the tools Aide gave the session, the way an
    /// agent does: it starts the MCP server and calls the tool.
    async fn call_tool(&self, name: &str, args: Option<serde_json::Value>) -> (String, bool) {
        let mut c = match self.connect().await {
            Ok(c) => c,
            Err(e) => return (e.to_string(), true),
        };
        match c.call(name, args).await {
            Ok(r) => (r.text, r.is_error),
            Err(e) => (e.to_string(), true),
        }
    }
}

/// Go's `time.ParseDuration`, zero for what it cannot read.
pub fn parse_duration(s: &str) -> Duration {
    let mut rest = s.trim();
    let neg = rest.starts_with('-');
    rest = rest.trim_start_matches(['-', '+']);
    if rest == "0" {
        return Duration::ZERO;
    }
    let mut total = 0f64;
    if rest.is_empty() {
        return Duration::ZERO;
    }
    while !rest.is_empty() {
        let n = rest.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        if n == 0 {
            return Duration::ZERO;
        }
        let Ok(v) = rest[..n].parse::<f64>() else { return Duration::ZERO };
        rest = &rest[n..];
        let u = rest.bytes().take_while(|b| !b.is_ascii_digit() && *b != b'.').count();
        let unit = match &rest[..u] {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return Duration::ZERO,
        };
        rest = &rest[u..];
        total += v * unit;
    }
    if neg { Duration::ZERO } else { Duration::from_secs_f64(total) }
}

#[cfg(test)]
mod tests;
