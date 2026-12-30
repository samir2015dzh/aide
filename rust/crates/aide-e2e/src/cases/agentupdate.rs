use std::sync::{Arc, Mutex};

use aide_e2e::http::{Answer, serve};
use aide_e2e::*;
use mv1::AgentUpdateState::{
    AGENT_UPDATE_STATE_AVAILABLE as AVAILABLE, AGENT_UPDATE_STATE_CURRENT as CURRENT,
    AGENT_UPDATE_STATE_UNKNOWN as UNKNOWN,
};

/// The owner's app sees that a newer Codex is out than the machine's (工单
/// #178; its release channel, npm, asked by the machine), updates it with
/// Codex's own updater, is shown what it printed, and the machine reads the
/// new version back: up to date now. With the channel unreachable it is
/// unknown, never "up to date", and nothing fails.
pub fn TestAgentCLIUpdate(t: &T) {
    t.unix_only("a shell script stands in for Codex");
    let latest = Arc::new(Mutex::new("0.171.0"));
    let out = latest.clone();
    let npm = serve(t, move |path| match *out.lock().unwrap() {
        "down" => Answer::of(503, "no"),
        _ if path != "/@openai%2Fcodex/latest" => Answer::of(503, "no"),
        v => Answer::of(200, json!({"name": "@openai/codex", "version": v}).to_string()),
    });
    let update = r#"echo "npm warn: a deprecated dependency" >&2; echo 0.171.0 > "$d/version""#;
    let (codex, _) = updating_codex(t, update);
    let env = [format!("AIDE_CODEX_BIN={codex}"), format!("AIDE_NPM_REGISTRY={npm}")];
    let w = OwnerMac::with_agents(t, &env, &["codex"]);
    w.wait_agent(MINUTE, "a newer Codex out", "codex", |a| {
        a.version == "0.170.0" && a.update.state == AVAILABLE && a.update.latest == "0.171.0"
    });

    let req =
        lv1::UpdateMachineAgentRequest { machine_id: w.machine_id.clone(), name: "codex".into(), ..Default::default() };
    let res = w.app().update_machine_agent(req).or_fatal(t, "update codex");
    let printed = ["Updating Codex via npm…", "npm warn: a deprecated dependency", "Updated to 0.171.0"];
    if !res.succeeded
        || res.version != "0.171.0"
        || res.command != format!("{codex} update")
        || !printed.iter().all(|x| res.output.contains(x))
    {
        fatal!(t, "the update: {res:?}");
    }
    w.wait_agent(MINUTE, "up to date, the new version read back", "codex", |a| {
        a.version == "0.171.0" && a.update.state == CURRENT
    });

    *latest.lock().unwrap() = "down";
    let req = lv1::CheckAgentsRequest { machine_id: w.machine_id.clone(), on_purpose: true, ..Default::default() };
    w.app().check_agents(req).or_fatal(t, "check codex");
    w.wait_agent(MINUTE, "unknown with the channel down", "codex", |a| {
        a.available && a.update.state == UNKNOWN && a.update.detail.contains("503")
    });
}

/// A Codex 0.170.0 whose `codex update` runs the shell commands of update,
/// $d being its folder, which holds its version in a file; it, and that file.
pub fn updating_codex(t: &T, update: &str) -> (String, String) {
    let dir = t.temp_dir();
    let (codex, version) = (join(&[&dir, "codex"]), join(&[&dir, "version"]));
    write(t, &version, "0.170.0\n");
    let script = format!(
        r#"#!/bin/sh
d=$(dirname "$0")
case "$1" in
--version) echo "codex-cli $(cat "$d/version")";;
login) echo "Logged in using ChatGPT";;
update) echo "Updating Codex via npm…"; {update}; echo "Updated to 0.171.0";;
*) exec {} "$@";;
esac
"#,
        fake(t, "fakecodex")
    );
    write_script(t, &codex, &script);
    (codex, version)
}
