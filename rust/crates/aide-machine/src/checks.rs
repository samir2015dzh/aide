//! `machine.go`'s checks of the coding agents and the machine's status.
//!
//! The coding agents are checked (installed, version, logged in: each CLI
//! is run) only when something needs to know: the app showing them, an
//! agent asking where it can work, a session about to start. Nothing
//! checks them in the background. A check is passive (aide-provider's
//! `Check`) unless the owner asks for it on purpose.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_proto::aide::machine::v1::{AgentStatus, ClaudeDesktop, MachineStatus, SelfUpdate, SignInSeen};
use aide_provider::{Check, Info, Problem, Provider};
use buffa::{EnumValue, MessageField};
use buffa_types::google::protobuf::Timestamp;
use tokio::sync::watch;

use crate::Machine;
use crate::defaults::with_offers;
use crate::machine::agent_names;

/// `AgentsFresh`: how long a check stands for agents asking where they can
/// work; past it, they wait for a new one.
pub const AGENTS_FRESH: Duration = Duration::from_secs(5 * 60);

/// `AgentsOnce`, as `check_agents`' max_age: check only if no check has
/// run yet.
pub const AGENTS_ONCE: Duration = Duration::MAX;

/// A check of the coding agents, done once it says true (Go's channel,
/// closed then).
pub type Checked = watch::Receiver<bool>;

/// A check already done.
fn done_now() -> Checked {
    watch::channel(true).1
}

/// Waits for a check to end.
pub async fn wait_checked(mut c: Checked) {
    let _ = c.wait_for(|d| *d).await;
}

/// A time as a protobuf Timestamp.
pub(crate) fn timestamp(t: SystemTime) -> Timestamp {
    let (seconds, nanos) = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos() as i32),
        Err(e) => {
            let d = e.duration();
            let (s, n) = (d.as_secs() as i64, d.subsec_nanos() as i32);
            if n == 0 { (-s, 0) } else { (-s - 1, 1_000_000_000 - n) }
        }
    };
    Timestamp { seconds, nanos, ..Default::default() }
}

/// `runtime.GOOS + "/" + runtime.GOARCH`.
pub(crate) fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        o => o,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        a => a,
    };
    format!("{os}/{arch}")
}

impl Machine {
    /// `discover`: what a check of the agent finds now. A check that starts
    /// the agent asks its plan usage too when the machine reads it. (The
    /// models an earlier check found, kept for a passive one, and the
    /// accounts' part come with M4.2.)
    pub(crate) async fn discover(&self, p: &dyn Provider, on_purpose: bool) -> Info {
        let mut c = Check::default();
        if on_purpose {
            c = c.on_purpose();
        }
        if self.cfg.claude_usage {
            c = c.ask_usage();
        }
        p.discover(c).await
    }

    /// `providerInfo`: what the last check found of a coding agent; one it
    /// found missing, or never checked, is checked again now, so a session
    /// with an agent installed since is not refused.
    pub(crate) async fn provider_info(&self, name: &str) -> Info {
        let (i, p) = {
            let c = self.mu.lock().unwrap();
            (c.infos.get(name).cloned(), self.cfg.providers.get(name).cloned())
        };
        let Some(p) = p.filter(|_| !i.as_ref().is_some_and(|i| i.available)) else {
            return i.unwrap_or_default();
        };
        let mut i = self.discover(p.as_ref(), false).await;
        i.checked_at = Some(SystemTime::now());
        // One check alone does not decide what shows (工单 #201).
        let i = self.steadied(name, name, i, false);
        let mut c = self.mu.lock().unwrap();
        let i = with_offers(&c, name, i);
        c.infos.insert(name.into(), i.clone());
        i
    }

    /// `CheckAgents`: a passive check of every coding agent, unless one is
    /// under way, or (!force) the last one ended within max_age; it is done
    /// when the coding agents are checked. Each agent shows in the status
    /// as soon as its own check ends.
    pub fn check_agents(self: &Arc<Self>, force: bool, max_age: Duration) -> Checked {
        self.check_agents_as(force, false, max_age)
    }

