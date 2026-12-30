use std::time::Instant;

use aide_e2e::*;

/// What `aide agent list` says DSH offers here: its models' names, waited for
/// a minute.
pub(super) fn dsh_models(w: &OwnerMac) -> Vec<String> {
    let end = Instant::now() + MINUTE;
    while Instant::now() < end {
        let l = w.cli(MINUTE, &["agent", "list", "--agent", "deepseek", "-o", "json"]).json();
        if let Some([a]) = l["agents"].as_array().map(Vec::as_slice)
            && let Some(models) = a["models"].as_array().filter(|m| !m.is_empty())
        {
            return models.iter().filter_map(|m| m["name"].as_str()).map(Into::into).collect();
        }
        std::thread::sleep(secs(1));
    }
    vec![]
}

pub(super) fn lists(w: &OwnerMac, models: [&str; 2]) {
    let names = dsh_models(w);
    if !models.iter().all(|m| names.iter().any(|n| n == m)) {
        fatal!(w.t, "DSH's models before any session: {names:?}");
    }
}

/// On a machine where no DSH session has run, DSH's models are listed all the
/// same (工单 #166), found by a probe session that runs no turn and is closed
/// at once, not the default model alone with "send a first message".
pub fn TestDSHModelsBeforeASession(t: &T) {
    let log = join(&[&t.temp_dir(), "acp.log"]);
    let own = [
        format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
        format!("FAKE_ACP_LOG={log}"),
    ];
    let acp = ["FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=v4-flash,v4-pro", "FAKE_ACP_PRESETS="];
    let w = OwnerMac::with_agents(t, &concat(&own, &acp), &["deepseek"]);
    lists(&w, ["v4-flash", "v4-pro"]);
    let calls = read(t, &log);
    if !calls.contains("session/new") || !calls.contains("session/close") || calls.contains("session/prompt") {
        fatal!(t, "the probe: {calls:?}");
    }
}
