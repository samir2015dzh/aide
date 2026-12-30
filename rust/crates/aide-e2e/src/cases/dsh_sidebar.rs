use std::time::Instant;

use aide_e2e::dsh::{DshHost, new_dsh_log};
use aide_e2e::*;

/// The DSH sessions a DSH process of Aide's own ran are in DSH Desktop's
/// sidebar too (工单 #279): one from before the Aide plugin was there is put,
/// once the plugin answers, in the workspace of the folder it works in (a
/// worktree's own, named for its project), through DSH's workspace registry;
/// once. (Those started since are DSH Desktop's own: dsh_sessions.rs.)
/// aided writes nothing of DSH's own: the workspaces are the stand-in
/// Host's, in memory.
pub fn TestDSHSessionsInDesktopSidebar(t: &T) {
    let home = t.temp_dir();
    let w = OwnerMac::with_agents(t, &super::dsh_bridge283::deepseek_env(t, &home), &["deepseek"]);
    // A session Aide starts, and its log as `dsh --profile acp` writes it
    // (the scripted agent here does not, so the test does), in the folder
    // it works in.
    let (mut s, r) = w.start_session(MINUTE, &["--agent", "deepseek", "--prompt", "cwd"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    eventually(t, MINUTE, "its turn done", || {
        s = w.get(&s.session_id);
        s.status == "idle" && !s.agent_session_id.is_empty()
    });
    let cwd = s.result.trim().trim_start_matches("cwd: ").split_whitespace().next().unwrap_or_default();
    if !std::path::Path::new(cwd).is_absolute() {
        fatal!(t, "the agent's folder: {:?}", s.result);
    }
    if same(cwd, &w.repo) {
        fatal!(t, "a worktree session works in the project's folder {cwd}");
    }
    new_dsh_log(t, &home, &s.agent_session_id, cwd);

    let host = DshHost::start(t, &home, "");
    let placed = |m: &Value| m["workspaceAttached"]["sessionId"] == s.agent_session_id.as_str();
    let a = host.next(t, "the session in a workspace", placed)["workspaceAttached"].take();
    if !same(text(&a["path"]), cwd) || !text(&a["title"]).ends_with(" · Aide") {
        fatal!(t, "placed {a}, working in {cwd}");
    }
    // Each once: nothing asked again in the next round.
    let end = Instant::now() + secs(25);
    while let Some(l) = host.talk.line(end.saturating_duration_since(Instant::now())) {
        if l.contains("workspaceAttached") {
            fatal!(t, "placed again: {l}");
        }
    }
    if Instant::now() < end {
        fatal!(t, "the Host ended");
    }
    if exists(&join(&[&home, "storages", "workspace.json"])) {
        fatal!(t, "DSH's workspace storage written");
    }
}
