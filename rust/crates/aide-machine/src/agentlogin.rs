//! `agentlogin.go`: signing a coding agent in from Aide (工单 #51, #118):
//! on the owner's word, aided starts the agent's own sign-in here, `claude
//! auth login`. A browser it opens on this machine may never show, so Aide
//! does not count on one: the address the sign-in prints is sent to the
//! owner's devices, where they open it on any device; the code the page
//! then shows comes back the same way and is given to the sign-in, which
//! finishes. Aide never reads, keeps or sends the account, the password or
//! the token; the address is held only while the sign-in runs, the code
//! only written to it. What else the command prints goes nowhere but its
//! last line, kept as the reason when it fails, with anything token-like
//! masked. When it ends the agent is checked again, and the sign-in
//! succeeded only if the agent then says it is signed in.
//!
//! Antigravity signs in by its ACP server's authenticate (工单 #183); the
//! address it prints goes to the owner's devices, and it finishes in the
//! browser: no code comes back.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use aide_proto::aide::machine::v1::{AgentLogin as AgentLoginPb, AgentLoginState};
use buffa::MessageField;
use connectrpc::ErrorCode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::agentaccounts::{AccountHold, account_key};
use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::m4_2_state::Acc;
use crate::machine::Core;
use crate::rooms::time_of;
use crate::sessions::reason;
use crate::{Machine, Result, cerr};

/// `LoginTimeout`: how long a sign-in may wait for the owner (工单 #118: 15
/// minutes, the time its address and code stay good for), in ms.
pub(crate) static LOGIN_TIMEOUT_MS: AtomicU64 = AtomicU64::new(15 * 60 * 1000);

/// `LoginURLWait`: how long a sign-in may take to print the address to
/// open, in ms.
pub(crate) static LOGIN_URL_WAIT_MS: AtomicU64 = AtomicU64::new(30 * 1000);

/// `loginNoURL`: why a sign-in failed that printed no address to open.
pub(crate) const LOGIN_NO_URL: &str = "Claude Code's sign-in printed no address to open";

fn ms(a: &AtomicU64) -> Duration {
    Duration::from_millis(a.load(Ordering::Relaxed))
}

/// `agentLogin`: a sign-in from Aide, its state as the status shows it.
pub(crate) struct AgentLogin {
    pub(crate) st: AgentLoginPb,
    pub(crate) cancel: CancellationToken,
    pub(crate) stdin: Option<Arc<tokio::sync::Mutex<tokio::process::ChildStdin>>>,
}

fn waiting(acc: &Acc, name: &str) -> bool {
    acc.logins.get(name).is_some_and(|l| l.st.state == AgentLoginState::AGENT_LOGIN_STATE_WAITING)
}

/// `loginURL`: finds the first web address a sign-in prints, on its own
/// line or not.
pub(crate) struct LoginUrl {
    buf: String,
    found: Option<Box<dyn FnMut(String) + Send>>,
}

static WEB_ADDRESS: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new("https://[^\\s\"'<>\\x1b]+").expect("web address regexp"));

impl LoginUrl {
    pub(crate) fn new(found: impl FnMut(String) + Send + 'static) -> LoginUrl {
        LoginUrl { buf: String::new(), found: Some(Box::new(found)) }
    }

    pub(crate) fn write(&mut self, b: &[u8]) {
        self.buf.push_str(&String::from_utf8_lossy(b));
        // A line not ended yet may hold an address not printed whole.
        let done = match self.buf.rfind(['\r', '\n']) {
            Some(i) => {
                let done = self.buf[..i].to_string();
                self.buf = self.buf[i + 1..].to_string();
                done
            }
            None => {
                if self.buf.len() > 8192 {
                    let mut cut = self.buf.len() - 8192;
                    while !self.buf.is_char_boundary(cut) {
                        cut += 1;
                    }
                    self.buf = self.buf[cut..].to_string();
                }
                String::new()
            }
        };
        if let Some(m) = WEB_ADDRESS.find(&done) {
            let u = m.as_str().trim_end_matches(['.', ',', ')', ';']).to_string();
            if let Some(f) = self.found.as_mut() {
                f(u);
            }
        }
    }
}

