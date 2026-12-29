//! `handshake.go`: the agent started once for ACP's handshake (initialize
//! and, in a folder, session/new), and Discover by it (工单 #176): every
//! ACP agent answers initialize, which need not be so of --version.

use std::time::{Duration, Instant};

use serde_json::json;

use super::config::SessionConfig;
use super::session::{Conn, InitResult};
use super::{CallError, Provider, go_seconds, lock};
use crate::{Capabilities, Check, Decision, Error, Gate, Info, Model, Problem, exists, redact};

/// `Greeting`: what an agent said when started once for the handshake.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Greeting {
    /// What initialize's agentInfo says it is.
    pub title: String,
    pub version: String,
    /// The sign-in methods it offers (their ids).
    pub auth: Vec<String>,
    /// It opened a new session.
    pub session: bool,
    /// The ACP protocol version negotiated (Aide speaks 1).
    pub protocol_version: u32,
    /// What initialize's agentCapabilities say Aide can do with it.
    pub capabilities: Capabilities,
    /// The models session/new offered, when it was asked in a folder.
    pub models: Vec<Model>,
}

/// `greeting`: a handshake a check had answered, for the program file it
/// ran.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    file: String,
    g: Option<Greeting>,
}

/// `fileKey`: a program file as it is now: its path, size and time
/// changed, it is another program (an update, a reinstall).
fn file_key(bin: &str) -> String {
    let Ok(m) = std::fs::metadata(bin) else { return String::new() };
    let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
    format!("{bin}\0{}\0{}", m.len(), t.as_nanos())
}

/// `lastLine`: the last line of s that is not blank, cut to what a screen
/// shows.
pub(crate) fn last_line(s: &str) -> String {
    let l = s.trim().rsplit('\n').next().unwrap_or("").trim();
    if l.chars().count() > 200 {
        return l.chars().take(200).collect::<String>() + "…";
    }
    l.to_string()
}

impl Provider {
    /// `Handshake`: starts the agent once in env and does ACP's handshake:
    /// initialize and, when dir is set, session/new there (sent no
    /// prompt); then stops it. The error says why it fell short, with what
    /// the agent printed when it printed something. Within the check's
    /// deadline.
    pub async fn handshake(&self, check: &Check, env: &[String], dir: &str) -> Result<Greeting, Error> {
        let (g, err) = self.handshake_told(check, env, dir).await;
        err.map_or(Ok(g), Err)
    }

    /// `Handshake`, with what the agent told before it fell short, as Go
    /// returns both: one to be signed in to first still says what it is
    /// and how.
    pub async fn handshake_told(&self, check: &Check, env: &[String], dir: &str) -> (Greeting, Option<Error>) {
        let mut g = Greeting::default();
        let err = self.run_handshake(check, env, dir, &mut g).await.err();
        (g, err)
    }

    async fn run_handshake(&self, check: &Check, env: &[String], dir: &str, g: &mut Greeting) -> Result<(), Error> {
        let (bin, pre, extra) = self.command();
        if !exists(&bin) {
            return Err(Error::new(format!("{} not found", self.agent.command)));
        }
        let mut env = env.to_vec();
        env.extend(extra);
        env.extend(self.agent.env.iter().cloned());
        let cwd = if self.agent.dir.is_empty() { dir } else { &self.agent.dir };
        let proc = crate::Proc::start(&bin, &self.args(&bin, &pre), cwd, Some(&env))
            .map_err(|e| e.wrap(format!("could not start {bin}")))?;
        let gate = Gate::new(|_| Decision::deny("a handshake runs no tools"));
        let (conn, mut events) = Conn::open(self.agent.name.clone(), proc.clone(), Some(gate));
        tokio::spawn(async move { while events.recv().await.is_some() {} }); // nothing comes of a handshake's session
        let r = self.greet(check, &conn, dir, g).await;
        proc.stop(Duration::from_secs(1)).await;
        r
    }

