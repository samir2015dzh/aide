use aide_e2e::*;

/// The roster (docs/agent-messages.md §15): an agent reads, in one list,
/// everyone and every session a message can go to: itself, connected, with
/// when a message reaches it; the sessions on the machines it reaches, by
/// <machine>/<session name>, with their state and what they are doing; the
/// coding agents the owner paused. It writes to a session by that name, or by
/// the session's name alone while only one has it, and the answer says what
/// became of the message and when it is read. Two sessions of one name are
/// told apart by -2; writing to many at once is refused.
pub fn TestRoster(t: &T) {
    let w = OwnerMac::fake(t);
    let session = |title: &str, prompt: &str| {
        let (s, r) = w.start_session(secs(30), &["--title", title, "--prompt", prompt]);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        s.session_id
    };
    let roster = || {
        let r = w.cli(secs(30), &["roster", "-o", "json"]);
        if r.code != 0 || !r.json().is_object() {
            fatal!(t, "roster: {r:?}");
        }
        r.json()
    };
    let address = |id: &str| format!("{}/{id}", w.machine_id);

    // A session of its own, titled.
    let first = &session("Fix CI", "say all green");
    eventually(t, secs(30), "the agent itself, with its inbox, and the session listed", || {
        let r = roster();
        // Every entry says which kind it is (工单 #26/#49): a session is the
        // machine's.
        let me = |e: &Value| {
            e["you"] == true
                && e["kind"] == "cli"
                && !text(&e["category"]).is_empty()
                && e["mailable"] == true
                && e["online"] == true
                && e["tier"] == "pull"
        };
        let its = |e: &Value| {
            e["kind"] == "aide_session"
                && e["category"] == "local"
                && e["name"] == "owner-mac/fix-ci"
                && e["address"] == address(first)
                && e["machine"] == "owner-mac"
                && !text(&e["state"]).is_empty()
                && e["tier"] == "push"
        };
        let l = list(&r["endpoints"]);
        l.iter().any(me) && l.iter().any(its)
    });

    // Aide's own command line on a machine (client@<machine>, its name when
    // given none) and a name of no known kind on a machine are connections,
    // not agents (工单 #64, #79): message contacts has them, the roster not,
    // as the apps' roster.
    let connections = ["client@owner-mac", "Notes on owner-mac"];
    for (i, name) in connections.iter().enumerate() {
        w.login_agent(&[format!("AIDE_HOME={}", join(&[&w.tmp, &format!("conn{i}")]))], name, None);
    }
    eventually(t, secs(30), "both among the contacts", || {
        let r = w.cli(secs(30), &["message", "contacts", "-o", "json"]);
        connections.iter().all(|c| r.stdout.contains(&format!("\"{c}\"")))
    });
    for e in list(&roster()["endpoints"]) {
        if ["client@", "Notes on"].iter().any(|c| text(&e["name"]).starts_with(c)) {
            fatal!(t, "a connection on the roster: {e}");
        }
    }

    // The owner pauses Claude Code there: the roster says so.
    let pause = |paused: bool| {
        let (machine_id, agent) = (w.machine_id.clone(), "claude".into());
        let req = lv1::SetAgentPausedRequest { machine_id, agent, paused, ..Default::default() };
        w.app().set_agent_paused(req).or_fatal(t, "pause Claude Code");
    };
    pause(true);
    eventually(t, secs(10), "claude listed paused", || {
        list(&roster()["paused_agents"]).iter().any(|p| p["agent"] == "claude" && p["machine"] == "owner-mac")
    });
    pause(false);

    let send = |to: &str| w.send_message(&w.cli_env, secs(30), &["--to", to, "--message", "say done"]);
    // By <machine>/<session name>, and by the name alone while it is one.
    for to in ["owner-mac/fix-ci", "fix-ci"] {
        let (d, r) = send(to);
        let went = list(&d["message"]["delivery"]);
        if r.code != 0
            || d["message"]["to"] != address(first)
            || went.len() != 1
            || went[0]["result"] != "handed"
            || went[0]["tier"] != "push"
            || text(&went[0]["expect"]).is_empty()
        {
            fatal!(t, "to {to:?}: {r:?}");
        }
        w.wait_status(first, "idle");
    }

    // A second "Fix CI" on the machine: it is fix-ci-2, the first keeps
    // fix-ci, and each is written to by its own name. (One name on two
    // machines is the ambiguity refused: TestSessionByName.)
    let second = &session("fix ci", "say hi");
    eventually(t, secs(30), "the second one named -2", || {
        list(&roster()["endpoints"])
            .iter()
            .any(|e| e["name"] == "owner-mac/fix-ci-2" && text(&e["address"]).ends_with(&format!("/{second}")))
    });
    w.wait_status(second, "idle");
    for (to, id) in [("fix-ci", first), ("owner-mac/fix-ci-2", second)] {
        let (d, r) = send(to);
        if r.code != 0 || d["message"]["to"] != address(id) {
            fatal!(t, "to {to:?}: {r:?}");
        }
        w.wait_status(id, "idle");
    }

    // Writing to many at once: the owner's alone.
    for to in ["*", "owner-mac/*", "repo:acme/site"] {
        let (d, r) = send(to);
        if r.code == 0 || d["error"]["kind"] != "broadcast_owner_only" {
            fatal!(t, "to {to:?}: {r:?}");
        }
    }
}
