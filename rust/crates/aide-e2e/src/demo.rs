//! The download page's demo world: a Mac (MacBook Pro) with two projects and
//! a Mac mini with one (mac-mini), Grok Bot and Muse connected, and sessions
//! they started with Claude Code and Codex: done, running and waiting for an
//! answer.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{OwnerMac, SessionJson};
use crate::{lv1, run};

/// A session an agent starts.
#[derive(Deserialize)]
struct DemoSession {
    title: String,
    prompt: String,
    /// The agent that starts it.
    by: String,
    project: String,
    /// The coding agent.
    agent: String,
    /// What the scripted coding agent plays for it (AIDE_FAKE_SCRIPTS).
    script: Vec<String>,
    /// It ends before the next starts.
    #[serde(default)]
    wait: bool,
}

/// The demo world in a language ("zh" or "en"), and its fixture as the
/// desktop specs read it (AIDE_E2E_FIXTURE).
#[track_caller]
pub fn demo_world(t: &T, language: &str) -> (OwnerMac, Value) {
    let mut all: HashMap<String, Vec<DemoSession>> =
        serde_json::from_str(include_str!("demo.json")).or_fatal(t, "demo.json");
    let sessions = all.remove(language).or_fatal(t, format_args!("no demo world in {language:?}"));
    let scripts: HashMap<&str, String> = sessions.iter().map(|s| (s.prompt.as_str(), s.script.join("\n"))).collect();
    let file = join(&[&t.temp_dir(), "scripts.json"]);
    write(t, &file, json!(scripts).to_string());
    let env = ["AIDE_FAKE_PROVIDERS=1".to_string(), format!("AIDE_FAKE_SCRIPTS={file}")];
    let agents = ["claude", "codex"];
    let w = OwnerMac::for_agents(t, &env, &agents);
    let app = w.app();
    let home = app.status(t);

    let here = home.local_machine_id.as_str();
    let req =
        lv1::RenameMachineRequest { machine_id: here.into(), machine_name: "MacBook Pro".into(), ..Default::default() };
    app.rename_machine(req).or_fatal(t, "name the Mac");
    let req = lv1::RemoveProjectRequest { machine_id: here.into(), project_id: "demo".into(), ..Default::default() };
    app.remove_project(req).or_fatal(t, "remove the project demo");
    let add = |app: &crate::Local, machine: &str, id: &str, files: &[(&str, &str)]| {
        app.new_project(machine, id, &git_repo(t, files)).or_fatal(t, format_args!("add {id}"));
    };
    add(&app, here, "web-app", &[("README.md", "# web-app\n"), ("package.json", "{\"name\": \"web-app\"}\n")]);
    let api = [("README.md", "# payments-api\n"), ("go.mod", "module acme/payments\n")];
    add(&app, here, "payments-api", &api);
    let (mini, _) = w.other_mac("mac-mini", &env);
    let mini_id = w.log_in_machine_only(&mini, &home, "mac-mini").local_machine_id;
    add(&mini, &mini_id, "ios-app", &[("README.md", "# ios-app\n")]);

    // The test's agent is Grok Bot; Muse joins it.
    let clients = app.list_clients(Default::default()).or_fatal(t, "clients").clients;
    let [bot] = &clients[..] else { t.fatal(format_args!("clients: {clients:?}")) };
    let req =
        lv1::RenameClientRequest { grant_id: bot.grant_id.clone(), label: "Grok Bot".into(), ..Default::default() };
    app.rename_client(req).or_fatal(t, "name the agent");
    let scope = lv1::GrantSpec { agents: strings(&agents), ..Default::default() };
    let muse = w.add_agent("Muse", Some(scope));
    let cli = w.program("aide");

    let mut started: HashMap<&str, String> = HashMap::new();
    let env_of = |s: &DemoSession| if s.by == "Muse" { &muse } else { &w.cli_env };
    for s in &sessions {
        let mut args = vec!["session", "start", "-o", "json", "--project", &s.project, "--agent", &s.agent];
        args.extend(["--title", &s.title, "--prompt", &s.prompt]);
        args.extend(s.wait.then_some("--wait"));
        eventually(t, 2 * MINUTE, &format!("session {}", s.title), || {
            let id = SessionJson::first(&run(t, env_of(s), 2 * MINUTE, &cli, &args).stdout).session_id;
            started.insert(&s.title, id);
            !started[s.title.as_str()].is_empty()
        });
    }
    for s in &sessions {
        let args = ["session", "get", &started[s.title.as_str()], "-o", "json"];
        eventually(t, MINUTE, &format!("session {} under way", s.title), || {
            let got = SessionJson::first(&run(t, env_of(s), secs(30), &cli, &args).stdout);
            ["idle", "running", "waiting_input"].contains(&got.status.as_str())
        });
    }
    let mut fixture = crate::desktop::fixture(&w);
    fixture["sessions"] = json!(started);
    (w, fixture)
}