/// `lastLine`: keeps the last non-empty line written to it, at most 200
/// characters, with anything that looks like a token masked: the reason a
/// sign-in failed, never a secret.
#[derive(Default)]
pub(crate) struct LastLine {
    line: String,
}

static TOKEN_LIKE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[A-Za-z0-9_\-.~+/=]{24,}").expect("token regexp"));

impl LastLine {
    pub(crate) fn write(&mut self, b: &[u8]) {
        for l in String::from_utf8_lossy(b).split('\n') {
            let l = l.trim();
            if !l.is_empty() {
                self.line = l.to_string();
            }
        }
    }

    pub(crate) fn text(&self) -> String {
        let s = TOKEN_LIKE.replace_all(&self.line, "…").into_owned();
        let r: Vec<char> = s.chars().collect();
        if r.len() > 200 { r[..200].iter().collect::<String>() + "…" } else { s }
    }
}

/// Both of a sign-in's outputs: the address found in either, the last line
/// of what went to its stderr (Claude Code) or its output (ACP).
struct Outputs {
    url: LoginUrl,
    tail: LastLine,
}

/// The ACP sign-in's output, as `std::io::Write`.
struct SharedOut(Arc<Mutex<Outputs>>);

impl std::io::Write for SharedOut {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let mut o = self.0.lock().unwrap();
        o.url.write(b);
        o.tail.write(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A sign-in's address, into its state while it waits.
fn found_url(
    mu: Arc<Mutex<Acc>>,
    name: String,
    started: SystemTime,
    notify: Option<Arc<tokio::sync::Notify>>,
) -> impl FnMut(String) + Send {
    let mut once = false;
    move |u| {
        if once {
            return;
        }
        once = true;
        let mut acc = mu.lock().unwrap();
        if let Some(l) = acc.logins.get_mut(&name)
            && l.st.state == AgentLoginState::AGENT_LOGIN_STATE_WAITING
            && time_of(&l.st.started_at) == started
        {
            l.st.url = u;
        }
        drop(acc);
        if let Some(n) = &notify {
            n.notify_one();
        }
    }
}

impl Machine {
    /// `loginOfLocked`.
    pub(crate) fn login_of_locked(acc: &Acc, name: &str) -> Option<AgentLoginPb> {
        acc.logins.get(name).map(|l| l.st.clone())
    }

    /// `StartAgentLoginTo`: starts the sign-in of agent here to one of its
    /// accounts (account "": the active one); with code, gives the one
    /// under way the code its address's page showed; or (cancel) stops the
    /// one under way. relogin signs the agent out of that account first,
    /// then in afresh (工单 #238).
    pub(crate) async fn start_agent_login_to(
        self: &Arc<Self>,
        name: &str,
        account: &str,
        cancel: bool,
        code: &str,
        relogin: bool,
    ) -> Result<Option<AgentLoginPb>> {
        let given = code.trim();
        if name == "antigravity" {
            return self.start_acp_login(name, account, cancel, given, relogin).await;
        }
        if name != "claude" {
            return Err(cerr(
                ErrorCode::Unimplemented,
                format!("signing {name} in from Aide is not supported: only Claude Code and Antigravity"),
            ));
        }
        // The one under way: its code, or its cancel.
        let stdin = {
            let mut acc = self.acc();
            if waiting(&acc, name) {
                let cur = acc.logins.get_mut(name).unwrap();
                if cancel {
                    cur.cancel.cancel();
                    return Ok(Some(cur.st.clone()));
                }
                if given.is_empty() {
                    return Ok(Some(cur.st.clone()));
                }
                if cur.st.url.is_empty() {
                    return Err(reason(
                        ErrorCode::FailedPrecondition,
                        "login_no_url",
                        "Claude Code's sign-in has not printed its address yet",
                        &[],
                    ));
                }
                if given.contains(['\r', '\n']) || given.len() > 4096 {
                    return Err(reason(ErrorCode::InvalidArgument, "login_bad_code", "not a sign-in code", &[]));
                }
                Some(cur.stdin.clone())
            } else {
                if cancel || !given.is_empty() {
                    let st = acc.logins.get(name).map(|l| l.st.clone());
                    if !given.is_empty() {
                        return Err(reason(
                            ErrorCode::FailedPrecondition,
                            "login_not_waiting",
                            "no sign-in of Claude Code is under way here",
                            &[],
                        ));
                    }
                    return Ok(st);
                }
                None
            }
        };
        if let Some(stdin) = stdin {
            let wrote = match stdin {
                Some(w) => {
                    let mut w = w.lock().await;
                    w.write_all(format!("{given}\n").as_bytes()).await.and(w.flush().await)
                }
                None => Err(std::io::Error::other("file already closed")),
            };
            if let Err(e) = wrote {
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!("could not give the code to Claude Code's sign-in: {e}"),
                ));
            }
            let mut acc = self.acc();
            let Some(cur) = acc.logins.get_mut(name) else { return Ok(None) };
            cur.st.code_sent = true;
            return Ok(Some(cur.st.clone()));
        }
        let prov = self.provider(name);
        let Some(p) = prov.as_ref().and_then(|p| p.as_any().downcast_ref::<aide_provider::claude::Provider>()) else {
            return Err(reason(
                ErrorCode::NotFound,
                "claude_not_set_up",
                "Claude Code is not set up on this machine",
                &[],
            ));
        };
        let (account, home, hold) = self.login_target(name, account)?;
        // Signed out first (工单 #238): what fails here leaves it as it was.
        if relogin && let Err(e) = p.logout(&home).await {
            let mut why = LastLine::default();
            why.write(e.to_string().as_bytes());
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "logout_failed",
                format!("could not sign Claude Code out: {}", why.text()),
                &[],
            ));
        }
        let Some(cmd) = p.login_command(&home) else {
            return Err(reason(
                ErrorCode::NotFound,
                "claude_cli_missing",
                "Claude Code's command line is not installed on this machine",
                &[],
            ));
        };
        let mut c = tokio::process::Command::new(&cmd.bin);
        c.args(&cmd.args).env_clear();
        for kv in &cmd.env {
            if let Some((k, v)) = kv.split_once('=') {
                c.env(k, v);
            }
        }
        c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        c.process_group(0);
        let mut child = c
            .spawn()
            .map_err(|e| cerr(ErrorCode::FailedPrecondition, format!("could not start Claude Code's sign-in: {e}")))?;
        let stdin = child.stdin.take().map(|w| Arc::new(tokio::sync::Mutex::new(w)));
        let started = SystemTime::now();
        let stop = CancellationToken::new();
        let st = AgentLoginPb {
            state: AgentLoginState::AGENT_LOGIN_STATE_WAITING.into(),
            started_at: MessageField::some(timestamp(started)),
            account: account.clone(),
            relogin,
            ..Default::default()
        };
        let pid = child.id().map(|p| p as i32);
        {
            let mut acc = self.acc();
            if waiting(&acc, name) {
                let st = acc.logins.get(name).map(|l| l.st.clone());
                drop(acc);
                kill_group(pid);
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
                return Ok(st);
            }
            acc.logins.insert(name.into(), AgentLogin { st: st.clone(), cancel: stop.clone(), stdin: stdin.clone() });
        }
        self.audit_log(AuditRecord {
            kind: "agent.login".into(),
            subject: "owner".into(),
            decision: "allow".into(),
            detail: name.into(),
            ..Default::default()
        });
        let found = Arc::new(tokio::sync::Notify::new());
        let outs = Arc::new(Mutex::new(Outputs {
            url: LoginUrl::new(found_url(self.m4_2.mu.clone(), name.into(), started, Some(found.clone()))),
            tail: LastLine::default(),
        }));
        // The address may come on either; the reason it failed is its last
        // line (of its stderr).
        let pump = |r: Option<Box<dyn tokio::io::AsyncRead + Send + Unpin>>, tail: bool, outs: Arc<Mutex<Outputs>>| async move {
            let Some(mut r) = r else { return };
            let mut b = [0u8; 4096];
            loop {
                match r.read(&mut b).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        let mut o = outs.lock().unwrap();
                        o.url.write(&b[..n]);
                        if tail {
                            o.tail.write(&b[..n]);
                        }
                    }
                }
            }
        };
        let out = pump(child.stdout.take().map(|r| Box::new(r) as _), false, outs.clone());
        let err = pump(child.stderr.take().map(|r| Box::new(r) as _), true, outs.clone());
        let n = self.clone();
        let name = name.to_string();
        let url_wait = ms(&LOGIN_URL_WAIT_MS);
        let timeout = ms(&LOGIN_TIMEOUT_MS);
        tokio::spawn(async move {
            let _hold: AccountHold = hold; // held until the sign-in ended
            let deadline = Instant::now() + timeout;
            let (mut no_url, mut cancelled, mut timed_out) = (false, false, false);
            let url_or_wait = async {
                tokio::select! {
                    _ = found.notified() => true,
                    _ = tokio::time::sleep(url_wait) => false,
                }
            };
            let pumps = async {
                tokio::join!(out, err);
            };
            tokio::pin!(pumps);
            let mut waited = Box::pin(child.wait());
            tokio::pin!(url_or_wait);
            let (mut url_known, mut read_all) = (false, false);
            let res = loop {
                tokio::select! {
                    r = &mut waited => break r,
                    _ = &mut pumps, if !read_all => read_all = true,
                    got = &mut url_or_wait, if !url_known => {
                        url_known = true;
                        if !got && n.acc().logins.get(&name).is_some_and(|l| l.st.url.is_empty()) {
                            no_url = true;
                            kill_group(pid);
                        }
                    }
                    _ = stop.cancelled(), if !cancelled && !no_url && !timed_out => {
                        cancelled = true;
                        kill_group(pid);
                    }
                    _ = tokio::time::sleep_until(deadline.into()), if !timed_out && !cancelled && !no_url => {
                        timed_out = true;
                        kill_group(pid);
                    }
                }
            };
            if !read_all {
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut pumps).await;
            }
            if let Some(w) = &stdin {
                let _ = w.lock().await.shutdown().await;
            }
            // What the agent says now decides, not how the command ended;
            // its models are the account's, asked again (工单 #112). An
            // account not the active one is asked alone (工单 #191).
            let (signed_in, active) = if account != n.active_account(&name) {
                let home2 = if home.is_empty() { n.account_home(&name, &account) } else { home.clone() };
                let prov = n.provider(&name);
                let p = prov.as_ref().and_then(|p| p.as_any().downcast_ref::<aide_provider::claude::Provider>());
                let signed_in = match p {
                    Some(p) => p.signed_in(&home2).await,
                    None => false,
                };
                n.note_account_sign_in(&name, &account, signed_in);
                (signed_in, false)
            } else {
                crate::checks::wait_checked(n.check_agents_on_purpose()).await;
                (n.mu.lock().unwrap().infos.get(&name).is_some_and(|i| i.logged_in), true)
            };
            let tail = outs.lock().unwrap().tail.text();
            let c = n.mu.lock().unwrap();
            let mut acc = n.acc();
            let mut st = AgentLoginPb {
                started_at: MessageField::some(timestamp(started)),
                ended_at: MessageField::some(timestamp(SystemTime::now())),
                account: account.clone(),
                relogin,
                ..Default::default()
            };
            if signed_in {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_SUCCEEDED.into();
                if relogin && active {
                    let (stale, gone) = n.relogin_models_locked(&c, &name, started);
                    st.models_stale = stale;
                    st.model_gone = gone;
                }
            } else if no_url {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_FAILED.into();
                st.detail = LOGIN_NO_URL.into();
            } else if cancelled {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_CANCELLED.into();
            } else if timed_out {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_TIMED_OUT.into();
            } else {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_FAILED.into();
                st.detail = tail;
                if st.detail.is_empty() {
                    st.detail = match res {
                        Ok(s) if !s.success() => exit_text(s),
                        Err(e) => e.to_string(),
                        _ => String::new(),
                    };
                }
            }
            if let Some(l) = acc.logins.get_mut(&name)
                && time_of(&l.st.started_at) == started
            {
                l.st = st;
                l.stdin = None;
            }
        });
        Ok(Some(st))
    }

    /// `reloginModelsLocked`: what a relogin of agent that began at since
    /// found of its models (工单 #238): stale when none were read since,
    /// else the machine's default model for it when they no longer offer
    /// it.
    pub(crate) fn relogin_models_locked(&self, c: &Core, agent: &str, since: SystemTime) -> (bool, String) {
        let mut models = Vec::new();
        if let Some(p) = self.provider(agent).filter(|p| p.scoped_models()) {
            for x in p.model_catalogs() {
                if x.state == "known" && x.observed_at.is_some_and(|t| t >= since) {
                    models = x.models;
                }
            }
        } else if let Some(i) = c.infos.get(agent)
            && !i.models_skipped
            && i.checked_at.is_some_and(|t| t >= since)
        {
            models = i.models.clone();
        }
        if models.is_empty() {
            return (true, String::new());
        }
        let want = c.defaults.get(agent).map(|d| d.model.clone()).unwrap_or_default();
        if want.is_empty() || models.iter().any(|m| m.id == want || m.resolved == want) {
            return (false, String::new());
        }
        (false, want)
    }

    /// `startACPLogin`: signs an ACP agent in from Aide (工单 #183): its
    /// server's authenticate, as `aide agent login antigravity` runs it;
    /// the address it prints goes to the owner's devices. It finishes in
    /// the browser and takes as long as the owner does, up to the login
    /// timeout; when it ends the agent is checked again.
    async fn start_acp_login(
        self: &Arc<Self>,
        name: &str,
        account: &str,
        cancel: bool,
        given: &str,
        relogin: bool,
    ) -> Result<Option<AgentLoginPb>> {
        {
            let acc = self.acc();
            if waiting(&acc, name) {
                let cur = &acc.logins[name];
                if !given.is_empty() {
                    return Err(reason(
                        ErrorCode::FailedPrecondition,
                        "login_no_code",
                        "this sign-in finishes in the browser: it takes no code",
                        &[],
                    ));
                }
                if cancel {
                    cur.cancel.cancel();
                }
                return Ok(Some(cur.st.clone()));
            }
            if cancel || !given.is_empty() {
                let st = acc.logins.get(name).map(|l| l.st.clone());
                if !given.is_empty() {
                    return Err(reason(
                        ErrorCode::FailedPrecondition,
                        "login_not_waiting",
                        format!("no sign-in of {name} is under way here"),
                        &[],
                    ));
                }
                return Ok(st);
            }
        }
        let installed = self.mu.lock().unwrap().infos.get(name).is_some_and(|i| i.available);
        let is_acp =
            self.provider(name).is_some_and(|p| p.as_any().downcast_ref::<aide_provider::acp::Provider>().is_some());
        if !is_acp || !installed {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "login_agent_missing",
                format!("{name} is not installed on this machine: install it first"),
                &[],
            ));
        }
        let (account, home, hold) = self.login_target(name, account)?;
        let env: Vec<String> = match (home.is_empty(), self.homed(name)) {
            (false, Some(h)) => vec![format!("{}={home}", h.home_var())],
            _ => Vec::new(),
        };
        let started = SystemTime::now();
        let stop = CancellationToken::new();
        let st = AgentLoginPb {
            state: AgentLoginState::AGENT_LOGIN_STATE_WAITING.into(),
            started_at: MessageField::some(timestamp(started)),
            no_code: true,
            account: account.clone(),
            relogin,
            ..Default::default()
        };
        {
            let mut acc = self.acc();
            if waiting(&acc, name) {
                return Ok(acc.logins.get(name).map(|l| l.st.clone()));
            }
            acc.logins.insert(name.into(), AgentLogin { st: st.clone(), cancel: stop.clone(), stdin: None });
        }
        self.audit_log(AuditRecord {
            kind: "agent.login".into(),
            subject: "owner".into(),
            decision: "allow".into(),
            detail: name.into(),
            ..Default::default()
        });
        let outs = Arc::new(Mutex::new(Outputs {
            url: LoginUrl::new(found_url(self.m4_2.mu.clone(), name.into(), started, None)),
            tail: LastLine::default(),
        }));
        let n = self.clone();
        let name = name.to_string();
        let timeout = ms(&LOGIN_TIMEOUT_MS);
        tokio::spawn(async move {
            let _hold: AccountHold = hold; // held until the sign-in ended
            let Some(p) = n.provider(&name) else { return };
            let Some(acp) = p.as_any().downcast_ref::<aide_provider::acp::Provider>() else { return };
            let mut w = SharedOut(outs.clone());
            let deadline = Instant::now() + timeout;
            let login = async {
                if relogin {
                    acp.relogin("oauth-personal", &mut w, &env, Some(deadline)).await
                } else {
                    acp.login("oauth-personal", &mut w, &env, Some(deadline)).await
                }
            };
            let (mut cancelled, mut timed_out) = (false, false);
            let res = tokio::select! {
                r = login => r,
                _ = stop.cancelled() => {
                    cancelled = true;
                    Err(aide_provider::Error::new("context canceled"))
                }
            };
            if let Err(e) = &res
                && !cancelled
                && (e.is_deadline() || Instant::now() >= deadline)
            {
                timed_out = true;
            }
            let (signed_in, active) = if account != n.active_account(&name) {
                // Another account's (工单 #191): its alone.
                let signed_in = res.is_ok();
                if signed_in {
                    n.saw_sign_in_kept(&account_key(&name, &account), true, "");
                    n.note_account_sign_in(&name, &account, true);
                }
                (signed_in, false)
            } else {
                if res.is_ok() {
                    // Its server took the sign-in: a fact, as a session's is.
                    n.session_signed_in(&name, &account, true, "");
                }
                crate::checks::wait_checked(n.check_agents_on_purpose()).await;
                (n.mu.lock().unwrap().infos.get(&name).is_some_and(|i| i.logged_in), true)
            };
            let tail = outs.lock().unwrap().tail.text();
            let c = n.mu.lock().unwrap();
            let mut acc = n.acc();
            let mut st = AgentLoginPb {
                started_at: MessageField::some(timestamp(started)),
                ended_at: MessageField::some(timestamp(SystemTime::now())),
                no_code: true,
                account: account.clone(),
                relogin,
                ..Default::default()
            };
            if res.is_ok() && signed_in {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_SUCCEEDED.into();
                if relogin && active {
                    let (stale, gone) = n.relogin_models_locked(&c, &name, started);
                    st.models_stale = stale;
                    st.model_gone = gone;
                }
            } else if cancelled {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_CANCELLED.into();
            } else if timed_out {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_TIMED_OUT.into();
            } else {
                st.state = AgentLoginState::AGENT_LOGIN_STATE_FAILED.into();
                if let Err(e) = &res {
                    st.detail = e.to_string();
                }
                if st.detail.is_empty() {
                    st.detail = tail;
                }
            }
            if let Some(l) = acc.logins.get_mut(&name)
                && time_of(&l.st.started_at) == started
            {
                l.st = st;
            }
        });
        Ok(Some(st))
    }
}

