//! ZCode (Go's provider/zcode, 工单 #269): `zcode app-server --stdio`, or
//! the ZCode desktop app's bundled CLI, JSON-RPC 2.0 over stdio as Codex's
//! app server speaks it (threads and turns).

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::cliagent::{Out, StopOnDrop, file_exists, first_line, home_dir, join, lock, look_in_path, stat_ok};
use crate::cliagent::{nullable, object_line, read_lines};
use crate::{
    Capabilities, Check, Diagnosis, Done, DoneSignal, Error, Event, EventKind, Failure, Info, Input, Problem, Proc,
    Reply, Session, StartSpec, Started, ToolKind, classify, event_channel, fail, probe, probe_env, search_path,
};

/// `Provider`: drives ZCode through `zcode app-server --stdio` (or its
/// desktop app's bundle).
#[derive(Clone, Debug, Default)]
pub struct Provider {
    /// The CLI to run ("" to look for it; tests).
    pub binary: String,
    /// The PATH it is looked for on ("" the login shell's).
    pub path_env: String,
    /// The home folder whose ~/.zcode tells whether it is signed in (""
    /// this user's; tests).
    pub home: String,
}

/// What runs ZCode: the program, the arguments before its own, and what
/// it adds to the environment.
#[derive(Debug, Default, PartialEq, Eq)]
struct Command {
    bin: String,
    prefix: Vec<String>,
    env: Vec<String>,
}

impl Provider {
    /// A provider running bin.
    pub fn with_binary(bin: impl Into<String>) -> Provider {
        Provider { binary: bin.into(), ..Default::default() }
    }

    fn home(&self) -> String {
        if self.home.is_empty() { home_dir() } else { self.home.clone() }
    }

    /// `resolveCommand`: the one set, $ZCODE_BIN, zcode on the PATH, then
    /// the ZCode Electron app's bundled script, run by its executable as
    /// Node (ELECTRON_RUN_AS_NODE=1).
    fn resolve_command(&self) -> Command {
        if !self.binary.is_empty() {
            return Command { bin: self.binary.clone(), ..Default::default() };
        }
        let env_bin = std::env::var("ZCODE_BIN").unwrap_or_default();
        let env_bin = env_bin.trim();
        if !env_bin.is_empty() && stat_ok(env_bin) {
            return Command { bin: env_bin.to_string(), ..Default::default() };
        }
        let b = look_in_path("zcode", &search_path(&self.path_env));
        if !b.is_empty() {
            return Command { bin: b, ..Default::default() };
        }
        let bundled = |exe: String, script: String| {
            (file_exists(&exe) && file_exists(&script)).then(|| Command {
                bin: exe,
                prefix: vec![script],
                env: vec!["ELECTRON_RUN_AS_NODE=1".into()],
            })
        };
        let home = self.home();
        if cfg!(target_os = "macos") {
            for root in ["/Applications/ZCode.app".to_string(), join(&[&home, "Applications", "ZCode.app"])] {
                let helper =
                    join(&[&root, "Contents", "Frameworks", "ZCode Helper.app", "Contents", "MacOS", "ZCode Helper"]);
                let script = join(&[&root, "Contents", "Resources", "glm", "zcode.cjs"]);
                if let Some(c) = bundled(helper, script) {
                    return c;
                }
            }
        } else if cfg!(windows) {
            let var = |k: &str| std::env::var(k).unwrap_or_default();
            for base in [join(&[&var("LOCALAPPDATA"), "Programs", "ZCode"]), join(&[&var("ProgramFiles"), "ZCode"])] {
                let exe = join(&[&base, "ZCode.exe"]);
                let script = join(&[&base, "resources", "glm", "zcode.cjs"]);
                if let Some(c) = bundled(exe, script) {
                    return c;
                }
            }
        }
        Command::default()
    }

