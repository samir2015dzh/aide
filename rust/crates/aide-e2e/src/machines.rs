//! More of the owner's computers and agents, as many tests have them.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use serde_json::Value;

use crate::local::Local;
use crate::program::{Out, Proc, command, run, run_command, short_temp, start};
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{ACCOUNT, OwnerMac, PASSWORD, Setup};

/// The machine vps-1 of a far owner's computer.
pub struct Vps {
    pub id: String,
    pub data: String,
    /// Where its aided serves /metrics.
    pub debug: String,
    env: Vec<String>,
    now: Mutex<Arc<Proc>>,
}

impl Vps {
    /// It, as it now runs.
    pub fn proc(&self) -> Arc<Proc> {
        self.now.lock().unwrap().clone()
    }

    pub fn stop(&self) {
        self.proc().stop();
    }

    /// Stops it and starts it again.
    #[track_caller]
    pub fn restart(&self, w: &OwnerMac) {
        self.stop();
        *self.now.lock().unwrap() = run_vps(w, &self.data, &self.debug, &self.env);
    }
}

#[track_caller]
fn run_vps(w: &OwnerMac, data: &str, debug: &str, env: &[String]) -> Arc<Proc> {
    let p = start(&w.t, "vps-1", env, &w.program("aided"), &["run", "--data-dir", data, "--debug-addr", debug]);
    w.log(&p);
    p
}

impl OwnerMac {
    /// An owner's computer with the relay `one_way` away and a second
    /// machine, vps-1, both online with their state (scripted agents).
    #[track_caller]
    pub fn far_with_vps(t: &T, one_way: Duration) -> (OwnerMac, Vps) {
        let env = strings(&["AIDE_FAKE_PROVIDERS=1"]);
        let w = OwnerMac::with(t, Setup { env: env.clone(), one_way, ..Setup::default() });
        let vps = w.add_vps(&env);
        (w, vps)
    }

    /// Logs the machine vps-1 in, runs it, and waits until it is online
    /// beside this computer's own.
    #[track_caller]
    pub fn add_vps(&self, env: &[String]) -> Vps {
        let data = join(&[&self.tmp, "vps-1"]);
        let id = self.login_machine("vps-1", &data, env, &[]);
        let debug = format!("127.0.0.1:{}", free_port(&self.t));
        let now = Mutex::new(run_vps(self, &data, &debug, env));
        eventually(&self.t, secs(30), "both machines online, with their state", || {
            let ms = self.machines().unwrap_or_default();
            ms.iter().filter(|m| m.online && m.status.is_set()).count() == 2
                && ms.iter().any(|m| m.machine_id == id && m.machine_name == "vps-1")
        });
        Vps { id, data, debug, env: env.to_vec(), now }
    }

    /// Waits until this computer's machine is online with its state, as the
    /// app lists it.
    #[track_caller]
    pub fn wait_online(&self) {
        eventually(&self.t, secs(30), "the machine online", || {
            self.machines().is_some_and(|l| l.iter().any(|m| m.local && m.online && m.status.is_set()))
        });
    }

    /// The coding agent of this computer's machine as a room's member.
    pub fn room_member(&self, agent: &str) -> mv1::CreateRoomMember {
        mv1::CreateRoomMember {
            bot_key: format!("m:{}/{agent}", self.machine_id),
            project_id: "demo".into(),
            ..Default::default()
        }
    }

    /// The client id of the agent label, once the app lists it.
    #[track_caller]
    pub fn client_id(&self, label: &str) -> String {
        let mut id = String::new();
        eventually(&self.t, secs(30), &format!("{label} listed"), || {
            let l = self.app().list_clients(Default::default()).unwrap_or_default().clients;
            id = l.into_iter().find(|c| c.label == label).map(|c| c.client_id).unwrap_or_default();
            !id.is_empty()
        });
        id
    }

    /// Another computer's aided (as the app runs it) that belongs to nobody
    /// yet: its local API and socket.
    #[track_caller]
    pub fn other_mac<E: AsRef<str>>(&self, name: &str, env: &[E]) -> (Local, String) {
        let sock = join(&[&short_temp(&self.t), "o.sock"]);
        let data = join(&[&self.tmp, name]);
        let args = ["run", "--owner", "--data-dir", &data, "--socket", &sock];
        let p = start(&self.t, &format!("owner {name}"), env, &self.program("aided"), &args);
        self.log(&p);
        (Local::connect(&self.t, &sock), sock)
    }

