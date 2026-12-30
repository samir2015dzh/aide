//! An ACP agent's sign-in, by its own authentication
//! handshake alone: no session is created and the model is never prompted.
//! The server's login instructions go to the terminal; credentials stay
//! with the agent. Normal sessions never start this flow.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use super::session::{Conn, InitResult, StopOnDrop, has_cap};
use super::{Provider, lock};
use crate::{Decision, Error, Gate, Proc};

/// `ErrNoLogout`: the agent's server offers no ACP logout, so Aide cannot
/// sign it out to sign it in afresh (工单 #238).
pub const NO_LOGOUT: &str =
    "its ACP server offers no sign-out (ACP logout): update it, or sign it out by hand, then sign in again";

impl Provider {
    /// `Login`: runs only the ACP authentication handshake with method,
    /// what the server prints going to output as it prints it (a sign-in
    /// link while authenticate waits). env is added to its environment
    /// last: the folder of the account it signs in to, when not the one in
    /// use (工单 #191); the server writes its sign-in there itself. Past
    /// deadline it gives up ("context deadline exceeded").
    pub async fn login(
        &self,
        method: &str,
        output: &mut (dyn Write + Send),
        env: &[String],
        deadline: Option<Instant>,
    ) -> Result<(), Error> {
        self.sign_in(method, false, output, env, expired(deadline)).await
    }

    /// `Login` until stop (Go's ctx cancelled): it gives up then, the
    /// server stopped before it answers.
    pub async fn login_until(
        &self,
        method: &str,
        output: &mut (dyn Write + Send),
        stop: impl Future<Output = ()> + Send,
    ) -> Result<(), Error> {
        let canceled = async {
            stop.await;
            "context canceled"
        };
        self.sign_in(method, false, output, &[], canceled).await
    }

    /// `Relogin`: Login after signing the agent out with ACP's logout (工单
    /// #238: switching the account it runs with), which takes its server's
    /// own credentials away; then, signed in, the models the account offers
    /// are read from a session opened in an empty folder on the same process
    /// (never prompted), whose records are taken out of the server's folder
    /// again once it stopped, as its /usage's are.
    pub async fn relogin(
        &self,
        method: &str,
        output: &mut (dyn Write + Send),
        env: &[String],
        deadline: Option<Instant>,
    ) -> Result<(), Error> {
        self.sign_in(method, true, output, env, expired(deadline)).await
    }

    /// Login, or Relogin, until deadline or stop, whichever is first: the
    /// server is stopped before either answers.
    pub async fn login_or_relogin(
        &self,
        method: &str,
        relogin: bool,
        output: &mut (dyn Write + Send),
        env: &[String],
        deadline: Instant,
        stop: impl Future<Output = ()> + Send,
    ) -> Result<(), Error> {
        let given_up = async {
            tokio::select! {
                why = expired(Some(deadline)) => why,
                _ = stop => "context canceled",
            }
        };
        self.sign_in(method, relogin, output, env, given_up).await
    }

    async fn sign_in(
        &self,
        method: &str,
        relogin: bool,
        output: &mut (dyn Write + Send),
        extra: &[String],
        given_up: impl Future<Output = &'static str> + Send,
    ) -> Result<(), Error> {
        let (bin, pre, mut env) = self.command();
        env.extend(extra.iter().cloned());
        if bin.is_empty() {
            return Err(Error::new(format!(
                "{} not found; install it from Aide's Connect page (Antigravity › Install Antigravity ACP Server), or by hand from the official archive (see docs/antigravity.md)",
                self.agent.command
            )));
        }
        let mut all = self.probe_env();
        all.extend(self.agent.env.iter().cloned()); // as its sessions have it
        all.extend(env);
        let proc = Proc::start(&bin, &self.args(&bin, &pre), "", Some(&all))?;
        // The session the models were read from, for its records to go.
        let session_id = Arc::new(Mutex::new(String::new()));
        let mut cleanup = Cleanup { stop: StopOnDrop(Some(proc.clone())), env: all.clone(), id: session_id.clone() };
        let gate = Gate::new(|_| Decision::deny("login only"));
        let (conn, mut events) = Conn::open(self.agent.name.clone(), proc.clone(), Some(gate));
        tokio::spawn(async move { while events.recv().await.is_some() {} });
        let key = super::models::model_context(&bin, &all);
        let work = self.authenticate(&conn, method, relogin, &key, &session_id);
        tokio::pin!(work);
        // Proc keeps a bounded stderr tail: new text is forwarded so a
        // browser-login URL is visible while authenticate waits.
        let mut previous = String::new();
        let mut print = |output: &mut (dyn Write + Send)| {
            let current = proc.stderr_tail();
            if current == previous {
                return;
            }
            let delta = match current.strip_prefix(&previous) {
                Some(d) => d.to_string(),
                None => {
                    // The bounded ring wrapped: the longest suffix of previous
                    // that prefixes current is not new.
                    let max = previous.len().min(current.len());
                    let overlap = (1..=max)
                        .rev()
                        .find(|n| {
                            previous.is_char_boundary(previous.len() - n)
                                && current.starts_with(&previous[previous.len() - n..])
                        })
                        .unwrap_or(0);
                    current[overlap..].to_string()
                }
            };
            let _ = output.write_all(delta.as_bytes());
            let _ = output.flush();
            previous = current;
        };
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        tokio::pin!(given_up);
        let r = loop {
            tokio::select! {
                r = &mut work => {
                    print(output);
                    break r;
                }
                _ = tick.tick() => print(output),
                why = &mut given_up => break Err(Error::new(why)),
            }
        };
        cleanup.finish().await;
        r
    }

