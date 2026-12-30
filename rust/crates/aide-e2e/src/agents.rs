//! The owner's computer with stand-ins for the coding agents people have,
//! and what the app and an agent see of them.

use std::time::Duration;

use aide_proto::aide::identity::v1 as iv1;
use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind as EventKind;
use serde_json::Value;

use crate::program::{Out, bin_dir, program};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{OwnerMac, SessionJson, Setup};

/// The scripted agent `name`: fakeacp, fakeclaude or fakecodex.
#[track_caller]
pub fn fake(t: &T, name: &str) -> String {
    program(&bin_dir(t), name)
}

/// A folder of its own with a Codex of that version, signed in with ChatGPT:
/// a script that has fakecodex do the work, with env ("NAME=value …", as sh
/// reads it) added to its environment. Its path, and the folder's.
#[track_caller]
pub fn codex(t: &T, version: &str, env: impl Fn(&str) -> String) -> (String, String) {
    let dir = t.temp_dir();
    let bin = join(&[&dir, "codex"]);
    let script = format!(
        r#"#!/bin/sh
case "$1" in
--version) echo "codex-cli {version}";;
login) echo "Logged in using ChatGPT";;
*) {} exec {} "$@";;
esac
"#,
        env(&dir),
        fake(t, "fakecodex")
    );
    write_script(t, &bin, &script);
    (bin, dir)
}

/// `codex` with its threads kept in a folder; its path, and that folder's.
#[track_caller]
pub fn codex_with_threads(t: &T, version: &str) -> (String, String) {
    let threads = t.temp_dir();
    (codex(t, version, |_| format!("FAKE_CODEX_THREADS={threads}")).0, threads)
}

/// A new folder where fakeclaude finds itself signed in (FAKE_CLAUDE_DIR).
#[track_caller]
pub fn claude_dir(t: &T) -> String {
    let dir = t.temp_dir();
    write(t, &join(&[&dir, "signed-in"]), "");
    dir
}

/// A new home of Gemini's (GEMINI_HOME) whose Antigravity is signed in.
#[track_caller]
pub fn antigravity_home(t: &T) -> String {
    let home = t.temp_dir();
    write(t, &join(&[&home, "antigravity-acp", "settings.json"]), r#"{"auth":{"type":"oauth-personal"}}"#);
    home
}

/// The folder named name somewhere under root.
pub fn find_dir(root: &str, name: &str) -> Option<String> {
    let mut left = vec![std::path::PathBuf::from(root)];
    while let Some(dir) = left.pop() {
        // What goes away as it is read holds nothing.
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for e in entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            if e.file_name() == name {
                return e.path().into_os_string().into_string().ok();
            }
            left.push(e.path());
        }
    }
    None
}

/// What the user and the agent said in events: "user: …; agent: …".
pub fn talk(events: &[sv1::SessionEvent]) -> String {
    let said = events.iter().filter_map(|e| match &e.kind {
        Some(EventKind::UserMessage(m)) => Some(format!("user: {}", m.text)),
        Some(EventKind::AgentMessage(m)) => Some(format!("agent: {}", m.text)),
        _ => None,
    });
    said.collect::<Vec<_>>().join("; ")
}

impl OwnerMac {
    /// One whose aided has env, and whose agent may use these coding agents.
    #[track_caller]
    pub fn with_agents<E: AsRef<str>>(t: &T, env: &[E], agents: &[&str]) -> OwnerMac {
        let grant = lv1::GrantSpec { agents: strings(agents), ..Default::default() };
        OwnerMac::with(t, Setup { env: strings(env), grant: Some(grant), ..Setup::default() })
    }

    /// A coding agent of this computer as the app lists it now; an empty
    /// one while it lists none.
    pub fn agent(&self, name: &str) -> mv1::AgentStatus {
        self.agent_on(&self.machine_id, name)
    }

    /// `agent`, of another machine.
    pub fn agent_on(&self, machine_id: &str, name: &str) -> mv1::AgentStatus {
        let machine = self.machines().unwrap_or_default().into_iter().find(|m| m.machine_id == machine_id);
        let status = machine.and_then(|m| m.status.into_option()).unwrap_or_default();
        status.agents.into_iter().find(|a| a.name == name).unwrap_or_default()
    }

