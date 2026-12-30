//! The owner's computer behind a real relay, with one agent logged in: what
//! most tests begin with.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_proto::aide::local::v1 as lv1;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::local::Local;
use crate::program::{Out, Proc, bin_dir, program, run, short_temp, start};
use crate::testing::{OrFatal, T};
use crate::util::*;

/// The owner's account and password in the tests (docs/accounts.md).
pub const ACCOUNT: &str = "owner";
pub const PASSWORD: &str = "correct horse battery";

/// What a command logs in with: the test account and password.
pub fn login_env() -> [String; 2] {
    [format!("AIDE_ACCOUNT={ACCOUNT}"), format!("AIDE_PASSWORD={PASSWORD}")]
}

/// How an owner's computer is set up, where it isn't as usual.
#[derive(Clone, Default)]
pub struct Setup {
    /// The programs' folder: another release's.
    pub bin: Option<String>,
    /// The environment of the owner's aided, and its further arguments.
    pub env: Vec<String>,
    pub args: Vec<String>,
    /// The relay's further arguments.
    pub relay_args: Vec<String>,
    /// No agent logs in.
    pub no_agent: bool,
    /// The agent's scope, when not what logging in gives.
    pub grant: Option<lv1::GrantSpec>,
    /// This computer's address the relay listens at, when not 127.0.0.1.
    pub host: Option<String>,
    /// How far the relay is from everyone.
    pub one_way: Duration,
}

/// An owner's computer (aided for its owner, also running its machine
/// owner-mac with the project demo) behind a real relay, and one agent, bot.
/// What tests change between restarts is behind locks: a test's threads
/// share it.
pub struct OwnerMac {
    pub t: T,
    pub bin: String,
    pub tmp: String,
    /// The project demo's folder, and its HEAD, which sessions never move.
    pub repo: String,
    pub repo_head: String,
    pub sock: String,
    /// The owner's server, and that as a connection address.
    pub server: String,
    pub addr: String,
    /// This computer's machine.
    pub machine_id: String,
    /// Where the relay and the owner's aided serve /metrics.
    pub relay_debug: String,
    pub owner_debug: String,
    /// The environment of the agent's commands.
    pub cli_env: Vec<String>,
    /// How the relay and the owner's aided start the next time.
    pub relay_args: Mutex<Vec<String>>,
    pub relay_env: Mutex<Vec<String>>,
    pub daemon_env: Mutex<Vec<String>>,
    pub daemon_args: Mutex<Vec<String>>,
    /// The owner's aided from its next start, when not bin's.
    pub aided: Mutex<Option<String>>,
    /// The owner's aided's limit on the user's processes (ulimit -u), 0 for
    /// none: it can't start programs once they reach it.
    pub nproc: Mutex<u32>,
    now: Mutex<Running>,
    logs: Logs,
}

#[derive(Default)]
struct Running {
    relay: Option<Arc<Proc>>,
    owner: Option<Arc<Proc>>,
    app: Option<Local>,
}

/// The programs whose output is told when the test fails.
type Logs = Arc<Mutex<Vec<Arc<Proc>>>>;

impl OwnerMac {
    /// One whose aided has env and whose agent has the usual scope.
    #[track_caller]
    pub fn new<E: AsRef<str>>(t: &T, env: &[E]) -> OwnerMac {
        OwnerMac::with(t, Setup { env: strings(env), ..Setup::default() })
    }

    /// `new` with the scripted agents (AIDE_FAKE_PROVIDERS).
    #[track_caller]
    pub fn fake(t: &T) -> OwnerMac {
        OwnerMac::new(t, &["AIDE_FAKE_PROVIDERS=1"])
    }

    /// One whose aided has env and whose agent may use these coding agents.
    #[track_caller]
    pub fn for_agents<E: AsRef<str>>(t: &T, env: &[E], agents: &[&str]) -> OwnerMac {
        let grant = Some(lv1::GrantSpec { agents: strings(agents), ..Default::default() });
        OwnerMac::with(t, Setup { env: strings(env), grant, ..Setup::default() })
    }