    async fn authenticate(
        &self,
        conn: &Conn,
        method: &str,
        relogin: bool,
        key: &str,
        session_id: &Mutex<String>,
    ) -> Result<(), Error> {
        let params = json!({"protocolVersion": 1,
            "clientInfo": {"name": self.client_name(), "version": "0.1.0"}, "clientCapabilities": {}});
        let res = conn.call("initialize", params).await.map_err(|e| e.error())?;
        let init: InitResult = serde_json::from_slice(&res).map_err(|e| Error::new(e.to_string()))?;
        if init.auth_method(&[method.to_string()]).is_none() {
            let offered: Vec<&str> = init.auth_methods.iter().map(|m| m.id.as_str()).collect();
            return Err(Error::new(format!(
                "authentication method {} not offered (available: {})",
                super::go_quote(method),
                offered.join(", ")
            )));
        }
        if relogin {
            if !has_cap(&init.agent_capabilities.auth.logout) {
                return Err(Error::new(NO_LOGOUT));
            }
            conn.call("logout", json!({})).await.map_err(|e| e.error())?;
        }
        conn.call("authenticate", json!({"methodId": method})).await.map_err(|e| e.error())?;
        if relogin {
            let id = self.read_models(conn, key).await;
            *lock(session_id) = id;
        }
        Ok(())
    }

    /// `readModels`: what the account signed in on conn offers, from a new
    /// session's model option in an empty folder (工单 #238), into the
    /// catalog under key; it answers the session's id, for its records to
    /// be taken out.
    async fn read_models(&self, conn: &Conn, key: &str) -> String {
        let Ok(dir) = tempfile::Builder::new().prefix("aide-acp-models-").tempdir() else { return String::new() };
        let Ok(res) = conn.call("session/new", json!({"cwd": dir.path().to_string_lossy(), "mcpServers": []})).await
        else {
            return String::new();
        };
        self.catalogs.observe(key, "isolated", "acp_session", &res, true);
        super::session::session_id_of(&res)
    }
}

/// Resolves past deadline, with why.
async fn expired(deadline: Option<Instant>) -> &'static str {
    match deadline {
        Some(d) => tokio::time::sleep_until(d.into()).await,
        None => std::future::pending().await,
    }
    "context deadline exceeded"
}

/// What a login leaves behind: its process stopped, and the session its
/// models were read from taken out of the server's folder; also when the
/// login is given up.
struct Cleanup {
    stop: StopOnDrop,
    env: Vec<String>,
    id: Arc<Mutex<String>>,
}

impl Cleanup {
    async fn finish(&mut self) {
        if let Some(p) = self.stop.0.take() {
            p.stop(Duration::from_secs(1)).await;
        }
        super::agyusage::forget_acp_session(&self.env, &lock(&self.id));
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.stop.0.is_some() {
            // Given up: once its process is gone (StopOnDrop's stop).
            let (env, id) = (self.env.clone(), lock(&self.id).clone());
            if let (Some(p), Ok(h)) = (self.stop.0.take(), tokio::runtime::Handle::try_current()) {
                h.spawn(async move {
                    p.stop(Duration::from_secs(1)).await;
                    super::agyusage::forget_acp_session(&env, &id);
                });
            }
        }
    }
}