    /// Waits until the app lists the agent as ok wants it; it, then.
    #[track_caller]
    pub fn wait_agent(
        &self,
        within: Duration,
        what: &str,
        name: &str,
        mut ok: impl FnMut(&mv1::AgentStatus) -> bool,
    ) -> mv1::AgentStatus {
        let mut a = mv1::AgentStatus::default();
        eventually(&self.t, within, what, || {
            a = self.agent(name);
            ok(&a)
        });
        a
    }

    /// The owner sets, in the app, what a coding agent's sessions on this
    /// computer run with.
    #[track_caller]
    pub fn set_agent_defaults(&self, defaults: iv1::AgentDefaults) {
        let machine_id = self.machine_id.clone();
        let req = lv1::SetAgentDefaultsRequest { machine_id, defaults: defaults.into(), ..Default::default() };
        self.app().set_agent_defaults(req).or_fatal(&self.t, "the agent's defaults");
    }

    /// The app has the coding agents checked.
    #[track_caller]
    pub fn check_agents(&self) {
        self.app().check_agents(Default::default()).or_fatal(&self.t, "check the agents");
    }

    /// The coding agent as `aide agent list -o json` has it.
    #[track_caller]
    pub fn agent_list(&self, name: &str) -> Value {
        let r = self.cli(secs(30), &["agent", "list", "--agent", name, "-o", "json"]);
        match r.json()["agents"].as_array().map(Vec::as_slice) {
            Some([a]) if r.code == 0 => a.clone(),
            _ => self.t.fatal(format_args!("agent list: {r:?}")),
        }
    }

    /// Starts a session as `start_session` does and waits for its turn,
    /// which must go well.
    #[track_caller]
    pub fn run_session<A: AsRef<str>>(&self, within: Duration, args: &[A]) -> SessionJson {
        let (s, r) = self.start_session(within, &concat(&["--wait"], args));
        if r.code != 0 || s.status != "idle" {
            self.t.fatal(format_args!("session start {:?}: {r:?}", strings(args)));
        }
        s
    }

    /// A session's next message, whose turn must go well.
    #[track_caller]
    pub fn turn(&self, id: &str, text: &str) -> SessionJson {
        let (s, r) = self.send(MINUTE, id, text);
        if r.code != 0 {
            self.t.fatal(format_args!("send {text:?}: {r:?}"));
        }
        s
    }

    /// A session with these arguments is refused as a wrong use before it
    /// starts, saying want.
    #[track_caller]
    pub fn start_refused(&self, want: &str, args: &[&str]) {
        let (_, r) = self.start_session(secs(30), args);
        let e = &r.json()["error"];
        if r.code == 0 || e["kind"] != "usage" || !e["message"].as_str().unwrap_or("").contains(want) {
            self.t.fatal(format_args!("{args:?}: {r:?}"));
        }
    }

    /// The agent runs `aide args…`, which must succeed.
    #[track_caller]
    pub fn cli_ok<A: AsRef<str>>(&self, within: Duration, args: &[A]) -> Out {
        let r = self.cli(within, args);
        if r.code != 0 {
            self.t.fatal(format_args!("aide {:?}: {r:?}", strings(args)));
        }
        r
    }

    /// The changes of a session, as `aide session diff` shows them.
    #[track_caller]
    pub fn diff(&self, id: &str) -> String {
        self.cli_ok(secs(30), &["session", "diff", id]).stdout
    }

    /// The app starts a session of the owner's on a machine.
    #[track_caller]
    pub fn app_start(&self, machine_id: &str, session: sv1::StartSessionRequest) -> String {
        let req =
            lv1::StartSessionRequest { machine_id: machine_id.into(), session: session.into(), ..Default::default() };
        let r = self.app().start_session(req).or_fatal(&self.t, "start a session from the app");
        r.session.session_id.clone()
    }

    /// Waits until turn n of a session is over, as the app lists it; it, then.
    #[track_caller]
    pub fn app_idle(&self, within: Duration, id: &str, n: u32) -> sv1::Session {
        let mut s = None;
        eventually(&self.t, within, &format!("turn {n} of {id} over"), || {
            s = self.app_session(id);
            s.as_ref()
                .is_some_and(|s| s.status == sv1::SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count == n)
        });
        s.unwrap()
    }
}
