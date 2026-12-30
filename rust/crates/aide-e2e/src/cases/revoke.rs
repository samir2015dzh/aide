use std::collections::HashMap;

use aide_e2e::*;

/// A revoked personal agent disappears from the owner's list and is still
/// refused. Removing a machine revokes the agents that could use only that
/// machine, and drops it from the scope of the others. Both hold after the
/// relay restarts.
pub fn TestRevokedAgentsLeaveTheList(t: &T) {
    let w = OwnerMac::fake(t); // "bot": every machine
    let mac = w.machine_id.as_str();
    let other = format!("m_{}", "b".repeat(24)); // a machine that is not removed
    let pair = |name: &str, machines: &[&str]| {
        w.add_agent(name, Some(lv1::GrantSpec { machine_ids: strings(machines), ..Default::default() }))
    };
    let only_mac = pair("only-mac", &[mac]);
    pair("mac-and-other", &[mac, &other]);

    let listed = || -> HashMap<String, lv1::Client> {
        let all = w.app().list_clients(Default::default()).or_fatal(t, "clients").clients;
        all.into_iter().map(|c| (c.label.clone(), c)).collect()
    };
    let refused = |name: &str, env: &[String]| {
        eventually(t, secs(30), &format!("{name} refused as revoked"), || {
            let r = w.cli_as(env, secs(30), &["project", "list"]);
            r.code == 3 && r.stderr.contains("aide auth login")
        });
    };
    let before = listed();
    if before.len() != 3 || !before.contains_key("bot") {
        fatal!(t, "listed before: {before:?}");
    }

    // Revoking an agent forgets it; the revocation still refuses it.
    let req = lv1::RevokeClientRequest { grant_id: before["bot"].grant_id.clone(), ..Default::default() };
    w.app().revoke_client(req).or_fatal(t, "revoke bot");
    let l = listed();
    if l.contains_key("bot") || l.len() != 2 {
        fatal!(t, "listed after revoking bot: {l:?}");
    }
    refused("bot", &w.cli_env);

    // Removing the Mac revokes the agent that could use only the Mac, and
    // drops the Mac from the other's scope.
    let req = lv1::RemoveMachineRequest { machine_id: mac.into(), ..Default::default() };
    w.app().remove_machine(req).or_fatal(t, "remove the Mac");
    let check = |when: &str| {
        let l = listed();
        if l.len() != 1 || !l.get("mac-and-other").is_some_and(|c| c.spec.machine_ids == [other.as_str()]) {
            fatal!(t, "{when}: listed {l:?}, want only mac-and-other, for {other} only");
        }
    };
    check("after removing the Mac");
    refused("only-mac", &only_mac);

    w.restart_relay();
    eventually(t, secs(30), "owner back on the relay", || w.app().list_clients(Default::default()).is_ok());
    check("after the relay restarted");
    refused("bot", &w.cli_env);
}
