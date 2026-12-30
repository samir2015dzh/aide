use aide_e2e::local::block_for;
use aide_e2e::*;
use connectrpc::ErrorCode;

/// An ACP agent's session changes its model and reasoning effort mid-session
/// (工单 #296), in place: the next turn runs on them in the same session and
/// the same agent conversation (its earlier turns still there), through
/// session/set_model (Gemini here) or the session's model and thought_level
/// options (Qwen here). Claude Code, which takes its model as its process
/// starts, refuses it (model_fixed): its next message with others starts a
/// follow-on session, as before.
pub fn TestACPSetSessionModel(t: &T) {
    t.unix_only("its fake Qwen is a shell script");
    let (acp, scripts) = (fake(t, "fakeacp"), t.temp_dir());
    let (qwen, log) = (join(&[&scripts, "qwen"]), join(&[&scripts, "qwen.log"]));
    let script =
        format!("#!/bin/sh\nFAKE_ACP_CONFIG=1 FAKE_ACP_EFFORTS='beta=low|high' FAKE_ACP_LOG={log} exec {acp} \"$@\"\n");
    write_script(t, &qwen, &script);
    let env = [
        format!("AIDE_GEMINI_BIN={acp}"),
        format!("AIDE_QWEN_BIN={qwen}"),
        format!("FAKE_ACP_STATE={}", join(&[&scripts, "fakeacp"])),
        "FAKE_ACP_MODELS=alpha,beta".into(),
        format!("AIDE_CLAUDE_BIN={}", fake(t, "fakeclaude")),
        format!("FAKE_CLAUDE_DIR={}", claude_dir(t)),
    ];
    let w = OwnerMac::with_agents(t, &env, &["gemini", "qwen", "claude"]);
    let set = |id: &str, model: &str, effort: &str| {
        let req = sv1::SetSessionModelRequest {
            session_id: id.into(),
            model: model.into(),
            effort: effort.into(),
            ..Default::default()
        };
        let res =
            block_for(secs(15), w.app().client.set_session_model(req)).or_fatal(t, "SetSessionModel took too long");
        res.map(|r| r.into_owned().session.into_option().unwrap_or_default())
    };

    for (agent, effort, runs) in [
        ("gemini", "", "config: beta"),        // session/set_model
        ("qwen", "high", "config: beta high"), // the model and thought_level options
    ] {
        let s = w.run_session(MINUTE, &["--agent", agent, "--model", "alpha", "--prompt", "config"]);
        let id = &s.session_id;
        if !s.result.starts_with("config: alpha") {
            fatal!(t, "{agent} start: {s:?}");
        }
        let got = set(id, "beta", effort);
        if !got.as_ref().is_ok_and(|g| g.model == "beta" && g.effort == effort && g.session_id == *id) {
            fatal!(t, "{agent} SetSessionModel: {got:?}");
        }
        // The next turn: the same session and agent conversation, its first
        // turn kept, on the new model.
        let s2 = w.turn(id, "config\nhistory");
        if s2.session_id != *id
            || s2.agent_session_id != s.agent_session_id
            || !s2.result.contains(runs)
            || !s2.result.contains("history: 2 turns")
        {
            fatal!(t, "{agent} next turn: {s2:?} (first {s:?})");
        }
        // Changed in the running agent, not a new one started.
        if agent == "qwen" {
            let calls = read(t, &log);
            let since = calls.find("session/prompt").map_or("", |i| &calls[i..]);
            if !since.contains("session/set_config_option")
                || calls.matches("session/new").count() != 1
                || calls.contains("session/load")
                || calls.contains("session/resume")
            {
                fatal!(t, "qwen's calls: {calls}");
            }
        }
        // A model it does not offer is refused, and nothing changes.
        let got = set(id, "gamma", "");
        if !got.as_ref().is_err_and(|e| e.code == ErrorCode::FailedPrecondition) {
            fatal!(t, "{agent} unknown model: {got:?}");
        }
        let g = w.get(id);
        if g.status != "idle" {
            fatal!(t, "{agent} after a refused model: {g:?}");
        }
    }

    let s = w.run_session(secs(120), &["--agent", "claude", "--prompt", "hello"]);
    let got = set(&s.session_id, "claude-other", "");
    let fixed = |e: &ConnectError| e.code == ErrorCode::FailedPrecondition && aide_peer::reason::of(e) == "model_fixed";
    if !got.as_ref().is_err_and(fixed) {
        fatal!(t, "claude SetSessionModel: {got:?}");
    }
}
