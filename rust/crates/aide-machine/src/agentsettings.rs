//! What the owner says of each coding agent here (M2.6, the machine's
//! side): pausedagents.go, hiddenagents.go, agentcategory.go and
//! agentclient.go.
//!
//! - Paused agents (SetAgentPaused): the owner's way to rest an agent on
//!   this machine without removing it, typically while its plan's usage is
//!   used up. While paused no new session starts with it here; its sessions
//!   under way run on, and its settings and history stay. It resumes when
//!   the owner says, or by itself at resume_at when the owner chose that (a
//!   usage reset the machine read); a resume by itself is kept, for the
//!   apps to show.
//! - Hidden agents (SetAgentHidden): the owner's say over a listing they
//!   don't trust, such as an agent they uninstalled that something left
//!   behind still answers for. Hiding takes the entry out of the apps'
//!   lists and grants or takes away nothing: the checks go on, and a
//!   session can still start with it. A routine check never shows it
//!   again; the owner's rescan does, when the agent then runs where it did
//!   not when it was hidden, or is found elsewhere, as an agent installed
//!   again would be.
//! - The kind the owner filed an agent as (SetAgentCategory, 工单 #52,
//!   #93): kept here, with the agent, so every screen of the owner's reads
//!   the same say from its status. Unset, the screens tell it from what it
//!   is.
//! - The name Aide gives an agent for itself (SetAgentClientName, 工单
//!   #187), when the owner set one: Antigravity's server offers its models
//!   other than Gemini only to the clients it lists by name, T3 Code among
//!   them, and the owner may have Aide connect to it as T3 Code, as T3 Code
//!   itself does. Off unless set; kept here, with the agent, and shown in
//!   its status.
//!
//! Go keeps these under `Machine.mu`; here they have a lock of their own,
//! taken after `mu` where both are (the status), never the other way.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::pb::{SetAgentCategory, SetAgentClientName, SetAgentHidden, SetAgentPaused};
use aide_proto::aide::machine::v1::AgentPause;
use aide_provider::Info;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use serde::{Deserialize, Serialize};

use crate::checks::timestamp;
use crate::machine::Machine;
use crate::{Result, plain};

pub(crate) const K_PAUSED_AGENTS: &str = "paused_agents";
pub(crate) const K_AGENTS_RESUMED: &str = "agents_resumed";
pub(crate) const K_HIDDEN_AGENTS: &str = "hidden_agents";
pub(crate) const K_AGENT_CATEGORIES: &str = "agent_categories";
pub(crate) const K_AGENT_CLIENT_NAMES: &str = "agent_client_names";

/// `pausedAgent`: an agent the owner paused here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PausedAgent {
    pub(crate) since: SystemTime,
    pub(crate) resume_at: Option<SystemTime>,
}

/// `hiddenAgent`: what was seen of an agent when the owner hid it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HiddenAgent {
    pub(crate) binary: String,
    pub(crate) available: bool,
    pub(crate) at: SystemTime,
}

/// The JSON of a `pausedAgent`, as Go writes it (`resume_at` omitted when
/// zero).
#[derive(Serialize, Deserialize, Default)]
struct PausedJson {
    #[serde(default)]
    since: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    resume_at: String,
}

/// The JSON of a `hiddenAgent`.
#[derive(Serialize, Deserialize, Default)]
struct HiddenJson {
    #[serde(default)]
    binary: String,
    #[serde(default)]
    available: bool,
    #[serde(default)]
    at: String,
}

/// A time Go wrote, its zero (year 1) read as none.
fn go_time(s: &str) -> Option<SystemTime> {
    if s.is_empty() || s.starts_with("0001-01-01") {
        return None;
    }
    crate::parse_go_time(s)
}

/// What the owner said of the agents here.
#[derive(Default)]
pub(crate) struct State {
    mu: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// `pausedAgents`.
    paused: BTreeMap<String, PausedAgent>,
    /// `resumed`: when each last resumed by itself.
    resumed: BTreeMap<String, SystemTime>,
    /// `resumeTimers`.
    timers: HashMap<String, tokio::task::AbortHandle>,
    /// `hidden`.
    hidden: BTreeMap<String, HiddenAgent>,
    /// `categories`.
    categories: BTreeMap<String, String>,
    /// `clientNames`.
    client_names: BTreeMap<String, String>,
}

impl Inner {
    fn stop_resume(&mut self, name: &str) {
        if let Some(t) = self.timers.remove(name) {
            t.abort();
        }
    }
}

/// `showsAgain`: after the owner's rescan, an agent hidden as h is shown
/// again when it now runs (i.available) and either did not when hidden, or
/// runs a program other than the one it ran then.
pub(crate) fn shows_again(h: &HiddenAgent, i: &Info) -> bool {
    i.available && (!h.available || (!i.binary.is_empty() && i.binary != h.binary))
}