    /// Logs mac in to the owner of home as a machine only, named label;
    /// its status then.
    #[track_caller]
    pub fn log_in_machine_only(
        &self,
        mac: &Local,
        home: &lv1::GetStatusResponse,
        label: &str,
    ) -> lv1::GetStatusResponse {
        let req = lv1::LogInRequest {
            relay_url: home.relay_url.clone(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            label: label.into(),
            machine_only: true,
            ..Default::default()
        };
        mac.log_in(req).or_fatal(&self.t, format_args!("log {label} in as a machine only"));
        let st = mac.get_status(Default::default()).or_fatal(&self.t, "status");
        if !st.machine_only || st.owner_id != home.owner_id {
            self.t.fatal(format_args!("status once logged in: {st:?}"));
        }
        st
    }

    /// Logs another agent in with the owner's account, as "bot" is; its
    /// commands' environment.
    #[track_caller]
    pub fn add_agent(&self, name: &str, scope: Option<lv1::GrantSpec>) -> Vec<String> {
        let env = vec![format!("AIDE_HOME={}", join(&[&self.tmp, &format!("agent-{name}")]))];
        self.login_agent(&env, name, scope);
        env
    }

    /// `aide args…` with env, another agent's.
    #[track_caller]
    pub fn cli_as<A: AsRef<str>>(&self, env: &[String], within: Duration, args: &[A]) -> Out {
        run(&self.t, env, within, &self.program("aide"), args)
    }

    /// Waits for a session's status (`session get`'s spelling).
    #[track_caller]
    pub fn wait_status(&self, id: &str, status: &str) {
        eventually(&self.t, secs(30), &format!("session {id} {status}"), || self.get(id).status == status);
    }

    /// The owner's session id as the app lists it.
    pub fn app_session(&self, id: &str) -> Option<sv1::Session> {
        let req = lv1::ListSessionsRequest { limit: 100, ..Default::default() };
        let all = self.app().list_sessions(req).ok()?;
        all.sessions.into_iter().find(|s| s.session_id == id)
    }

    /// The app sends text to a session and waits for the turn to end.
    #[track_caller]
    pub fn app_turn(&self, id: &str, text: &str) -> sv1::Session {
        let turns = |s: &sv1::Session| s.progress.turn_count;
        let before = self.app_session(id).as_ref().map_or(0, turns);
        let req = lv1::SendMessageRequest { session_id: id.into(), text: text.into(), ..Default::default() };
        self.app().send_message(req).or_fatal(&self.t, format_args!("send {text:?}"));
        let mut s = None;
        eventually(&self.t, MINUTE, &format!("the turn of {text}"), || {
            s = self.app_session(id);
            s.as_ref().is_some_and(|s| turns(s) > before && s.status == sv1::SessionStatus::SESSION_STATUS_IDLE)
        });
        s.unwrap()
    }

    /// The session's events, as `session events -o json` shows them.
    #[track_caller]
    pub fn events_text(&self, id: &str) -> String {
        self.cli(secs(30), &["session", "events", id, "--limit", "500", "-o", "json"]).stdout
    }

    /// The session's events, each a JSON object.
    #[track_caller]
    pub fn events(&self, id: &str) -> Vec<Value> {
        let r = self.cli(MINUTE, &["session", "events", id, "--limit", "1000", "-o", "json"]);
        r.json()["events"].as_array().cloned().unwrap_or_default()
    }

    // Messages between agents (docs/agent-messages.md). Their documents are
    // JSON values: m["from"]["address"], d["message"]["id"].

    /// `aide message send -o json args…` as env's agent; also its document.
    #[track_caller]
    pub fn send_message<A: AsRef<str>>(&self, env: &[String], within: Duration, args: &[A]) -> (Value, Out) {
        let r = self.cli_as(env, within, &concat(&["message", "send", "-o", "json"], args));
        (r.json(), r)
    }

    /// What `aide message list -o json` says to env's agent.
    #[track_caller]
    pub fn list_messages(&self, env: &[String]) -> Value {
        self.cli_as(env, MINUTE, &["message", "list", "-o", "json"]).json()
    }

    /// `aide message list -o json args…` as the agent bot.
    #[track_caller]
    pub fn messages<A: AsRef<str>>(&self, within: Duration, args: &[A]) -> (Value, Out) {
        let r = self.cli(within, &concat(&["message", "list", "-o", "json"], args));
        (r.json(), r)
    }

    /// Waits for the next message in the agent's inbox.
    #[track_caller]
    pub fn wait_message(&self) -> Value {
        let (l, r) = self.messages(secs(90), &["--wait", "--timeout", "60s"]);
        if l["ok"] != true || !l["messages"][0].is_object() {
            self.t.fatal(format_args!("no message arrived: {r:?}"));
        }
        l["messages"][0].clone()
    }

    #[track_caller]
    pub fn ack(&self, ids: &[&str]) {
        let r = self.cli(secs(30), &concat(&["message", "ack"], ids));
        if r.code != 0 {
            self.t.fatal(format_args!("ack: {r:?}"));
        }
    }

    /// What `aide message status` says of a message to env's agent.
    #[track_caller]
    pub fn message_state(&self, env: &[String], id: &str) -> String {
        let r = self.cli_as(env, secs(30), &["message", "status", id, "-o", "json"]);
        let states = r.json()["states"].take();
        if list(&states).len() != 1 {
            self.t.fatal(format_args!("status of {id}: {r:?}"));
        }
        text(&states[0]["state"]).into()
    }

    /// An agent's address, as another agent's contacts list it.
    #[track_caller]
    pub fn contact_address(&self, env: &[String], name: &str) -> String {
        let r = self.cli_as(env, secs(30), &["message", "contacts", "-o", "json"]);
        let c = r.json();
        let c = list(&c["contacts"]).iter().find(|x| x["name"] == name);
        text(&c.or_fatal(&self.t, format_args!("no contact {name}: {r:?}"))["address"]).into()
    }

    /// Runs `aide message hook <agent>` as the agent does: the event on
    /// stdin, its JSON on stdout (null when it says nothing).
    #[track_caller]
    pub fn hook(&self, env: &[String], agent: &str, event: &Value) -> Value {
        // Not the socket of a Claude Code session the tests run in: its
        // watcher would hand the test's messages to that real conversation.
        // A test that wants one passes it in env.
        let env = concat(&concat(&["CLAUDE_CODE_MESSAGING_SOCKET="], &self.cli_env), env);
        let mut cmd = command(&env, &self.program("aide"), &["message", "hook", agent]);
        let r = run_input(&self.t, MINUTE, &mut cmd, &event.to_string());
        if r.code != 0 {
            self.t.fatal(format_args!("hook {agent} {event}: {r:?}"));
        }
        match r.stdout.trim() {
            "" => Value::Null,
            out => serde_json::from_str(out).or_fatal(&self.t, format_args!("hook output: {out:?}")),
        }
    }
}

/// `run_command` with text on its input.
#[track_caller]
pub fn run_input(t: &T, within: Duration, cmd: &mut std::process::Command, input: &str) -> Out {
    use std::io::{Seek, Write};
    let mut f = tempfile::tempfile().or_fatal(t, "a file for its input");
    f.write_all(input.as_bytes()).and_then(|()| f.rewind()).or_fatal(t, "its input");
    run_command(t, within, cmd.stdin(f))
}

/// A command's JSON document: its only one, with the exit code the command
/// ended with, if it says any.
#[track_caller]
pub fn json_doc(t: &T, r: &Out) -> Value {
    let doc: Value =
        serde_json::from_str(&r.stdout).or_fatal(t, format_args!("stdout is not one JSON document: {r:?}"));
    if doc.get("exit_code").is_some_and(|c| *c != r.code) {
        t.fatal(format_args!("exit_code {} in the JSON, process exited {}", doc["exit_code"], r.code));
    }
    doc
}

/// Whether a process runs.
#[cfg(unix)]
pub fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks.
    pid > 0 && unsafe { libc::kill(pid, 0) } == 0
}

/// A program on this computer's PATH.
pub fn look_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    // pnpm, say, is a script: pnpm.cmd on Windows.
    let ends = if cfg!(windows) { &[".exe", ".cmd"][..] } else { &[""] };
    let found = std::env::split_paths(&path).flat_map(|d| ends.iter().map(move |end| d.join(format!("{name}{end}"))));
    found.filter(|p| p.is_file()).find_map(|p| p.into_os_string().into_string().ok())
}

/// The environment of a machine whose Gemini CLI is the scripted agent.
#[track_caller]
pub fn gemini_env(t: &T) -> Vec<String> {
    let fake = crate::program::program(&crate::program::bin_dir(t), "fakeacp");
    let state = join(&[&t.temp_dir(), "fakeacp"]);
    vec![format!("AIDE_GEMINI_BIN={fake}"), format!("FAKE_ACP_STATE={state}")]
}