    #[track_caller]
    pub fn with(t: &T, how: Setup) -> OwnerMac {
        let bin = how.bin.unwrap_or_else(|| bin_dir(t));
        let tmp = t.temp_dir();
        let sock = join(&[&short_temp(t), "o.sock"]);
        let logs = Logs::default();
        let (failed, told) = (t.clone(), logs.clone());
        t.cleanup(move || {
            if failed.failed() {
                for p in told.lock().unwrap().iter() {
                    failed.log(format_args!("==== {} output ====\n{}", p.name(), p.output()));
                }
            }
        });
        let owner_debug = format!("127.0.0.1:{}", free_port(t));
        let mut w = OwnerMac {
            t: t.clone(),
            repo: String::new(),
            repo_head: String::new(),
            server: String::new(),
            addr: String::new(),
            machine_id: String::new(),
            relay_debug: String::new(),
            cli_env: vec![format!("AIDE_HOME={}", join(&[&tmp, "agent"]))],
            relay_args: Mutex::default(),
            relay_env: Mutex::default(),
            daemon_env: Mutex::new(concat(&how.env, &[format!("AIDE_DEBUG_ADDR={owner_debug}")])),
            daemon_args: Mutex::new(how.args),
            aided: Mutex::default(),
            nproc: Mutex::default(),
            now: Mutex::default(),
            bin,
            tmp,
            sock,
            owner_debug,
            logs,
        };

        let relay_data = join(&[&w.tmp, "relay"]);
        let host = how.host.as_deref().unwrap_or("127.0.0.1");
        // free_port's port is free when it answers, not when the relay takes
        // it: another test can in between. Nothing knows the relay's address
        // yet, so it starts again on another.
        let mut tries = 1;
        let port = loop {
            let port = free_port(t);
            w.relay_debug = format!("127.0.0.1:{}", free_port(t));
            let listen = format!("{host}:{port}");
            *w.relay_args.lock().unwrap() =
                strings(&["serve", "--data-dir", &relay_data, "--listen", &listen, "--debug-addr", &w.relay_debug]);
            w.relay_args.lock().unwrap().extend_from_slice(&how.relay_args);
            if w.run_relay() {
                break port;
            }
            if tries == 3 {
                t.fatal(format_args!("relay did not start:\n{}", w.relay().output()));
            }
            t.log(format_args!("relay did not start on {listen}, again on another port:\n{}", w.relay().output()));
            tries += 1;
        };
        let code = run(t, NO_ENV, secs(10), &w.program("aide-relay"), &["setup-code", "--data-dir", &relay_data]);

        w.start_owner();
        w.connect_app();
        w.server = format!("http://{host}:{port}");
        if !how.one_way.is_zero() {
            w.server = format!("http://{}", delay_proxy(t, &format!("{host}:{port}"), how.one_way));
        }
        let setup = w.app().setup(lv1::SetupRequest {
            relay_url: w.server.clone(),
            setup_code: code.stdout.trim().into(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            label: "test-mac".into(),
            ..Default::default()
        });
        let setup = setup.unwrap_or_else(|e| t.fatal(format_args!("setup: {e}\n{}", w.owner().output())));
        w.addr = aide_base::connaddr::format(&w.server, &setup.owner_id);
        let local =
            lv1::SetLocalMachineRequest { enabled: true, machine_name: "owner-mac".into(), ..Default::default() };
        w.machine_id = w.app().set_local_machine(local).or_fatal(t, "set the local machine").machine_id;
        eventually(t, secs(30), "machine online", || {
            w.machines().is_some_and(|ms| ms.len() == 1 && ms[0].online && ms[0].status.is_set())
        });
        w.repo = git_repo(t, &[("README.md", "# demo\n")]);
        w.repo_head = git(t, &w.repo, &["rev-parse", "HEAD"]);
        w.add_project(&w.machine_id, "demo", &w.repo);
        if !how.no_agent {
            w.login_agent(&w.cli_env, "bot", how.grant);
        }
        w
    }

    /// The program `name` of this world's folder.
    pub fn program(&self, name: &str) -> String {
        program(&self.bin, name)
    }

    /// The desktop app, as it now is.
    pub fn app(&self) -> Local {
        self.now.lock().unwrap().app.clone().expect("the app")
    }

    /// The owner's aided, as it now runs.
    pub fn owner(&self) -> Arc<Proc> {
        self.now.lock().unwrap().owner.clone().expect("the owner's aided")
    }

    /// The relay, as it now runs.
    pub fn relay(&self) -> Arc<Proc> {
        self.now.lock().unwrap().relay.clone().expect("the relay")
    }

    /// Has p's output told when the test fails.
    pub fn log(&self, p: &Arc<Proc>) {
        self.logs.lock().unwrap().push(p.clone());
    }

    /// The programs whose output is told when the test fails, in the order
    /// they started.
    pub fn logged(&self) -> Vec<Arc<Proc>> {
        self.logs.lock().unwrap().clone()
    }

    /// The machines the app lists; none while it can't.
    pub fn machines(&self) -> Option<Vec<lv1::Machine>> {
        self.app().list_machines(Default::default()).ok().map(|r| r.machines)
    }

    #[track_caller]
    pub fn add_project(&self, machine_id: &str, project_id: &str, path: &str) {
        let req = lv1::AddProjectRequest {
            machine_id: machine_id.into(),
            project_id: project_id.into(),
            path: path.into(),
            ..Default::default()
        };
        self.app().add_project(req).or_fatal(&self.t, format_args!("add the project {project_id}"));
    }

    /// Logs an agent in with the owner's account (env names its home), and
    /// gives it spec's scope when there is one. Its grant's id.
    #[track_caller]
    pub fn login_agent(&self, env: &[String], name: &str, spec: Option<lv1::GrantSpec>) -> String {
        let t = &self.t;
        let args = ["auth", "login", &self.server, "--name", name];
        let r = run(t, &concat(env, &login_env()), MINUTE, &self.program("aide"), &args);
        if r.code != 0 {
            t.fatal(format_args!("login {name}: {r:?}"));
        }
        let mut grant = String::new();
        eventually(t, secs(30), &format!("the agent {name} listed"), || {
            if let Ok(cs) = self.app().list_clients(Default::default())
                && let Some(c) = cs.clients.iter().find(|c| c.label == name)
            {
                grant = c.grant_id.clone();
            }
            !grant.is_empty()
        });
        if let Some(mut spec) = spec.filter(|s| *s != Default::default()) {
            if spec.label.is_empty() {
                spec.label = name.into();
            }
            let req = lv1::UpdateClientRequest { grant_id: grant.clone(), spec: spec.into(), ..Default::default() };
            self.app().update_client(req).or_fatal(t, format_args!("the agent {name}'s scope"));
        }
        grant
    }

    /// Logs a machine in with the owner's account (`aided login`), its data
    /// in data, no service; env and args add to that. The machine's id.
    #[track_caller]
    pub fn login_machine<E: AsRef<str>>(&self, name: &str, data: &str, env: &[E], args: &[&str]) -> String {
        let all = concat(&["login", &self.server, "--name", name, "--no-service", "--data-dir", data], args);
        let r = run(&self.t, &concat(env, &login_env()), MINUTE, &self.program("aided"), &all);
        if r.code != 0 {
            self.t.fatal(format_args!("aided login {name}: {r:?}"));
        }
        logged_in_machine(&r.stdout)
            .or_fatal(&self.t, format_args!("aided login {name} said no machine id:\n{}", r.stdout))
    }

    /// Runs the machine whose data is in data, its output told on failure.
    #[track_caller]
    pub fn run_machine<E: AsRef<str>>(&self, name: &str, data: &str, env: &[E]) -> Arc<Proc> {
        let p = start(&self.t, name, env, &self.program("aided"), &["run", "--data-dir", data]);
        self.log(&p);
        p
    }

    #[track_caller]
    pub fn start_relay(&self) {
        if !self.run_relay() {
            self.t.fatal(format_args!("relay did not start:\n{}", self.relay().output()));
        }
    }

    /// Starts the relay and waits until it listens; false if it ends first.
    fn run_relay(&self) -> bool {
        let (env, args) = (self.relay_env.lock().unwrap().clone(), self.relay_args.lock().unwrap().clone());
        let p = start(&self.t, "relay", &env, &self.program("aide-relay"), &args);
        self.log(&p);
        self.now.lock().unwrap().relay = Some(p.clone());
        p.until(secs(20), |out, code| code.is_some() || out.contains("relay listening"));
        p.output().contains("relay listening")
    }

    /// Stops the relay and starts it again on the same address.
    #[track_caller]
    pub fn restart_relay(&self) {
        self.relay().stop();
        self.start_relay();
    }

    /// Starts the owner's aided; `connect_app` waits for it.
    #[track_caller]
    pub fn start_owner(&self) {
        let data = join(&[&self.tmp, "owner-mac"]);
        let more = self.daemon_args.lock().unwrap().clone();
        let mut args = concat(&["run", "--owner", "--data-dir", &data, "--socket", &self.sock], &more);
        let mut bin = self.aided.lock().unwrap().clone().unwrap_or_else(|| self.program("aided"));
        let nproc = *self.nproc.lock().unwrap();
        if nproc > 0 {
            args = concat(&["-c", &format!(r#"ulimit -u {nproc} && exec "$0" "$@""#), &bin], &args);
            bin = "/bin/sh".into();
        }
        let env = self.daemon_env.lock().unwrap().clone();
        let p = start(&self.t, "owner", &env, &bin, &args);
        self.log(&p);
        self.now.lock().unwrap().owner = Some(p);
    }

    /// Connects the app to the owner's aided, once it answers.
    #[track_caller]
    pub fn connect_app(&self) {
        let app = Local::connect(&self.t, &self.sock);
        self.now.lock().unwrap().app = Some(app);
    }

    /// Stops the owner's aided (gently, or with kill -9) and starts it
    /// again, waiting until the machine is back online.
    #[track_caller]
    pub fn restart_owner(&self, kill: bool) {
        if kill {
            self.owner().kill()
        } else {
            self.owner().stop()
        }
        self.start_owner();
        self.connect_app();
        eventually(&self.t, secs(30), "machine back", || {
            let r = self.cli(secs(30), &["project", "list"]);
            r.code == 0 && r.stdout.contains("owner-mac/demo")
        });
    }

    /// Where this computer's machine, in the current profile, keeps a
    /// session's worktree.
    pub fn worktree(&self, session: &str) -> String {
        let owner = join(&[&self.tmp, "owner-mac", "owner"]);
        let profile = std::fs::read_to_string(join(&[&owner, "current"])).unwrap_or_default();
        join(&[&owner, "profiles", &profile, "machine", "worktrees", session])
    }

    /// How often the owner's devices had the server sign something
    /// (OwnerControl.Sign), as the relay counts it.
    #[track_caller]
    pub fn signs(&self) -> i64 {
        metric(&self.t, &self.relay_debug, r#"aide_relay_owner_rpcs_total{method="Sign"}"#)
    }

    /// The agent runs `aide args…`.
    #[track_caller]
    pub fn cli<A: AsRef<str>>(&self, within: Duration, args: &[A]) -> Out {
        run(&self.t, &self.cli_env, within, &self.program("aide"), args)
    }

    /// The agent runs `aide session start --project demo -o json args…`.
    #[track_caller]
    pub fn start_session<A: AsRef<str>>(&self, within: Duration, args: &[A]) -> (SessionJson, Out) {
        let r = self.cli(within, &concat(&["session", "start", "--project", "demo", "-o", "json"], args));
        (SessionJson::first(&r.stdout), r)
    }

    /// The agent runs `aide session send id --wait -o json --message text`.
    #[track_caller]
    pub fn send(&self, within: Duration, id: &str, text: &str) -> (SessionJson, Out) {
        let r = self.cli(within, &["session", "send", id, "--wait", "-o", "json", "--message", text]);
        (SessionJson::first(&r.stdout), r)
    }

    /// The session as the agent sees it now.
    #[track_caller]
    pub fn get(&self, id: &str) -> SessionJson {
        SessionJson::first(&self.cli(secs(30), &["session", "get", id, "-o", "json"]).stdout)
    }
}

/// No environment of its own, for `run` and `start`.
pub const NO_ENV: &[&str] = &[];

/// The machine id `aided login` printed ("✓ Logged in as “name” (m_…)").
pub fn logged_in_machine(out: &str) -> Option<String> {
    let after = out.split("Logged in as ").nth(1)?.lines().next()?;
    let id = after.rsplit_once('(')?.1.split(')').next()?;
    id.starts_with("m_").then(|| id.to_string())
}

/// The part of the CLI's session the tests read (docs/cli.md). The rest is
/// in `all`: s.all["project_id"].
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SessionJson {
    #[serde(deserialize_with = "or_default")]
    pub session_id: String,
    #[serde(deserialize_with = "or_default")]
    pub status: String,
    #[serde(deserialize_with = "or_default")]
    pub title: String,
    /// The coding agent's own id of it.
    #[serde(deserialize_with = "or_default")]
    pub agent_session_id: String,
    #[serde(deserialize_with = "or_default")]
    pub result: String,
    pub last_failure: Option<FailureJson>,
    /// Its state and freshness (docs/session-states.md).
    #[serde(deserialize_with = "or_default")]
    pub state: String,
    #[serde(deserialize_with = "or_default")]
    pub link: String,
    #[serde(deserialize_with = "or_default")]
    pub state_text: String,
    #[serde(deserialize_with = "or_default")]
    pub stale: bool,
    pub heartbeat_age_seconds: Option<i64>,
    pub last_event_at: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub stalled_seconds: i64,
    #[serde(skip)]
    pub all: Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct FailureJson {
    pub kind: String,
    pub message: String,
    pub retryable: bool,
    pub hint: String,
    /// When the provider said it can be retried (工单 #292: ACP -32003).
    pub retry_after_seconds: u32,
}

impl SessionJson {
    /// The session of a command's JSON document; an empty one when it has
    /// none.
    pub fn first(out: &str) -> SessionJson {
        let doc: Value = serde_json::from_str(out).unwrap_or_default();
        SessionJson::of(&doc["session"])
    }

    pub fn of(v: &Value) -> SessionJson {
        let s = SessionJson::deserialize(v).unwrap_or_default();
        SessionJson { all: v.clone(), ..s }
    }
}

/// null as the empty value, as Go reads it.
fn or_default<'de, D: Deserializer<'de>, V: Default + Deserialize<'de>>(d: D) -> Result<V, D::Error> {
    Option::deserialize(d).map(Option::unwrap_or_default)
}
