use aide_e2e::*;

/// 工单 #51, choice A: the owner signs Claude Code's command line in from the
/// app, never opening a terminal. aided starts `claude auth login` on the
/// machine (whose browser the owner would sign in in); while it waits the
/// agent says so; once it ends the agent is checked again and the sign-in
/// succeeded only if it now says signed in. A sign-in that fails says why,
/// one cancelled says so, and one that can't start (no Claude Code here) is
/// refused, never pretended.
#[cfg(unix)]
pub fn TestClaudeLoginFromAide(t: &T) {
    use mv1::AgentLoginState as State;
    let dir = t.temp_dir();
    let claude = join(&[&dir, "claude"]);
    let text = r#"#!/bin/sh
cd 'DIR'
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f signed-in ]; then echo '{"loggedIn":true}'; else echo '{"loggedIn":false}'; fi;;
"auth login") case "$(cat mode)" in
  ok) sleep 1; touch signed-in;;
  fail) echo "Login failed: the browser was closed (sk-ant-oat01-SECRETSECRETSECRETSECRETSECRET)" >&2; exit 1;;
  wait) sleep 60 & wait;; # a child left holding its output, as a browser opener may be
  esac;;
esac
"#;
    write_script(t, &claude, &text.replace("DIR", &dir));
    // What `auth login` does: ok, fail or wait.
    let mode = |m: &str| write(t, &join(&[&dir, "mode"]), m);
    mode("fail");
    let w = OwnerMac::for_agents(t, &[format!("AIDE_CLAUDE_BIN={claude}")], &["claude"]);
    let sign_in = || w.sign_in_agent("claude", Default::default());

    // Fails: why, in its own words, nothing token-like kept.
    let l = sign_in();
    if l.state != State::AGENT_LOGIN_STATE_WAITING {
        fatal!(t, "started: {l:?}");
    }
    let mut l = Default::default();
    eventually(t, secs(30), "the sign-in failed, said why", || {
        l = w.agent_status("claude").login.into_option().unwrap_or_default();
        l.state == State::AGENT_LOGIN_STATE_FAILED && l.detail.contains("the browser was closed")
    });
    if l.detail.contains("SECRET") {
        fatal!(t, "a token-like string kept: {:?}", l.detail);
    }

    // Cancelled while it waits.
    mode("wait");
    sign_in();
    let l = sign_in();
    if l.state != State::AGENT_LOGIN_STATE_WAITING {
        fatal!(t, "asked again while it waits: {l:?}");
    }
    w.sign_in_agent("claude", lv1::StartMachineAgentLoginRequest { cancel: true, ..Default::default() });
    eventually(t, secs(30), "the sign-in cancelled", || {
        w.agent_status("claude").login.state == State::AGENT_LOGIN_STATE_CANCELLED
    });

    // Done in the browser: checked again, signed in.
    mode("ok");
    sign_in();
    eventually(t, secs(30), "signed in", || {
        let a = w.agent_status("claude");
        a.login.state == State::AGENT_LOGIN_STATE_SUCCEEDED && a.logged_in
    });

    // Gone: refused as not installed, nothing started.
    std::fs::remove_file(&claude).or_fatal(t, "remove the stand-in");
    for (agent, want) in [("claude", ErrorCode::NotFound), ("codex", ErrorCode::Unimplemented)] {
        let req = lv1::StartMachineAgentLoginRequest {
            machine_id: w.machine_id.clone(),
            agent: agent.into(),
            ..Default::default()
        };
        refused(t, &format!("{agent}, without it here"), w.app().start_machine_agent_login(req), want, "");
    }
}

/// 工单 #52: an agent's kind is told from its name until the owner sets it;
/// what the owner set wins, everywhere (the apps' list of clients, the roster
/// an agent reads), and survives (it is kept with the grant); cleared, the
/// name tells again.
pub fn TestClientCategory(t: &T) {
    let w = OwnerMac::fake(t);
    let clients = || w.app().list_clients(Default::default()).map(|r| r.clients).unwrap_or_default();
    let grant_id = clients().into_iter().find(|c| c.label == "bot").map(|c| c.grant_id).unwrap_or_default();
    // The agent's kind and machine, as the roster says to itself.
    let me = || {
        let r = w.cli(secs(30), &["roster", "-o", "json"]).must(t, "roster", 0, &[]).json();
        let all = r["endpoints"].as_array().or_fatal(t, "a roster without endpoints");
        let me = all.iter().find(|e| e["you"] == true).cloned().unwrap_or_default();
        let of = |field: &str| me[field].as_str().unwrap_or_default().to_string();
        (of("category"), of("machine"))
    };
    let set = |category: &str, machine_id: &str| {
        w.app().set_client_category(lv1::SetClientCategoryRequest {
            grant_id: grant_id.clone(),
            category: category.into(),
            machine_id: machine_id.into(),
            ..Default::default()
        })
    };

    let (kind, _) = me();
    if kind != "personal" {
        fatal!(t, "bot, by its name: {kind:?}");
    }
    set("local", &w.machine_id).or_fatal(t, "set the kind");
    eventually(t, secs(30), "set: the apps and the roster say local, on its machine", || {
        let is =
            |c: &lv1::Client| c.grant_id == grant_id && c.category == "local" && c.category_machine_id == w.machine_id;
        clients().iter().any(is) && me() == ("local".into(), "owner-mac".into())
    });
    refused(t, "an unknown kind", set("robot", ""), ErrorCode::InvalidArgument, "");
    set("", "").or_fatal(t, "clear the kind");
    eventually(t, secs(30), "cleared: told by its name again", || me().0 == "personal");
}
