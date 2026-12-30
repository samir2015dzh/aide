use std::time::Duration;

use aide_e2e::mcp::{OauthApp, mcp_address};
use aide_e2e::*;

/// How long everything takes to a far relay, each way. Long enough that a
/// busy machine's jitter (CI: up to ~150 ms a command) stays well under the
/// half round trip the limits allow.
const ONE_WAY: Duration = millis(250);

fn rounds(d: Duration) -> f64 {
    d.as_secs_f64() / (2.0 * ONE_WAY.as_secs_f64())
}

/// Counts the round trips to a far relay that each kind of command waits for:
/// connecting, admission, the grant check, the machine list and the E2E
/// handshake go out together, so a command costs the WebSocket upgrade, one
/// round of all of those, and its own calls.
pub fn TestRelayRoundTrips(t: &T) {
    let mut w = OwnerMac::fake(t);
    // A command that connects by itself, as the first one does and as any
    // does without its link (TestAgentLink times the others).
    w.cli_env.push("AIDE_LINK=off".into());
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say hi"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    let id = s.session_id.as_str();

    // Point the agent at the relay through the proxy.
    let path = join(&[&w.tmp, "agent", "state.json"]);
    let state = || -> Value { serde_json::from_str(&read(t, &path)).or_fatal(t, "the agent's state") };
    let mut st = state();
    let direct = st["relay_url"].as_str().unwrap_or_default().to_string();
    let far = format!("http://{}", delay_proxy(t, &direct["http://".len()..], ONE_WAY));
    let save = |st: &mut Value, relay: &str| {
        st["relay_url"] = relay.into();
        write(t, &path, st.to_string());
    };

    let named = ["session", "start", "--project", "owner-mac/demo", "--prompt", "say hi"];
    let unnamed = ["session", "start", "--project", "demo", "--prompt", "say hi"];
    let get = ["session", "get", id];
    let cases =
        [(&["project", "list"][..], 3.5), (&get, 3.5), (&["session", "list"], 3.5), (&named, 3.5), (&unnamed, 4.5)];
    for (args, max) in cases {
        let mut took = |relay: &str| {
            save(&mut st, relay);
            best_of_3(|| drop(w.cli(MINUTE, args).must(t, args.join(" "), 0, &[])))
        };
        let (near, far) = (took(&direct), took(&far));
        let n = (far.as_secs_f64() - near.as_secs_f64()) / (2.0 * ONE_WAY.as_secs_f64());
        t.log(format_args!("{:<50} {n:4.1} round trips ({far:.0?} far, {near:.0?} near)", args.join(" ")));
        if n > max {
            error!(t, "{args:?}: {n:.1} round trips to the relay, want at most {max:.1}");
        }
    }

    // The last machine list only picks what to connect to early: missing,
    // stale, or warmed with a grant the owner narrowed since (the machine
    // refuses it after the handshake), commands still work.
    let old_grant = st["grant"].clone();
    let works = |st: &mut Value, what: &str| {
        save(st, &far);
        for args in [&named[..], &get, &["project", "list"]] {
            w.cli(MINUTE, args).must(t, format_args!("{what}, {args:?}"), 0, &["owner-mac"]);
        }
        let now = state();
        let ms = now["machines"].as_array().cloned().unwrap_or_default();
        if ms.len() != 1
            || ms[0]["name"] != "owner-mac"
            || ms[0]["id"].as_str().is_none_or(|id| id.starts_with("m_aaaa"))
        {
            fatal!(t, "{what}: machine list not brought up to date: {now}");
        }
        now
    };
    st.as_object_mut().unwrap().remove("machines");
    works(&mut st, "no machine list");
    st["machines"] = json!([{"id": format!("m_{}", "a".repeat(24)), "name": "owner-mac", "online": true}]);
    works(&mut st, "stale machine list");

    let clients = w.app().list_clients(Default::default()).or_fatal(t, "clients").clients;
    let [bot] = &clients[..] else { fatal!(t, "clients: {clients:?}") };
    // Narrower: v1 stops working.
    let spec = lv1::GrantSpec { label: "bot".into(), agents: strings(&["claude"]), ..Default::default() };
    let req = lv1::UpdateClientRequest { grant_id: bot.grant_id.clone(), spec: spec.into(), ..Default::default() };
    w.app().update_client(req).or_fatal(t, "narrow the grant");
    save(&mut st, &direct);
    eventually(t, secs(30), "updated grant", || w.cli(MINUTE, &["auth", "status"]).stdout.contains("updated v1 → v2"));
    st["grant"] = old_grant.clone(); // the agent has not picked it up yet
    if works(&mut st, "grant changed by the owner")["grant"] == old_grant {
        t.fatal("the grant changed by the owner was not picked up");
    }
}

