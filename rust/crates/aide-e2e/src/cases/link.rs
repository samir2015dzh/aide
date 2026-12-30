use aide_e2e::machines::alive;
use aide_e2e::*;

/// The process serving the link of the agent whose home is home (0: none
/// wrote the lock).
fn link_pid(home: &str) -> i32 {
    let lock = std::fs::read_to_string(join(&[home, "link", "lock"])).unwrap_or_default();
    lock.trim().parse().unwrap_or(0)
}

/// The agents' connections the relay saw come, so far.
fn connected(w: &OwnerMac) -> usize {
    let out = w.relay().output();
    out.lines().filter(|l| l.contains(r#"msg="peer connected""#) && l.contains("role=ROLE_CLIENT")).count()
}

fn signal(pid: i32, sig: i32) {
    if pid > 0 {
        // SAFETY: a plain system call.
        unsafe { libc::kill(pid, sig) };
    }
}

/// An agent's commands share one connection to the relay (docs/cli.md, the
/// link). The first command connects by itself and starts the link; those
/// after it reach the relay and their machines through it: no connection of
/// their own, and round trips fewer than a command that connects by itself.
/// Nothing depends on the link: with it killed a command works as before (and
/// starts another), and a revoked agent is told so. The link ends when no
/// command used it for a while, and with its home.
pub fn TestAgentLink(t: &T) {
    const ONE_WAY: std::time::Duration = millis(150);
    let how = Setup { env: strings(&["AIDE_FAKE_PROVIDERS=1"]), one_way: ONE_WAY, ..Setup::default() };
    let w = OwnerMac::with(t, how);
    let home = join(&[&w.tmp, "agent"]);
    let connected = || connected(&w);
    let cli = |args: &[&str]| w.cli(MINUTE, args).must(t, args.join(" "), 0, &[]);
    let gone = |what: &str, pid: i32, within| eventually(t, within, what, || !alive(pid));

    // The first command: its own connection, and the link it starts.
    let base = connected();
    cli(&["project", "list"]);
    eventually(t, secs(15), "the link connected", || alive(link_pid(&home)) && connected() == base + 2);
    let link = link_pid(&home);

    // Those after it: none of their own.
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say hi"]);
    if r.code != 0 || s.status != "idle" {
        fatal!(t, "start: {r:?}");
    }
    let id = s.session_id.as_str();
    let get = ["session", "get", id];
    for args in [&["project", "list"][..], &get, &["session", "list"], &["message", "list"], &["session", "events", id]]
    {
        cli(args);
    }
    let got = connected() - base;
    if got != 2 {
        fatal!(t, "{got} connections from the agent, want 2: commands after the first made their own");
    }

    // And sooner than a command that connects by itself.
    let off = concat(&w.cli_env, &["AIDE_LINK=off"]);
    let alone = best_of_3(|| drop(w.cli_as(&off, MINUTE, &get).must(t, "session get", 0, &[])));
    let linked = best_of_3(|| drop(cli(&get)));
    let saved = (alone.as_secs_f64() - linked.as_secs_f64()) / (2 * ONE_WAY).as_secs_f64();
    t.log(format_args!(
        "session get: {alone:.1?} by itself, {linked:.1?} through the link: {saved:.1} round trips saved"
    ));
    // The upgrade and the end-to-end handshake, two round trips here; a real
    // relay's TCP and TLS handshakes come on top.
    if saved < 1.5 {
        error!(t, "the link saved {saved:.1} round trips, want about 2");
    }

    // The link killed: the next command works by itself, and starts another.
    let before = connected();
    signal(link, libc::SIGKILL);
    gone("the link gone", link, secs(5));
    cli(&get);
    eventually(t, secs(15), "another link", || {
        let pid = link_pid(&home);
        pid != link && alive(pid) && connected() == before + 2
    });
    cli(&get);
    let got = connected() - before;
    if got != 2 {
        fatal!(t, "{got} connections more, want 2: the new link was not used");
    }

    // A link no command uses ends by itself.
    signal(link_pid(&home), libc::SIGKILL);
    eventually(t, secs(5), "the link gone", || !alive(link_pid(&home)));
    let brief = start(t, "link", &w.cli_env, &w.program("aide"), &["link", "--idle", "2s"]);
    eventually(t, secs(15), "the link serving", || link_pid(&home) == brief.pid() as i32);
    let before = connected();
    cli(&get);
    let got = connected() - before;
    // One: the link's own, if it came after before was read.
    if got > 1 {
        fatal!(t, "{got} connections more: the command did not use the link");
    }
    let code = brief.wait(t, secs(20));
    if code != 0 {
        fatal!(t, "the idle link ended with {code}: {}", brief.output());
    }

    // It ends with its home: another agent's, here.
    let bot2 = w.add_agent("bot2", None);
    let home2 = bot2[0].trim_start_matches("AIDE_HOME=");
    w.cli_as(&bot2, MINUTE, &["project", "list"]).must(t, "project list", 0, &[]);
    eventually(t, secs(15), "the second agent's link", || alive(link_pid(home2)));
    let link2 = link_pid(home2);
    let _ = std::fs::remove_dir_all(home2);
    gone("the link gone with its home", link2, secs(15));

    cli(&["project", "list"]);
    eventually(t, secs(15), "a link again", || alive(link_pid(&home)));
    let link = link_pid(&home);
    let clients = w.app().list_clients(Default::default()).or_fatal(t, "clients").clients;
    let bot = clients.into_iter().find(|c| c.label == "bot").or_fatal(t, "bot is not listed");

    // The owner changes the grant: the command that learns of it works, the
    // link connects anew with the grant its home now holds (the relay and
    // the machines go by the one they were shown), and is used as before.
    let before = connected();
    let spec = lv1::GrantSpec { label: "bot".into(), ttl_days: 3, ..Default::default() };
    let req = lv1::UpdateClientRequest { grant_id: bot.grant_id.clone(), spec: spec.into(), ..Default::default() };
    w.app().update_client(req).or_fatal(t, "change the grant");
    eventually(t, secs(15), "the new grant adopted", || {
        cli(&get);
        cli(&["auth", "status"]).stdout.contains("v2")
    });
    cli(&get);
    let settled = connected();
    cli(&get);
    cli(&["session", "list"]);
    let (got, now) = (connected(), link_pid(&home));
    if got != settled || now != link {
        let more = got - settled;
        fatal!(t, "after the grant changed: {more} connections more, link {now} (was {link}): commands made their own");
    }
    t.log(format_args!("the grant changed: {} connections more until the link was used again", settled - before));

    // Revoked: the command says so, as one that connects by itself does,
    // and the link ends.
    let req = lv1::RevokeClientRequest { grant_id: bot.grant_id, ..Default::default() };
    w.app().revoke_client(req).or_fatal(t, "revoke");
    eventually(t, secs(15), "the revoked agent told so", || {
        let r = w.cli(MINUTE, &["project", "list", "-o", "json"]);
        r.code == 3 && r.stdout.contains(r#""revoked""#)
    });
    gone("the revoked agent's link gone", link, secs(15));
}

/// A command never waits long on its link. One that does not answer (frozen
/// here), and one whose connection to the relay died without a word, so that
/// the command's first calls get no answer: either way the command goes on by
/// itself after a few seconds, and works.
pub fn TestAgentLinkThatFails(t: &T) {
    let w = OwnerMac::fake(t);
    let home = join(&[&w.tmp, "agent"]);
    // The agent reaches the relay over a network of its own.
    let state = join(&[&home, "state.json"]);
    let mut st: Value = serde_json::from_str(&read(t, &state)).or_fatal(t, "the agent's state");
    let network = CutProxy::to_relay(t, st["relay_url"].as_str().unwrap_or_default(), millis(0));
    st["relay_url"] = network.url().into();
    write(t, &state, st.to_string());
    let list = || timed(|| drop(w.cli(MINUTE, &["session", "list"]).must(t, "session list", 0, &[])));

    let base = connected(&w);
    list();
    eventually(t, secs(15), "the link connected", || alive(link_pid(&home)) && connected(&w) == base + 2);
    let link = link_pid(&home);
    // Whether a command makes no connection of its own, the link the same.
    let used = || {
        let before = connected(&w);
        list();
        connected(&w) == before && link_pid(&home) == link
    };
    if !used() {
        t.fatal("the command after the first made a connection of its own");
    }

    // The link frozen: it takes the command's connection and says nothing.
    signal(link, libc::SIGSTOP);
    let took = list();
    signal(link, libc::SIGCONT);
    t.log(format_args!("a frozen link: the command took {took:.1?}"));
    if took < secs(2) || took > secs(15) {
        error!(
            t,
            "with its link frozen the command took {took:.1?}, want the 3 s it waits for it and what a command takes"
        );
    }

    // The link's connection dead without a word, a moment after the relay
    // answered on it: the command's first calls go nowhere.
    list();
    network.drop_connections();
    let took = list();
    t.log(format_args!("a link whose connection died: the command took {took:.1?}"));
    if took < secs(2) || took > secs(20) {
        error!(
            t,
            "with its link's connection dead the command took {took:.1?}, want the 5 s its first calls get and what a command takes"
        );
    }
    // The link notices and connects again: commands go through it as before.
    eventually(t, secs(90), "the link used again", used);
}
