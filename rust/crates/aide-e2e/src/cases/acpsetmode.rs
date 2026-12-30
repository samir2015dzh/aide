use aide_e2e::local::block_for;
use aide_e2e::*;

/// With the project's ACP auto-allow on, changing a live ACP session's mode
/// works when the agent reports a tool call before it answers the change
/// (工单 #239 P-02). It used to freeze the session and fail the change on its
/// time limit, the agent changed all the same.
pub fn TestP02ACPSetModeWithToolCallFirst(t: &T) {
    let env = [
        format!("AIDE_GEMINI_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
        "FAKE_ACP_MODES=default,plan".into(),
        "FAKE_ACP_MODE_TOOL=1".into(),
    ];
    let w = OwnerMac::with_agents(t, &env, &["gemini"]);
    let allow = lv1::SetProjectAutoAllowRequest {
        machine_id: w.machine_id.clone(),
        project_id: "demo".into(),
        acp_auto_allow: "once".into(),
        ..Default::default()
    };
    w.app().set_project_auto_allow(allow).or_fatal(t, "SetProjectAutoAllow");
    let id = w.run_session(MINUTE, &["--agent", "gemini", "--prompt", "say hi"]).session_id;
    let req = sv1::SetSessionModeRequest { session_id: id.clone(), mode: "plan".into(), ..Default::default() };
    let res = block_for(secs(15), w.app().client.set_session_mode(req)).or_fatal(t, "SetSessionMode took too long");
    let res = res.or_fatal(t, "SetSessionMode").into_owned();
    if res.session.mode != "plan" {
        fatal!(t, "SetSessionMode: {res:?}");
    }
    let s = w.turn(&id, "config");
    if s.result != "config:   plan" {
        fatal!(t, "the agent's mode after the change: {s:?}");
    }
}