/// Counts the round trips to a far machine that MCP tool calls wait for. The
/// gateway keeps a connection's relay connection and its tunnels from one
/// call to the next: the first call costs the E2E handshake and the call,
/// later ones the call alone. Once the owner changes the grant (a rename),
/// the next call makes a tunnel with the new grant, and the connection goes
/// on.
pub fn TestMCPRoundTrips(t: &T) {
    let relay = RelayServer::with(t, &["--mcp"]);
    // The Mac is far from the relay: its link, which carries the tunnels to
    // its machine, goes through the proxy. The app reaches the relay
    // directly.
    let far = format!("http://{}", delay_proxy(t, &relay.url["http://".len()..], ONE_WAY));
    let sock = join(&[&program::short_temp(t), "o.sock"]);
    let data = join(&[&t.temp_dir(), "owner-mac"]);
    let args = ["run", "--owner", "--data-dir", &data, "--socket", &sock];
    start(t, "owner", &["AIDE_FAKE_PROVIDERS=1"], &program(&bin_dir(t), "aided"), &args).told_on_failure(t);
    let mac = Local::connect(t, &sock);
    let req = lv1::SetupRequest {
        relay_url: far,
        setup_code: relay.setup_code(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "test-mac".into(),
        ..Default::default()
    };
    mac.setup(req).or_fatal(t, "setup");
    let req = lv1::SetLocalMachineRequest { enabled: true, machine_name: "owner-mac".into(), ..Default::default() };
    let machine = mac.set_local_machine(req).or_fatal(t, "its machine").machine_id;
    eventually(t, secs(30), "machine online", || {
        let ms = mac.list_machines(Default::default()).unwrap_or_default().machines;
        ms.len() == 1 && ms[0].online
    });
    mac.new_project(&machine, "demo", &git_repo(t, &[("README.md", "# demo\n")])).or_fatal(t, "a project");

    // An app connects, with the owner's account.
    let mut app = OauthApp::new(t, &mcp_address(t, &mac), "Far app");
    let page = app.authorize();
    let page = app.connect(&page);
    let token = app.finish(&page).access;
    let session = app.session(&token);
    let call = |name: &str, args: &Value| {
        let doc = session.call(name, args.clone());
        if doc["ok"] != true {
            fatal!(t, "{name}: {doc}");
        }
        doc
    };
    let once = |name: &str, args: &Value| timed(|| drop(call(name, args)));
    let best = |name: &str, args: &Value| best_of_3(|| drop(call(name, args)));
    // A call over a kept tunnel waits for its own round trip and the
    // machine's work, well under half another; one that makes a tunnel waits
    // for the handshake's round trip too.
    let check = |what: &str, took: Duration, new_tunnel: bool| {
        let n = rounds(took);
        t.log(format_args!("{what:<55} {n:4.1} round trips ({took:.0?})"));
        if new_tunnel && n < 1.5 {
            error!(t, "{what}: {n:.1} round trips: no handshake with the machine?");
        }
        if !new_tunnel && n > 1.5 {
            error!(t, "{what}: {n:.1} round trips, want 1: the tunnel was not kept");
        }
    };
    let none = Value::Null;
    check("first call (project_list)", once("project_list", &none), true);
    check("project_list again", best("project_list", &none), false);

    let doc = call("session_start", &json!({"project": "demo", "prompt": "say hi"}));
    let Some(id) = doc["session"]["session_id"].as_str() else { fatal!(t, "session_start: {doc}") };
    let get = json!({"session_id": id});
    check("session_get", best("session_get", &get), false);

    // The owner renames the connection: its grant is signed again, and the
    // old version stops working (the relay drops what it admitted with it).
    let clients = mac.list_clients(Default::default()).or_fatal(t, "clients").clients;
    let [c] = &clients[..] else { fatal!(t, "clients: {clients:?}") };
    let req = lv1::RenameClientRequest {
        grant_id: c.grant_id.clone(),
        label: "Far app, renamed".into(),
        ..Default::default()
    };
    mac.rename_client(req).or_fatal(t, "rename the connection");
    check("session_get after the grant changed", once("session_get", &get), true);
    check("session_get again", best("session_get", &get), false);
    let st = session.status();
    if st["state"] != "active" {
        fatal!(t, "the connection after the grant changed: {st}");
    }
    let doc = call("auth_status", &none);
    if !doc.to_string().contains("Far app, renamed") {
        fatal!(t, "auth_status after the grant changed: {doc}");
    }
}