/// Go's `exec.ExitError` text: "exit status N" or "signal: …".
fn exit_text(s: std::process::ExitStatus) -> String {
    if let Some(c) = s.code() {
        return format!("exit status {c}");
    }
    #[cfg(unix)]
    if let Some(sig) = std::os::unix::process::ExitStatusExt::signal(&s) {
        return match sig {
            9 => "signal: killed".into(),
            15 => "signal: terminated".into(),
            n => format!("signal: {n}"),
        };
    }
    "exit status -1".into()
}

/// Ends a sign-in's process group.
fn kill_group(pid: Option<i32>) {
    #[cfg(unix)]
    if let Some(pid) = pid.filter(|p| *p > 0) {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_address() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let mut w = LoginUrl::new(move |u| g.lock().unwrap().push(u));
        w.write(b"Opening browser... If it does not open, visit: https://example.test/oauth/auth");
        assert!(got.lock().unwrap().is_empty(), "a line not ended may hold an address not printed whole");
        w.write(b"orize?code=x&state=y.\nPaste code here: ");
        assert_eq!(got.lock().unwrap().as_slice(), ["https://example.test/oauth/authorize?code=x&state=y"]);
    }

    #[test]
    fn last_line_masks_tokens() {
        let mut l = LastLine::default();
        l.write(b"first\nerror: token sk-ant-abcdefghijklmnopqrstuvwxyz0123 refused\n\n");
        assert_eq!(l.text(), "error: token … refused");
        let mut l = LastLine::default();
        l.write("x ".repeat(150).as_bytes());
        assert!(l.text().ends_with('…'));
        assert_eq!(l.text().chars().count(), 201);
    }
}