    /// `CheckAgentsOnPurpose`: the owner's Check Again: every coding agent
    /// checked now, and asked what only a running one tells (its models).
    pub fn check_agents_on_purpose(self: &Arc<Self>) -> Checked {
        self.check_agents_as(true, true, Duration::ZERO)
    }

    fn check_agents_as(self: &Arc<Self>, force: bool, on_purpose: bool, max_age: Duration) -> Checked {
        let mut c = self.mu.lock().unwrap();
        if let Some(under) = c.checking.clone() {
            if !on_purpose || c.checking_on {
                return under;
            }
            // A passive check under way does not ask what the owner asked
            // for: one on purpose follows it.
            let (tx, rx) = watch::channel(false);
            let n = self.clone();
            tokio::spawn(async move {
                wait_checked(under).await;
                wait_checked(n.check_agents_as(true, true, Duration::ZERO)).await;
                let _ = tx.send(true);
            });
            return rx;
        }
        if !force
            && let Some(at) = c.checked
            && at.elapsed().is_ok_and(|e| e < max_age)
        {
            return done_now();
        }
        let (tx, rx) = watch::channel(false);
        c.checking = Some(rx.clone());
        c.checking_on = on_purpose;
        let ps = self.cfg.providers.clone();
        c.pending = ps.keys().cloned().collect::<HashSet<_>>();
        drop(c);
        let n = self.clone();
        tokio::spawn(async move {
            let mut checks = tokio::task::JoinSet::new();
            for (name, p) in ps {
                let n = n.clone();
                checks.spawn(async move {
                    let (mut info, ck) = n.discover_as(&name, p.as_ref(), on_purpose).await;
                    info.checked_at = Some(SystemTime::now());
                    // One check alone does not decide what shows (工单 #201).
                    let info = n.steadied(&name, &ck.key, info, on_purpose);
                    let found = info.clone();
                    // The plugin, with DSH: its part of whether DSH is fully
                    // connected here (工单 #46, #49; M5.3).
                    let mut bridge = None;
                    if name == crate::defaults::DSH_AGENT
                        && info.available
                        && let Ok(home) = n.dsh_home()
                    {
                        bridge = Some(n.dsh_bridge_state(&home).await);
                    }
                    {
                        let mut c = n.mu.lock().unwrap();
                        // Ran under an account no longer active (工单 #191):
                        // not taken for the one active now, whose own check
                        // (the select's) says when it is done.
                        let current = n.still(&ck);
                        // Not removed or changed meanwhile.
                        if current && n.cfg.providers.get(&name).is_some_and(|q| Arc::ptr_eq(q, &p)) {
                            n.checked_offers(&mut c, &name, &info);
                            let i = with_offers(&c, &name, info);
                            c.infos.insert(name.clone(), i);
                            if name == crate::defaults::DSH_AGENT {
                                n.dsh.mu.lock().unwrap().bridge = bridge;
                            }
                        }
                        if current {
                            c.pending.remove(&name);
                        }
                    }
                    // Its release channel, once what it found shows (M4.2).
                    if n.read_release(&name, p.as_ref(), &found, on_purpose).await {
                        n.kick_status();
                    }
                });
            }
            while checks.join_next().await.is_some() {}
            let short = {
                let mut c = n.mu.lock().unwrap();
                // An agent could not start for want of processes: say so now.
                let short = c.infos.values().any(|i| i.problem == Problem::NoProcesses);
                c.checked = Some(SystemTime::now());
                c.checking = None;
                c.checking_on = false;
                short
            };
            let _ = tx.send(true);
            if short {
                n.refresh_health();
            }
        });
        rx
    }