    /// `zcodeSignedIn`: its personal provider configuration, or a sign-in
    /// of its own in ~/.zcode/v2.
    fn signed_in(&self) -> bool {
        let p = std::env::var("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE").unwrap_or_default();
        if file_exists(p.trim()) {
            return true;
        }
        let home = self.home();
        if home.is_empty() {
            return false;
        }
        ["provider_config.json", "credentials.json"].iter().any(|f| file_exists(&join(&[&home, ".zcode", "v2", f])))
    }
}

#[async_trait]
impl crate::Provider for Provider {
    fn name(&self) -> String {
        "zcode".into()
    }

    async fn discover(&self, check: Check) -> Info {
        let cmd = self.resolve_command();
        let mut info = Info {
            name: "zcode".into(),
            binary: cmd.bin.clone(),
            // No model switch within a session: it runs the model it was
            // started with (工单 #297). Rollback is Aide's (a fresh
            // conversation told what was dropped), resume its thread.
            capabilities: Some(Capabilities {
                select_model: true,
                rollback: true,
                resume: true,
                restart: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        if cmd.bin.is_empty() {
            info.problem = Problem::NotFound;
            info.detail = "zcode CLI not found in PATH or ZCode app bundle".into();
            return info;
        }
        // As the other agents: the PATH it was found on (a service's is
        // bare: node), its whole process group ended at the limit (工单
        // #297).
        let mut args = cmd.prefix.clone();
        args.push("--version".into());
        let mut env = probe_env(&self.path_env);
        env.extend(cmd.env.iter().cloned());
        let (out, problem, detail) = probe(&env, &cmd.bin, &args, check.within(Duration::from_secs(5)).deadline).await;
        if problem != Problem::None {
            (info.problem, info.detail) = (problem, detail);
            return info;
        }
        info.available = true;
        info.version = first_line(&String::from_utf8_lossy(&out));
        if self.signed_in() {
            info.logged_in = true;
        } else {
            info.login_unconfirmed = true;
        }
        info
    }

    async fn start(&self, spec: StartSpec) -> Result<Started, Error> {
        let cmd = self.resolve_command();
        if cmd.bin.is_empty() {
            return Err(fail(FailureKind::FAILURE_KIND_START_FAILED, "zcode CLI not found"));
        }
        let mut args = cmd.prefix.clone();
        args.extend(["app-server".into(), "--stdio".into()]);
        let mut env = spec.env.clone();
        env.extend(cmd.env.iter().cloned());
        let env = if env.is_empty() { None } else { Some(&env[..]) };
        let proc = Proc::start(&cmd.bin, &args, &spec.work_dir, env)
            .map_err(|e| fail(FailureKind::FAILURE_KIND_START_FAILED, e.to_string()))?;
        let mut guard = StopOnDrop(Some(proc.clone()));
        let s = Arc::new(ZcodeSession {
            proc,
            thread_id: Mutex::new(String::new()),
            model: spec.model.clone(),
            seq: AtomicI64::new(0),
            st: Mutex::new(Turn::default()),
            pending: Mutex::new(Some(HashMap::new())),
            done: DoneSignal::new(),
            closing: DoneSignal::new(),
        });
        let (tx, events) = event_channel();
        let out = Out { tx, closing: s.closing.done() };
        tokio::spawn(s.clone().read(read_lines(&s.proc), Out { tx: out.tx.clone(), closing: s.closing.done() }));

        let r = start_thread(&s, &spec).await;
        let thread_id = match r {
            Ok(id) => id,
            Err(e) => {
                guard.0 = None;
                let _ = s.close().await;
                return Err(e);
            }
        };
        *lock(&s.thread_id) = thread_id.clone();
        out.emit(Event { kind: EventKind::Ref, r#ref: thread_id, model: spec.model.clone(), ..Default::default() })
            .await;
        drop(out);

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

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// initialize, then thread/resume or thread/start: the thread's id.
async fn start_thread(s: &ZcodeSession, spec: &StartSpec) -> Result<String, Error> {
    s.call("initialize", json!({"clientInfo": {"name": "aide", "version": "1.0.0"}}))
        .await
        .map_err(|e| fail(FailureKind::FAILURE_KIND_START_FAILED, format!("zcode initialize: {e}")))?;
    if !spec.resume_ref.is_empty() {
        let res = s
            .call(
                "thread/resume",
                json!({"approvalPolicy": "never", "cwd": spec.work_dir, "sandbox": "danger-full-access",
                    "threadId": spec.resume_ref}),
            )
            .await
            .map_err(|e| fail(FailureKind::FAILURE_KIND_RESUME_REJECTED, e.to_string()))?;
        let id = thread_id(res.result.as_deref());
        return Ok(if id.is_empty() { spec.resume_ref.clone() } else { id });
    }
    // As Codex: it asks no approvals (aide has nowhere to ask them
    // mid-turn), else the turn waits for an answer forever (工单 #297).
    let mut params = Map::new();
    params.insert("approvalPolicy".into(), "never".into());
    params.insert("cwd".into(), spec.work_dir.clone().into());
    if !spec.model.is_empty() {
        params.insert("model".into(), spec.model.clone().into());
    }
    params.insert("sandbox".into(), "danger-full-access".into());
    let res = s
        .call("thread/start", Value::Object(params))
        .await
        .map_err(|e| fail(FailureKind::FAILURE_KIND_START_FAILED, format!("zcode thread/start: {e}")))?;
    let id = thread_id(res.result.as_deref());
    Ok(if id.is_empty() { spec.new_ref.clone() } else { id })
}

/// `rpcMessage`: a JSON-RPC message, ours answered or the server's.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RpcMessage {
    /// A number ours; the server's may be a string.
    id: Option<Box<RawValue>>,
    #[serde(deserialize_with = "nullable")]
    method: String,
    params: Option<Box<RawValue>>,
    result: Option<Box<RawValue>>,
    error: Option<RpcError>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RpcError {
    #[serde(deserialize_with = "nullable")]
    #[allow(dead_code)]
    code: i64,
    #[serde(deserialize_with = "nullable")]
    message: String,
}

#[derive(Default)]
struct Turn {
    in_turn: bool,
    text: String,
}

pub(crate) struct ZcodeSession {
    proc: Proc,
    thread_id: Mutex<String>,
    model: String,
    seq: AtomicI64,
    st: Mutex<Turn>,
    /// Calls waiting for their response; None once the output ended.
    pending: Mutex<Option<HashMap<i64, oneshot::Sender<RpcMessage>>>>,
    done: DoneSignal,
    closing: DoneSignal,
}

impl ZcodeSession {
    async fn write(&self, v: Value) -> Result<(), Error> {
        self.proc.write_line(v.to_string().as_bytes()).await
    }

    /// `call`: a request, and its response (its error as an error).
    async fn call(&self, method: &str, params: Value) -> Result<RpcMessage, Error> {
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        match lock(&self.pending).as_mut() {
            None => return Err(Error::new("zcode session closed")),
            Some(p) => {
                p.insert(id, tx);
            }
        }
        self.write(json!({"id": id, "jsonrpc": "2.0", "method": method, "params": params})).await?;
        let msg = rx.await.map_err(|_| Error::new("zcode exited before responding"))?;
        if let Some(e) = &msg.error {
            return Err(Error::new(e.message.clone()));
        }
        Ok(msg)
    }

    async fn read(self: Arc<Self>, mut lines: mpsc::UnboundedReceiver<Vec<u8>>, out: Out) {
        while let Some(b) = lines.recv().await {
            let Some(line) = object_line(&b) else { continue };
            let Ok(msg) = serde_json::from_str::<RpcMessage>(&line) else { continue };
            for e in self.handle(msg).await {
                out.emit(e).await;
            }
        }
        self.proc.done().wait().await;
        let still_in_turn = std::mem::take(&mut lock(&self.st).in_turn);
        // The calls waiting are told it exited.
        lock(&self.pending).take();
        if still_in_turn {
            let msg = self.proc.err().map_or_else(|| "zcode process exited".to_string(), |e| e.to_string());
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

    /// The events one message makes.
    async fn handle(&self, msg: RpcMessage) -> Vec<Event> {
        if let Some(id) = &msg.id {
            if msg.method.is_empty() {
                // A response: ours are numbers.
                let n: i64 = serde_json::from_str(id.get()).unwrap_or(0);
                let ch = lock(&self.pending).as_mut().and_then(|p| p.remove(&n));
                if let Some(ch) = ch {
                    let _ = ch.send(msg);
                }
            } else {
                // A request of the server's: answered, never left waiting.
                self.answer_server(id, &msg.method).await;
            }
            return vec![];
        }
        let body: Value = msg.params.as_deref().and_then(|p| serde_json::from_str(p.get()).ok()).unwrap_or(Value::Null);
        let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match msg.method.as_str() {
            "item/agentMessage/delta" | "agent/delta" => {
                let delta = str_of(&body, "delta");
                if delta.is_empty() {
                    return vec![];
                }
                lock(&self.st).text.push_str(&delta);
                vec![Event { kind: EventKind::AgentDraft, text: delta, ..Default::default() }]
            }
            "item/started" => {
                let Some(item) = body.get("item").filter(|i| i.is_object()) else { return vec![] };
                let kind = str_of(item, "type");
                if !matches!(kind.as_str(), "commandExecution" | "mcpToolCall" | "fileChange") {
                    return vec![];
                }
                let mut name = str_of(item, "tool");
                if name.is_empty() {
                    name = kind;
                }
                vec![Event {
                    kind: EventKind::ToolCall,
                    call_id: str_of(item, "id"),
                    tool_kind: ToolKind::Other,
                    tool_name: name,
                    ..Default::default()
                }]
            }
            "item/completed" => {
                if let Some(item) = body.get("item").filter(|i| i.is_object())
                    && str_of(item, "type") == "agentMessage"
                {
                    let txt = str_of(item, "text");
                    if !txt.is_empty() {
                        lock(&self.st).text = txt;
                    }
                }
                vec![]
            }
            "turn/completed" => {
                let (was_in_turn, mut text) = {
                    let mut st = lock(&self.st);
                    let t = std::mem::take(&mut *st);
                    (t.in_turn, t.text.trim().to_string())
                };
                let (status, mut err_text) = turn_outcome(&body);
                if status == "failed" {
                    if err_text.is_empty() {
                        err_text = "zcode turn failed".into();
                    }
                    return vec![Event {
                        kind: EventKind::TurnCompleted,
                        is_error: true,
                        failure: Some(Failure::new(classify(&err_text), err_text.clone())),
                        text: err_text,
                        ..Default::default()
                    }];
                }
                if text.is_empty() {
                    text = str_of(&body, "text").trim().to_string();
                }
                let mut evs = Vec::new();
                if was_in_turn || !text.is_empty() {
                    if !text.is_empty() {
                        evs.push(Event { kind: EventKind::AgentMessage, text: text.clone(), ..Default::default() });
                    }
                    evs.push(Event { kind: EventKind::TurnCompleted, text, ..Default::default() });
                }
                evs
            }
            _ => vec![],
        }
    }

    /// `handleServerRequest`: declines what the server asks
    /// (approvalPolicy is "never", so approvals should not come), as
    /// Codex's does (工单 #297).
    async fn answer_server(&self, id: &RawValue, method: &str) {
        let result = if method.contains("requestUserInput") || method.contains("elicitation") {
            json!({"action": "decline"})
        } else {
            json!({"decision": "decline"})
        };
        let id: Value = serde_json::from_str(id.get()).unwrap_or(Value::Null);
        let _ = self.write(json!({"id": id, "jsonrpc": "2.0", "result": result})).await;
    }
}

/// `turnOutcome`: turn/completed's status and its error's message, at the
/// top or in "turn" (as Codex's), the error a string or {message}.
fn turn_outcome(params: &Value) -> (String, String) {
    let top = params.get("status").and_then(Value::as_str).unwrap_or("");
    let o = if top.is_empty() { params.get("turn").unwrap_or(&Value::Null) } else { params };
    let status = o.get("status").and_then(Value::as_str).unwrap_or("").to_string();
    let err = match o.get("error") {
        Some(Value::String(s)) => s.clone(),
        Some(e) => e.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
        None => String::new(),
    };
    (status, err)
}

/// `extractThreadID`: a result's threadId, or its thread's id.
fn thread_id(raw: Option<&RawValue>) -> String {
    let Some(v) = raw.and_then(|r| serde_json::from_str::<Value>(r.get()).ok()) else { return String::new() };
    let id = v.get("threadId").and_then(Value::as_str).unwrap_or("");
    if !id.is_empty() {
        return id.to_string();
    }
    v.get("thread").and_then(|t| t.get("id")).and_then(Value::as_str).unwrap_or("").to_string()
}

#[async_trait]
impl Session for ZcodeSession {
    async fn send(&self, input: Input) -> Result<(), Error> {
        {
            let mut st = lock(&self.st);
            st.in_turn = true;
            st.text.clear();
        }
        let mut params = Map::new();
        params.insert("input".into(), json!([{"text": input.text, "type": "text"}]));
        if !self.model.is_empty() {
            params.insert("model".into(), self.model.clone().into());
        }
        params.insert("threadId".into(), lock(&self.thread_id).clone().into());
        self.call("turn/start", Value::Object(params)).await.map(|_| ())
    }

    async fn steer(&self, _input: Input) -> Result<(), Error> {
        Err(Error::new("zcode does not support mid-turn steering"))
    }

    async fn answer(&self, _question_id: &str, _reply: Reply) -> Result<(), Error> {
        Err(Error::new("zcode does not support interactive question answers"))
    }

    async fn interrupt(&self) -> Result<(), Error> {
        let thread = lock(&self.thread_id).clone();
        self.call("turn/interrupt", json!({"threadId": thread})).await.map(|_| ())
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

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn turn_outcomes() {
        assert_eq!(turn_outcome(&v(r#"{"status":"failed","error":"boom"}"#)), ("failed".into(), "boom".into()));
        assert_eq!(
            turn_outcome(&v(r#"{"turn":{"status":"failed","error":{"message":"declined"}}}"#)),
            ("failed".into(), "declined".into())
        );
        assert_eq!(turn_outcome(&v(r#"{"turn":{"status":"completed"}}"#)), ("completed".into(), String::new()));
        assert_eq!(turn_outcome(&Value::Null), (String::new(), String::new()));
    }

    #[test]
    fn thread_ids() {
        let raw = |s: &str| RawValue::from_string(s.to_string()).unwrap();
        assert_eq!(thread_id(Some(&raw(r#"{"threadId":"t1","thread":{"id":"t2"}}"#))), "t1");
        assert_eq!(thread_id(Some(&raw(r#"{"thread":{"id":"t2"}}"#))), "t2");
        assert_eq!(thread_id(Some(&raw("{}"))), "");
        assert_eq!(thread_id(None), "");
    }

    #[test]
    fn messages_read_as_go_reads_them() {
        let m: RpcMessage = serde_json::from_str(r#"{"jsonrpc":"2.0","id":"srv-7","method":"x","params":{}}"#).unwrap();
        assert_eq!(m.id.unwrap().get(), r#""srv-7""#);
        let m: RpcMessage = serde_json::from_str(r#"{"id":3,"error":{"code":1,"message":"no"}}"#).unwrap();
        assert_eq!(m.error.unwrap().message, "no");
        let m: RpcMessage = serde_json::from_str(r#"{"method":"turn/completed","error":null}"#).unwrap();
        assert!(m.error.is_none() && m.id.is_none());
    }

    #[test]
    fn signed_in_by_its_files() {
        let h = tempfile::tempdir().unwrap();
        let p = Provider { home: h.path().to_string_lossy().into_owned(), ..Default::default() };
        if std::env::var("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE").is_ok_and(|f| file_exists(f.trim())) {
            return;
        }
        assert!(!p.signed_in());
        std::fs::create_dir_all(h.path().join(".zcode/v2")).unwrap();
        std::fs::write(h.path().join(".zcode/v2/credentials.json"), "{}").unwrap();
        assert!(p.signed_in());
    }
}
