use aide_e2e::local::block_for;
use aide_e2e::*;

use super::agentupdate::updating_codex;

/// An agent CLI update the owner's app stops waiting for goes on to its end
/// on the machine, instead of being killed half way (工单 #239 M-02).
pub fn TestAgentUpdateOutlivesItsCaller(t: &T) {
    t.unix_only("a shell script stands in for Codex");
    let (codex, version) = updating_codex(t, r#"sleep 3; echo 0.171.0 > "$d/version""#);
    let w = OwnerMac::with_agents(t, &[format!("AIDE_CODEX_BIN={codex}")], &["codex"]);
    w.wait_agent(MINUTE, "codex checked", "codex", |a| a.version == "0.170.0");
    let req =
        lv1::UpdateMachineAgentRequest { machine_id: w.machine_id.clone(), name: "codex".into(), ..Default::default() };
    if let Some(Ok(res)) = block_for(secs(1), w.app().client.update_machine_agent(req)) {
        fatal!(t, "the update ended within a second: {:?}", res.into_owned());
    }
    eventually(t, secs(30), "the update done all the same", || read(t, &version) == "0.171.0\n");
}
