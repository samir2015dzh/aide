use aide_e2e::*;

/// By default a machine runs every session it is given at once; none waits
/// queued for another to finish.
pub fn TestNoSessionCap(t: &T) {
    let w = OwnerMac::for_agents(t, &gemini_env(t), &["gemini"]);
    let ids: Vec<String> = (0..6)
        .map(|i| {
            let title = format!("long {i}");
            let args = ["--agent", "gemini", "--title", &title, "--prompt", "shell sleep 600"];
            let (s, r) = w.start_session(MINUTE, &args);
            if s.session_id.is_empty() {
                fatal!(t, "start {i}: {r:?}");
            }
            s.session_id
        })
        .collect();
    eventually(t, MINUTE, "all six sessions running at once", || ids.iter().all(|id| w.get(id).status == "running"));
}