    async fn greet(&self, check: &Check, conn: &Conn, dir: &str, g: &mut Greeting) -> Result<(), Error> {
        let proc = conn.proc();
        // Why a step fell short: a failed write or read may come just
        // before the process is seen to end: give it a moment, unless the
        // agent answered or time is up.
        let why = |step: &'static str, err: Option<CallError>| async move {
            let timed_out = err.is_none();
            let mut text = match &err {
                Some(e) => e.to_string(),
                None => "context deadline exceeded".to_string(),
            };
            let answered = matches!(err, Some(CallError::Rpc(_)));
            let wait = if answered || check.expired() || timed_out { Duration::ZERO } else { Duration::from_secs(2) };
            tokio::select! {
                _ = proc.done().wait() => {
                    text = match proc.err() {
                        Some(e) => format!("it ended before answering ({e})"),
                        None => "it ended before answering".into(),
                    };
                }
                _ = tokio::time::sleep(wait) => {
                    if timed_out {
                        text = "no answer in time".into();
                    }
                }
            }
            let tail = redact(&last_line(&proc.stderr_tail()));
            if !tail.is_empty() && !text.contains(&tail) {
                return Error::new(format!("{step}: {text}; it printed: {tail}"));
            }
            match err {
                Some(CallError::Other(e)) if text == e.text() => e.wrap(step),
                _ => Error::new(format!("{step}: {text}")),
            }
        };
        let call = |method: &'static str, params: serde_json::Value| async move {
            match check.run(conn.call(method, params)).await {
                Some(Ok(r)) => Ok(r),
                Some(Err(e)) => Err(Some(e)),
                None => Err(None),
            }
        };
        let init = match check.run(self.initialize(conn)).await {
            Some(Ok(i)) => i,
            Some(Err(e)) => return Err(why("initialize", Some(e)).await),
            None => return Err(why("initialize", None).await),
        };
        g.title =
            if init.agent_info.title.is_empty() { init.agent_info.name.clone() } else { init.agent_info.title.clone() };
        g.version = init.agent_info.version.clone();
        g.protocol_version = init.protocol_version;
        g.capabilities = init.capabilities();
        g.auth = init.auth_methods.iter().map(|m| m.id.clone()).collect();
        if dir.is_empty() {
            return Ok(());
        }
        if let Some(m) = init.auth_method(&self.agent.auth)
            && let Err(e) = call("authenticate", json!({"methodId": m})).await
        {
            return Err(why("authenticate", e).await);
        }
        let res = match call("session/new", json!({"cwd": dir, "mcpServers": []})).await {
            Ok(r) => r,
            Err(e) => return Err(why("session/new", e).await),
        };
        if super::session::session_id_of(&res).is_empty() {
            return Err(Error::new("session/new: it returned no session id"));
        }
        let cfg = SessionConfig::parse(&res);
        let offers = cfg.offers();
        g.models = offers.models;
        g.capabilities.select_effort = cfg.option("thought_level").is_some();
        g.capabilities.select_mode = !offers.modes.is_empty();
        g.session = true;
        Ok(())
    }

    /// `discoverByHandshake`: Discover by ACP's handshake: available once
    /// it answers initialize, its version the one it gives. As checks are
    /// passive (工单 #112), one not on purpose keeps what the last
    /// handshake found while its program is the same file; one that failed
    /// is tried again at every check.
    pub(crate) async fn discover_by_handshake(&self, check: &Check, mut info: Info) -> Info {
        let key = file_key(&info.binary);
        let kept = {
            let k = lock(&self.greeted);
            if k.file != key || key.is_empty() { None } else { k.g.clone() }
        };
        let start = Instant::now();
        let r = match kept {
            Some(g) if !check.on_purpose => Ok(g),
            _ => {
                let r = self.handshake(check, &self.probe_env(), "").await;
                let mut k = lock(&self.greeted);
                k.file = key;
                k.g = r.as_ref().ok().cloned();
                r
            }
        };
        match r {
            Err(_) if check.expired() => {
                // The check had no answer: not that it fails. How long it
                // waited is its evidence (工单 #201), never what the
                // process said as it was stopped.
                info.problem = Problem::TimedOut;
                let waited = check.deadline.map_or_else(|| start.elapsed(), |d| d.saturating_duration_since(start));
                let secs = Duration::from_secs((waited.as_millis() as u64 + 500) / 1000);
                info.detail = format!("no answer to ACP's handshake within {}", go_seconds(secs));
            }
            Err(e) => {
                info.problem = Problem::Failed;
                info.detail = e.to_string();
            }
            Ok(g) => {
                // Its sign-in shows only in a session: not confirmed until
                // one does (工单 #112).
                info.available = true;
                info.login_unconfirmed = true;
                info.version = g.version;
                info.capabilities = Some(g.capabilities);
                info.protocol_version = g.protocol_version;
            }
        }
        info
    }

    /// `initializeSession`: negotiates ACP's protocol version as the spec
    /// says: Aide asks for the one it speaks (1); an agent that answers
    /// another speaks a protocol Aide does not, and the connection is not
    /// used.
    pub(crate) async fn initialize(&self, conn: &Conn) -> Result<InitResult, CallError> {
        let res =
            conn.call("initialize", super::initialize_params(super::PROTOCOL_VERSION, &self.client_name())).await?;
        let mut init: InitResult = serde_json::from_slice(&res)
            .map_err(|_| CallError::Other(Error::new("its answer is not an ACP initialize result")))?;
        match init.protocol_version {
            0 => init.protocol_version = super::PROTOCOL_VERSION, // not said: the one asked for
            super::PROTOCOL_VERSION => {}
            v => {
                return Err(CallError::Other(crate::fail(
                    aide_proto::aide::session::v1::FailureKind::FAILURE_KIND_START_FAILED,
                    format!(
                        "the agent speaks ACP protocol version {v}, and Aide only version {p}; update Aide, or use a version of the agent that speaks version {p}",
                        p = super::PROTOCOL_VERSION
                    ),
                )));
            }
        }
        self.record_handshake(init.protocol_version, init.capabilities());
        Ok(init)
    }
}