/// The agent's provider, when it takes another name for Aide
/// (`clientNamer`: acp.Provider.SetClientName).
fn client_namer(p: &dyn aide_provider::Provider) -> Option<&aide_provider::acp::Provider> {
    p.as_any().downcast_ref::<aide_provider::acp::Provider>()
}

impl Machine {
    /// `loadHiddenAgents`, `loadPausedAgents`, `loadAgentCategories` and
    /// `loadAgentClientNames`: what the store keeps of them. The resumes by
    /// themselves are armed once the machine is shared
    /// (`arm_paused_resumes`).
    pub(crate) fn load_agent_settings(&self) {
        let get = |k: &str| self.st.get(k).ok().flatten();
        let mut g = self.agent_settings.mu.lock().unwrap();
        for (_, t) in g.timers.drain() {
            t.abort();
        }
        g.hidden = get(K_HIDDEN_AGENTS)
            .and_then(|b| serde_json::from_slice::<BTreeMap<String, HiddenJson>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|(k, h)| {
                let at = go_time(&h.at).unwrap_or(SystemTime::UNIX_EPOCH);
                (k, HiddenAgent { binary: h.binary, available: h.available, at })
            })
            .collect();
        g.paused = get(K_PAUSED_AGENTS)
            .and_then(|b| serde_json::from_slice::<BTreeMap<String, PausedJson>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|(k, p)| {
                let since = go_time(&p.since).unwrap_or(SystemTime::UNIX_EPOCH);
                (k, PausedAgent { since, resume_at: go_time(&p.resume_at) })
            })
            .collect();
        g.resumed = get(K_AGENTS_RESUMED)
            .and_then(|b| serde_json::from_slice::<BTreeMap<String, String>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, t)| go_time(&t).map(|t| (k, t)))
            .collect();
        g.categories = get(K_AGENT_CATEGORIES).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        g.client_names = get(K_AGENT_CLIENT_NAMES).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let names = g.client_names.clone();
        drop(g);
        for (agent, name) in names {
            if let Some(c) = self.provider(&agent).and_then(client_namer)
                && let Err(e) = c.set_client_name(&name)
            {
                self.warn(
                    "a client name kept for an agent is not one it takes",
                    &[("agent", agent.clone()), ("err", e.to_string())],
                );
            }
        }
        self.arm_paused_resumes();
    }

    /// `armResumeLocked` for each paused agent: one paused until a time
    /// resumes by itself then (at once when that time has passed, as after
    /// the machine was off). Only once the machine is shared, in a runtime.
    pub(crate) fn arm_paused_resumes(&self) {
        let mut g = self.agent_settings.mu.lock().unwrap();
        let ps: Vec<(String, PausedAgent)> = g.paused.iter().map(|(k, v)| (k.clone(), *v)).collect();
        for (name, p) in ps {
            self.arm_resume(&mut g, &name, p);
        }
    }

    /// `armResumeLocked`.
    fn arm_resume(&self, g: &mut Inner, name: &str, p: PausedAgent) {
        let Some(at) = p.resume_at else { return };
        let (Some(n), Ok(rt)) = (self.sessions.machine(), tokio::runtime::Handle::try_current()) else {
            return; // not shared yet: armed by arm_paused_resumes
        };
        g.stop_resume(name);
        let n = Arc::downgrade(&n);
        let name2 = name.to_string();
        let wait = at.duration_since(SystemTime::now()).unwrap_or(Duration::ZERO);
        let t = rt.spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(n) = n.upgrade() {
                n.resume_by_itself(&name2, at);
            }
        });
        g.timers.insert(name.to_string(), t.abort_handle());
    }

    /// `savePausedAgentsLocked`: the paused agents and the last resumes by
    /// themselves kept.
    fn save_paused_agents(&self, g: &Inner) -> Result<()> {
        let ps: BTreeMap<&String, PausedJson> = g
            .paused
            .iter()
            .map(|(k, p)| {
                let resume_at = p.resume_at.map(crate::go_time_json).unwrap_or_default();
                (k, PausedJson { since: crate::go_time_json(p.since), resume_at })
            })
            .collect();
        self.st.set(K_PAUSED_AGENTS, &serde_json::to_vec(&ps).map_err(|e| plain(e.to_string()))?)?;
        let rs: BTreeMap<&String, String> = g.resumed.iter().map(|(k, t)| (k, crate::go_time_json(*t))).collect();
        self.st.set(K_AGENTS_RESUMED, &serde_json::to_vec(&rs).map_err(|e| plain(e.to_string()))?)
    }

    /// `setAgentPaused`: pauses a coding agent the machine knows, or
    /// resumes it.
    pub(crate) fn set_agent_paused(&self, c: &SetAgentPaused) -> Result<()> {
        if c.agent.is_empty() || self.provider(&c.agent).is_none() {
            return Err(plain("no such coding agent"));
        }
        let mut g = self.agent_settings.mu.lock().unwrap();
        g.stop_resume(&c.agent);
        if !c.paused {
            g.paused.remove(&c.agent);
            return self.save_paused_agents(&g);
        }
        let since = SystemTime::now();
        let mut p = PausedAgent { since, resume_at: None };
        if c.resume_at.is_set() {
            let at = crate::rooms::time_of(&c.resume_at);
            if at <= since {
                return Err(plain("it would resume before it is paused: resume_at must be in the future"));
            }
            p.resume_at = Some(at);
        }
        g.paused.insert(c.agent.clone(), p);
        self.arm_resume(&mut g, &c.agent, p);
        self.save_paused_agents(&g)
    }

    /// `resumeByItself`: resumes an agent whose pause, until at, has come
    /// to its end, unless the owner paused it again since.
    pub(crate) fn resume_by_itself(&self, name: &str, at: SystemTime) {
        let mut g = self.agent_settings.mu.lock().unwrap();
        self.resume_locked(&mut g, name, at);
    }

    /// `resumeLocked`.
    fn resume_locked(&self, g: &mut Inner, name: &str, at: SystemTime) {
        match g.paused.get(name) {
            Some(p) if p.resume_at == Some(at) => {}
            _ => return,
        }
        g.paused.remove(name);
        g.stop_resume(name);
        g.resumed.insert(name.to_string(), SystemTime::now());
        if let Err(e) = self.save_paused_agents(g) {
            self.warn("keeping the paused coding agents", &[("err", crate::go_text(&e))]);
        }
        self.info(
            "coding agent resumed by itself",
            &[("agent", name.to_string()), ("paused_until", crate::go_time_json(at))],
        );
    }

    /// `pausedLocked`: an agent's pause, ended first when its time has come
    /// by the wall clock: its timer runs on the monotonic clock, which
    /// stands still while the computer sleeps, and fires late by that long
    /// (工单 #239 M-01).
    fn paused_locked(&self, g: &mut Inner, name: &str) -> Option<PausedAgent> {
        let p = *g.paused.get(name)?;
        if let Some(at) = p.resume_at
            && SystemTime::now() >= at
        {
            self.resume_locked(g, name, at);
            return None;
        }
        Some(p)
    }

    /// `stopResumeTimers`: the resumes by themselves stopped: the machine
    /// closes.
    pub(crate) fn stop_resume_timers(&self) {
        let mut g = self.agent_settings.mu.lock().unwrap();
        for (_, t) in g.timers.drain() {
            t.abort();
        }
    }

    /// `pauseOfLocked`: an agent's pause as its status says it, and when it
    /// last resumed by itself.
    pub(crate) fn pause_of(&self, name: &str) -> (Option<AgentPause>, Option<Timestamp>) {
        let mut g = self.agent_settings.mu.lock().unwrap();
        let p = self.paused_locked(&mut g, name); // first: it may resume now
        let resumed = g.resumed.get(name).map(|t| timestamp(*t));
        let p = p.map(|p| AgentPause {
            since: MessageField::some(timestamp(p.since)),
            resume_at: p.resume_at.map(|t| MessageField::some(timestamp(t))).unwrap_or_default(),
            ..Default::default()
        });
        (p, resumed)
    }

    /// `agentPaused`: whether no new session may start with the agent
    /// here, and until when, if it resumes by itself.
    pub(crate) fn agent_paused(&self, name: &str) -> (bool, Option<SystemTime>) {
        let mut g = self.agent_settings.mu.lock().unwrap();
        match self.paused_locked(&mut g, name) {
            Some(p) => (true, p.resume_at),
            None => (false, None),
        }
    }

    /// `saveHiddenAgentsLocked`.
    fn save_hidden_agents(&self, g: &Inner) -> Result<()> {
        let hs: BTreeMap<&String, HiddenJson> = g
            .hidden
            .iter()
            .map(|(k, h)| {
                (k, HiddenJson { binary: h.binary.clone(), available: h.available, at: crate::go_time_json(h.at) })
            })
            .collect();
        self.st.set(K_HIDDEN_AGENTS, &serde_json::to_vec(&hs).map_err(|e| plain(e.to_string()))?)
    }

    /// `setAgentHidden`: hides a coding agent the machine knows, or shows
    /// it again.
    pub(crate) fn set_agent_hidden(&self, c: &SetAgentHidden) -> Result<()> {
        if c.agent.is_empty() || self.provider(&c.agent).is_none() {
            return Err(plain("no such coding agent"));
        }
        let i = self.mu.lock().unwrap().infos.get(&c.agent).cloned().unwrap_or_default();
        let mut g = self.agent_settings.mu.lock().unwrap();
        if c.hidden {
            g.hidden.insert(
                c.agent.clone(),
                HiddenAgent { binary: i.binary, available: i.available, at: SystemTime::now() },
            );
        } else {
            g.hidden.remove(&c.agent);
        }
        self.save_hidden_agents(&g)
    }

    /// `isHiddenLocked`: the owner hid the agent.
    pub(crate) fn is_hidden(&self, name: &str) -> bool {
        self.agent_settings.mu.lock().unwrap().hidden.contains_key(name)
    }

    /// `rescanHidden`: follows the owner's rescan (Check Again, with
    /// rescan_hidden): each hidden agent that shows again by `shows_again`
    /// is listed once more.
    pub(crate) fn rescan_hidden(&self) {
        let infos = self.mu.lock().unwrap().infos.clone();
        let mut g = self.agent_settings.mu.lock().unwrap();
        let before = g.hidden.len();
        g.hidden.retain(|name, h| !infos.get(name).is_some_and(|i| shows_again(h, i)));
        if g.hidden.len() != before
            && let Err(e) = self.save_hidden_agents(&g)
        {
            self.warn("keeping the hidden coding agents", &[("err", crate::go_text(&e))]);
        }
    }

    /// `setAgentCategory`: files a coding agent the machine knows as a
    /// kind, or back to told from what it is ("").
    pub(crate) fn set_agent_category(&self, c: &SetAgentCategory) -> Result<()> {
        if !matches!(c.category.as_str(), "" | "local" | "personal") {
            return Err(plain("a kind is local, personal or none"));
        }
        if c.agent.is_empty() || self.provider(&c.agent).is_none() {
            return Err(plain("no such coding agent"));
        }
        let mut g = self.agent_settings.mu.lock().unwrap();
        if c.category.is_empty() {
            g.categories.remove(&c.agent);
        } else {
            g.categories.insert(c.agent.clone(), c.category.clone());
        }
        let b = serde_json::to_vec(&g.categories).map_err(|e| plain(e.to_string()))?;
        self.st.set(K_AGENT_CATEGORIES, &b)
    }

    /// `setAgentClientName`: sets the name Aide gives a coding agent from
    /// its next process on ("" Aide's own), and checks it again: what it
    /// offers can change with the name.
    pub(crate) fn set_agent_client_name(&self, c: &SetAgentClientName) -> Result<()> {
        let Some(cn) = self.provider(&c.agent).and_then(client_namer).filter(|_| !c.agent.is_empty()) else {
            return Err(plain("no coding agent here that takes another client name"));
        };
        cn.set_client_name(&c.client_name).map_err(|e| plain(e.to_string()))?;
        let b = {
            let mut g = self.agent_settings.mu.lock().unwrap();
            if c.client_name.is_empty() {
                g.client_names.remove(&c.agent);
            } else {
                g.client_names.insert(c.agent.clone(), c.client_name.clone());
            }
            serde_json::to_vec(&g.client_names).map_err(|e| plain(e.to_string()))?
        };
        self.st.set(K_AGENT_CLIENT_NAMES, &b)?;
        self.recheck(&c.agent);
        self.kick_status();
        Ok(())
    }

    /// The kind and the client name the owner gave an agent, as its status
    /// says them.
    pub(crate) fn category_and_client_name(&self, name: &str) -> (String, String) {
        let g = self.agent_settings.mu.lock().unwrap();
        (g.categories.get(name).cloned().unwrap_or_default(), g.client_names.get(name).cloned().unwrap_or_default())
    }

    /// `recheck` (customagents.go): the agent checked again now, in the
    /// background; what the last check found is forgotten meanwhile. (The
    /// accounts' check that it still ran under the active one comes with
    /// M4.2.)
    pub(crate) fn recheck(&self, name: &str) {
        let Some(p) = self.cfg.providers.get(name).cloned() else { return };
        {
            let mut c = self.mu.lock().unwrap();
            c.infos.remove(name);
            c.pending.insert(name.to_string());
        }
        let (Some(n), Ok(rt)) = (self.sessions.machine(), tokio::runtime::Handle::try_current()) else {
            return;
        };
        let name = name.to_string();
        rt.spawn(async move {
            let mut info = n.discover(p.as_ref(), false).await;
            info.checked_at = Some(SystemTime::now()); // a check like any other: not "never checked"
            let mut c = n.mu.lock().unwrap();
            if n.cfg.providers.get(&name).is_some_and(|q| Arc::ptr_eq(q, &p)) {
                let i = crate::defaults::with_offers(&c, &name, info);
                c.infos.insert(name.clone(), i);
            }
            c.pending.remove(&name);
        });
    }
}
