use aide_e2e::signins::gemini_home;
use aide_e2e::*;
use mv1::AgentLoginState as State;

/// 工单 #238: the owner switches the account a coding agent runs with from
/// the app, never touching its command line. Claude Code's entry says the
/// account it is signed in to; its relogin runs `claude auth logout`, then
/// `claude auth login`, and the entry then says the new account.
/// Antigravity's server names no account (none said); its relogin signs it
/// out with ACP's logout and in afresh, reads the models the new account
/// offers, and says the machine's default model is no longer one of them, at
/// once, on the sign-in's own state.
pub fn TestAgentRelogin(t: &T) {
    let dir = t.temp_dir();
    let at = |name: &str| join(&[&dir, name]);
    let gemini = gemini_home(t);
    let mut env = relogin_env(t, &dir);
    env.push(format!("GEMINI_HOME={gemini}"));
    write(t, &at("models"), "gemini-neon,gemini-hydrogen"); // the first account's
    let w = OwnerMac::for_agents(t, &env, &["claude", "antigravity"]);
    let relogin = |name: &str| {
        let how = lv1::StartMachineAgentLoginRequest { relogin: true, ..Default::default() };
        let l = w.sign_in_agent(name, how);
        if l.state != State::AGENT_LOGIN_STATE_WAITING || !l.relogin {
            fatal!(t, "{name}'s relogin: {l:?}");
        }
        let mut l = Default::default();
        eventually(t, MINUTE, &format!("{name} signed in again"), || {
            l = w.agent_status(name).login.into_option().unwrap_or_default();
            l.state == State::AGENT_LOGIN_STATE_SUCCEEDED
        });
        if !l.relogin {
            fatal!(t, "{name}'s sign-in: {l:?}");
        }
        l
    };

    // Claude Code: the account it says, then another.
    eventually(t, secs(30), "Claude Code's account", || {
        let a = w.agent_status("claude");
        a.signed_in_as == "first@example.com" && a.capabilities.relogin
    });
    relogin("claude");
    let a = w.agent_status("claude");
    if a.signed_in_as != "second@example.com" || !a.logged_in {
        fatal!(t, "after the relogin: {:?}, signed in {}", a.signed_in_as, a.logged_in);
    }
    let log = read(t, &at("log"));
    if log != "auth logout\nauth login\n" {
        fatal!(t, "ran: {log:?}");
    }

    // Antigravity: no account said; another account, without gemini-neon.
    eventually(t, secs(30), "Antigravity signed in, relogin offered", || {
        let a = w.agent_status("antigravity");
        a.logged_in && a.capabilities.relogin && a.signed_in_as.is_empty()
    });
    let defaults =
        iv1::AgentDefaults { agent: "antigravity".into(), model: "gemini-neon".into(), ..Default::default() };
    let req = lv1::SetAgentDefaultsRequest {
        machine_id: w.machine_id.clone(),
        defaults: defaults.into(),
        ..Default::default()
    };
    w.app().set_agent_defaults(req).or_fatal(t, "set the default model");
    write(t, &at("models"), "gemini-hydrogen");
    let _ = std::fs::remove_file(at("methods.log"));
    let l = relogin("antigravity");
    if l.model_gone != "gemini-neon" || l.models_stale {
        fatal!(t, "its sign-in: {l:?}");
    }
    let methods = read(t, &at("methods.log")).split_whitespace().collect::<Vec<_>>().join(" ");
    if !methods.contains("logout authenticate session/new") || methods.contains("prompt") {
        fatal!(t, "its methods: {methods:?}");
    }
    let catalogs = w.agent_status("antigravity").model_catalogs;
    let latest = catalogs.iter().filter(|c| c.state == "known").max_by_key(|c| c.observed_at_unix_ms);
    if !latest.is_some_and(|c| c.models.len() == 1 && c.models[0].id == "gemini-hydrogen") {
        fatal!(t, "the models it offers now: {latest:?}");
    }
    let left = std::fs::read_dir(join(&[&gemini, "antigravity-acp", "conversations"]));
    let left: Vec<_> = left.into_iter().flatten().flatten().map(|e| e.file_name()).collect();
    if !left.is_empty() {
        fatal!(t, "the session its models were read from left in its records: {left:?}");
    }
}

/// The environment of a machine with Claude Code signed in as
/// first@example.com, whose `auth login` signs it in as second@example.com
/// (`auth logout` and `auth login` noted in dir's log), and Antigravity's
/// server (the scripted agent) taking ACP's logout, keeping its sign-in where
/// GEMINI_HOME says and offering the models that dir's models names, its
/// methods noted in dir's methods.log.
pub fn relogin_env(t: &T, dir: &str) -> Vec<String> {
    for (name, text) in [("signed-in", ""), ("email", "first@example.com"), ("next-email", "second@example.com")] {
        write(t, &join(&[dir, name]), text);
    }
    let claude = r#"#!/bin/sh
cd 'DIR'
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f signed-in ]; then echo "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"$(cat email)\"}"; else echo '{"loggedIn":false}'; fi;;
"auth logout") rm -f signed-in; echo "auth logout" >> log;;
"auth login") echo "auth login" >> log; sleep 1; [ -f next-email ] && mv next-email email; touch signed-in;;
esac
"#;
    let antigravity = r#"#!/bin/sh
export FAKE_ACP_AUTH=oauth-personal FAKE_ACP_AUTH_HOME=1 FAKE_ACP_LOGOUT=1 FAKE_ACP_CONFIG=1
export FAKE_ACP_AGY_STORE="$GEMINI_HOME" FAKE_ACP_LOG='DIR/methods.log'
export FAKE_ACP_MODELS="$(cat 'DIR/models')"
exec 'FAKE' "$@"
"#;
    let fake = program(&bin_dir(t), "fakeacp");
    let script = |name: &str, text: &str| {
        let bin = join(&[dir, name]);
        write_script(t, &bin, &text.replace("DIR", dir).replace("FAKE'", &format!("{fake}'")));
        bin
    };
    vec![
        format!("AIDE_CLAUDE_BIN={}", script("claude", claude)),
        format!("AIDE_ANTIGRAVITY_BIN={}", script("antigravity", antigravity)),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
    ]
}