    /// `Discover`: every coding agent checked now, and what it found.
    pub async fn discover_all(self: &Arc<Self>) -> std::collections::HashMap<String, Info> {
        wait_checked(self.check_agents(true, Duration::ZERO)).await;
        self.mu.lock().unwrap().infos.clone()
    }

    /// `Status`: the machine as its owner's screens show it. What later
    /// batches keep (sessions, accounts, usage, pauses, hidden agents,
    /// rooms, Her, the model catalog) joins it with them.
    pub fn status(self: &Arc<Self>) -> MachineStatus {
        self.fresh_health();
        let c = self.mu.lock().unwrap();
        let mut st = MachineStatus {
            name: c.machine_name.clone(),
            protocol_version: aide_peer::relayconn::PROTOCOL_VERSION,
            platform: platform(),
            paused: c.paused,
            version: aide_cli::VERSION.to_string(),
            ..Default::default()
        };
        let mut names = agent_names();
        names.push("fake".into());
        for name in names {
            // Claude Code and Codex are always listed; other agents when
            // found (working or not), when their app lacks the CLI, or
            // while their first check is under way.
            let found = c.infos.get(&name);
            let pending = c.pending.contains(&name);
            let listed = match found {
                Some(i) => i.available || i.problem != Problem::NotFound || name == "claude" || name == "codex",
                None => pending,
            };
            if !listed {
                continue;
            }
            let i = found.cloned().unwrap_or_default();
            let mut a = AgentStatus {
                name: name.clone(),
                available: i.available,
                version: i.version.clone(),
                logged_in: i.logged_in,
                login_unconfirmed: i.login_unconfirmed,
                detail: i.detail.clone(),
                checking: pending,
                problem: EnumValue::from(i.problem.code()),
                binary: i.binary.clone(),
                source: "builtin".into(),
                signed_in_as: i.signed_in_as.clone(),
                ..Default::default()
            };
            self.agent_models(&c, &mut a, &i);
            // M2.6: what the owner said of it.
            a.hidden = self.is_hidden(&name);
            let (pause, resumed) = self.pause_of(&name);
            a.pause = pause.map(MessageField::some).unwrap_or_default();
            a.auto_resumed_at = resumed.map(MessageField::some).unwrap_or_default();
            (a.category, a.client_name) = self.category_and_client_name(&name);
            a.last_failure = crate::agentsteady::check_failure_locked(&c, &name).into();
            if let Some(at) = i.checked_at {
                a.checked_at = MessageField::some(timestamp(at));
            }
            if let Some(s) = &i.sign_in_seen {
                a.sign_in_seen = MessageField::some(SignInSeen {
                    signed_in: s.signed_in,
                    at: s.at.map(timestamp).map(MessageField::some).unwrap_or_default(),
                    why: s.why.clone(),
                    ..Default::default()
                });
            }
            self.m4_2_agent_status(&c, &mut a, &name, &i); // M4.2
            if name == "claude" && found.is_some() {
                a.desktop = MessageField::some(ClaudeDesktop {
                    installed: i.desktop_installed,
                    signed_in: i.desktop_signed_in,
                    ..Default::default()
                });
            }
            if name == crate::defaults::DSH_AGENT
                && let Some(b) = &self.dsh.mu.lock().unwrap().bridge
            {
                a.dsh_bridge = MessageField::some(b.clone()); // M5.3
            }
            st.agents.push(a);
        }
        st.problems = c.health.clone();
        let kicks = self.m4_2_kicks(&c); // M4.2
        drop(c);
        self.m4_1_status(&mut st); // M4.1
        self.m4_2_status(&mut st, kicks); // M4.2
        st.her = MessageField::some(self.her_status()); // M3.7
        st.rooms = self.rooms_in_status(); // M3.1
        st.room_outbox = self.room_outbox_in_status();
        st.self_update = MessageField::some(match &self.cfg.updater {
            Some(u) => u.status(),
            None => SelfUpdate { unsupported: "manual".into(), ..Default::default() },
        });
        st
    }
}
