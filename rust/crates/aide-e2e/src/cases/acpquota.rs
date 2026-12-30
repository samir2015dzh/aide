use aide_e2e::*;

/// An ACP agent that refuses a turn with ACP's -32003 (Quota exceeded; 工单
/// #292, for #293), as claude-agent-acp and codex-acp do, fails it as a
/// used-up quota, and the reset time its error data names reaches the
/// session's failure as retry_after_seconds; one that names none is a quota
/// failure still, without it.
pub fn TestACPQuotaExceededResetTime(t: &T) {
    let env = [format!("AIDE_GEMINI_BIN={}", fake(t, "fakeacp")), format!("FAKE_ACP_STATE={}", t.temp_dir())];
    let w = OwnerMac::with_agents(t, &env, &["gemini"]);
    for (prompt, after) in
        [("quota 2h You have used up the 5-hour limit", 7140..=7201), ("quota - Quota exceeded", 0..=0)]
    {
        let (s, r) = w.start_session(MINUTE, &["--agent", "gemini", "--wait", "--prompt", prompt]);
        if !s.last_failure.is_some_and(|f| f.kind == "quota" && after.contains(&f.retry_after_seconds)) {
            fatal!(t, "{prompt}: {r:?}");
        }
    }
}
