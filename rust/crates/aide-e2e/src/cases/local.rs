use std::time::Duration;

use aide_e2e::*;

/// An agent on a machine's own computer (Claude Code with the CLI on the Mac
/// that runs aided) reaches that machine without the relay: no tunnel through
/// it, and sooner; a machine on another computer is reached through the relay
/// as before. With the relay stopped, the agent still works with this
/// computer's machine (it starts a session, reads it, lists) and is told the
/// others cannot be reached; its inbox, which is at the relay, cannot. A
/// revoked agent is refused all the same.
pub fn TestLocalAgent(t: &T) {
    const ONE_WAY: Duration = millis(150);
    let here = strings(&["AIDE_LOCAL=on", &format!("AIDE_LOCAL_DIR={}", program::short_temp(t))]);
    // The owner's Mac serves its own agents; the server is another computer.
    let env = concat(&["AIDE_FAKE_PROVIDERS=1"], &here);
    let w = OwnerMac::with(t, Setup { env, one_way: ONE_WAY, ..Setup::default() });
    let vps = w.add_vps(&strings(&["AIDE_FAKE_PROVIDERS=1"]));
    w.add_project(&vps.id, "site", &git_repo(t, &[("README.md", "# site\n")]));

    // The agent on the Mac itself, and as on another computer.
    let here_env = concat(&w.cli_env, &here);
    let on_mac = |args: &[&str]| w.cli_as(&here_env, MINUTE, args);
    let away = |args: &[&str]| w.cli(MINUTE, args);
    let ok = |args: &[&str]| on_mac(args).must(t, args.join(" "), 0, &[]);
    let start_on_mac = |prompt: &str| {
        let r =
            on_mac(&["session", "start", "--project", "owner-mac/demo", "-o", "json", "--wait", "--prompt", prompt]);
        (SessionJson::first(&r.stdout), r)
    };
    let tunnels = || metric(t, &w.relay_debug, "aide_relay_tunnels_total");

    // The agent as on another computer: through the relay.
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say hi"]);
    if r.code != 0 || s.status != "idle" {
        fatal!(t, "start: {r:?}");
    }
    let before = tunnels();
    if before == 0 {
        t.fatal("an agent on another computer made no tunnel through the relay");
    }

    // On the Mac itself: no tunnel through the relay for the Mac's machine,
    // one for the server's.
    let (h, r) = start_on_mac("say here");
    if r.code != 0 || h.status != "idle" {
        fatal!(t, "a session started from the Mac itself: {r:?}");
    }
    let get = ["session", "get", &h.session_id];
    ok(&get);
    ok(&["session", "events", &h.session_id]);
    let more = tunnels() - before;
    if more != 0 {
        fatal!(t, "{more} tunnels through the relay for the Mac's own machine");
    }
    on_mac(&["project", "list"]).must(t, "projects", 0, &["owner-mac/demo", "vps-1/site"]);
    let more = tunnels() - before;
    if more != 1 {
        fatal!(t, "{more} tunnels more after listing, want 1: the server's");
    }

    // And sooner than through the relay (neither with a link, to compare
    // the ways alone).
    let time = |env: &[String]| {
        let env = concat(env, &["AIDE_LINK=off"]);
        best_of_3(|| drop(w.cli_as(&env, MINUTE, &get).must(t, "session get", 0, &[])))
    };
    let (far, near) = (time(&w.cli_env), time(&here_env));
    let saved = (far.as_secs_f64() - near.as_secs_f64()) / (2 * ONE_WAY).as_secs_f64();
    t.log(format_args!(
        "session get: {far:.1?} through the relay, {near:.1?} on the Mac itself: {saved:.1} round trips saved"
    ));
    if saved < 1.5 {
        error!(t, "the local way saved {saved:.1} round trips, want about 2");
    }

    // The relay stopped: the Mac's own machine can still be used.
    w.relay().stop();
    let mut started = Default::default();
    let took = timed(|| started = start_on_mac("say offline"));
    let (off, r) = started;
    if r.code != 0 || off.status != "idle" || !r.stderr.contains("the relay cannot be reached") {
        fatal!(t, "a session started with the relay stopped: {r:?}");
    }
    t.log(format_args!("with the relay stopped: a session started and finished in {took:.1?}"));
    let get = ["session", "get", &off.session_id];
    let get_json = ["session", "get", &off.session_id, "-o", "json"];
    let r = ok(&get_json);
    if SessionJson::first(&r.stdout).session_id != off.session_id {
        fatal!(t, "session get with the relay stopped: {r:?}");
    }
    on_mac(&["session", "list"]).must(t, "session list with the relay stopped", 0, &[&off.session_id]);
    let r = on_mac(&["project", "list"]).must(t, "project list with the relay stopped", 0, &["owner-mac/demo"]);
    if r.stdout.contains("vps-1/site") {
        fatal!(t, "project list with the relay stopped: {r:?}");
    }
    // The server, and the inbox: not without the relay.
    on_mac(&["session", "start", "--project", "vps-1/site", "--prompt", "say hi"]).must(
        t,
        "a session on the server with the relay stopped",
        4,
        &[],
    );
    let r = on_mac(&["message", "list"]);
    if r.code == 0 {
        fatal!(t, "the inbox with the relay stopped: {r:?}");
    }
    // An agent on another computer: nothing, as before.
    let r = away(&get);
    if r.code != 4 && r.code != 1 {
        fatal!(t, "an agent on another computer with the relay stopped: {r:?}");
    }

    // Revoked (the Mac's machine knows): refused on the Mac itself too, with
    // the relay back and without.
    w.start_relay();
    eventually(t, secs(30), "the Mac back on the relay", || away(&["project", "list"]).code == 0);
    eventually(t, secs(30), "the agent revoked, once the owner's app is back on the relay too", || {
        let clients = w.app().list_clients(Default::default()).unwrap_or_default().clients;
        let [bot] = &clients[..] else { return false };
        let req = lv1::RevokeClientRequest { grant_id: bot.grant_id.clone(), ..Default::default() };
        w.app().revoke_client(req).is_ok()
    });
    eventually(t, secs(15), "the revoked agent told so", || {
        let r = on_mac(&get_json);
        r.code == 3 && r.stdout.contains(r#""revoked""#)
    });
    w.relay().stop();
    let r = on_mac(&get);
    if r.code == 0 {
        fatal!(t, "a revoked agent read a session with the relay stopped: {r:?}");
    }
}
