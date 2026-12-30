use aide_cli::public::public_client;
use aide_e2e::program::short_temp;
use aide_e2e::*;
use aide_identity::{Signer as _, SoftwareKey, marshal_public_key};

/// A machine's configuration as a file (borrowed item 17,
/// docs/machine-ops.md §6) with real binaries: the owner, in a shell on a
/// server, exports its workspace roots and projects (through its running
/// service); a dry run on a clean server changes nothing; apply restores them
/// there (its service stopped), and its export is the same file; applying
/// again changes nothing; an agent then works in the restored project. Agent
/// defaults the owner set from the app are in the file, but a shell applies
/// none: it names them, refused with kind denied.
pub fn TestConfigExportApply(t: &T) {
    let env = ["AIDE_FAKE_PROVIDERS=1"];
    let w = OwnerMac::fake(t);
    let daemon = w.program("aided");
    let aided = |data: &str, args: &[&str]| run(t, NO_ENV, MINUTE, &daemon, &[args, &["--data-dir", data]].concat());
    let export = |data: &str| aided(data, &["config", "export"]);
    // Runs a machine's service.
    let serve = |name: &str, data: &str| {
        w.run_machine(name, data, &env);
        eventually(t, secs(30), &format!("{name} online"), || {
            w.machines().unwrap_or_default().iter().any(|m| m.machine_name == name && m.online)
        });
    };
    let root = join(&[&t.temp_dir(), "code"]);
    let (app, notes) = (join(&[&root, "app"]), join(&[&root, "notes"]));
    std::fs::create_dir_all(&notes).or_fatal(t, &notes);
    git_repo_at(t, &app, &[("README.md", "# app\n")]);

    // The first server, set up by hand, its service running.
    let (old, fresh) = (join(&[&w.tmp, "old"]), join(&[&w.tmp, "fresh"]));
    let old_id = w.login_machine("old", &old, &env, &[]);
    serve("old", &old);
    for args in [
        &["roots", "set", &root][..],
        &["project", "add", &app, "--agents", "claude"],
        &["project", "add", &notes, "--in-place"],
    ] {
        let r = aided(&old, args);
        if r.code != 0 {
            fatal!(t, "{args:?}: {r:?}");
        }
    }
    let exported = export(&old);
    let has = ["id: app", "workspace: in_place", "- claude", "workspace_roots:"];
    if exported.code != 0 || !has.iter().all(|x| exported.stdout.contains(x)) {
        fatal!(t, "export: {exported:?}");
    }
    let file = join(&[&t.temp_dir(), "aide-machine.yaml"]);
    write(t, &file, &exported.stdout);

    // A clean server: a dry run says what would change, and changes nothing.
    w.login_machine("fresh", &fresh, &env, &[]);
    let before = export(&fresh);
    let apply = |more: &[&str]| aided(&fresh, &[&["config", "apply", "-f", &file], more].concat());
    let dry = apply(&["--dry-run"]);
    let says = ["projects app (would add)", "workspace_roots (would update)", "nothing was changed"];
    if dry.code != 0 || !says.iter().all(|x| dry.stdout.contains(x)) {
        fatal!(t, "dry run: {dry:?}");
    }
    let r = export(&fresh);
    if r.stdout != before.stdout {
        fatal!(t, "the dry run changed the machine:\n{}", r.stdout);
    }

    // Applied: the same file comes out; again, nothing changes.
    let r = apply(&["-o", "json"]);
    let doc = json_doc(t, &r);
    let changes = &doc["config_apply"]["changes"];
    if r.code != 0 || doc["ok"] != true || changes.as_array().map(Vec::len) != Some(3) || changes[1]["applied"] != true
    {
        fatal!(t, "apply: {r:?}");
    }
    let r = export(&fresh);
    if r.stdout != exported.stdout {
        fatal!(t, "exported after apply:\n{}\nwant:\n{}", r.stdout, exported.stdout);
    }
    let r = apply(&[]);
    if r.code != 0 || !r.stdout.contains("nothing to change") {
        fatal!(t, "applied again: {r:?}");
    }

    // An agent works in the restored project.
    serve("fresh", &fresh);
    let (s, r) = w.start_session(MINUTE, &["--project", "fresh/notes", "--wait", "--prompt", "say restored"]);
    if r.code != 0 || s.session_id.is_empty() {
        fatal!(t, "a session in the restored project: {r:?}");
    }

    // Agent defaults from the app are exported; a shell applies none.
    let defaults = iv1::AgentDefaults { agent: "claude".into(), model: "opus".into(), ..Default::default() };
    let req = lv1::SetAgentDefaultsRequest { machine_id: old_id, defaults: defaults.into(), ..Default::default() };
    w.app().set_agent_defaults(req).or_fatal(t, "the agent's defaults");
    let r = export(&old);
    if !r.stdout.contains("agent_defaults:") || !r.stdout.contains("model: opus") {
        fatal!(t, "export with agent defaults: {r:?}");
    }
    write(t, &file, &r.stdout);
    let r = apply(&["-o", "json"]);
    let e = &json_doc(t, &r)["error"];
    let says = |field: &str, what: &str| e[field].as_str().is_some_and(|x| x.contains(what));
    if r.code != 3 || e["kind"] != "denied" || !says("hint", "Aide app") || !says("message", "agent_defaults claude") {
        fatal!(t, "agent defaults from a shell: {r:?}");
    }
    let r = export(&fresh);
    if r.stdout.contains("model: opus") {
        fatal!(t, "a shell changed the agent defaults:\n{}", r.stdout);
    }
    let r = apply(&[]);
    if r.code != 3 || !r.stderr.contains("Hint: Set them in the Aide app") {
        fatal!(t, "text: {r:?}");
    }
}

/// A new server's setup code lasts what aide-relay serve --setup-code-ttl
/// says. Expired, the app's 设置新的服务器 is refused with what to do;
/// aide-relay setup-code prints a new one, the old one is refused still, and
/// the new one sets the server up. A server set up has no setup code any
/// more, and its owner logs in as before after a restart.
pub fn TestSetupCodeExpires(t: &T) {
    let (bin, tmp) = (bin_dir(t), t.temp_dir());
    let (relay_bin, data) = (program(&bin, "aide-relay"), join(&[&tmp, "relay"]));
    let addr = format!("127.0.0.1:{}", free_port(t));
    let kept = ["--data-dir", &data, "--setup-code-ttl", "3s"];
    let serve = || {
        let relay = start(t, "relay", NO_ENV, &relay_bin, &[&["serve", "--listen", &addr], &kept[..]].concat());
        eventually(t, secs(20), "relay up", || relay.output().contains("relay listening"));
        relay
    };
    let relay = serve();
    if !relay.output().contains("valid until") {
        fatal!(t, "the relay did not say until when its setup code is taken:\n{}", relay.output());
    }
    let setup_code = || {
        let r = run(t, NO_ENV, secs(10), &relay_bin, &[&["setup-code"], &kept[..]].concat());
        (r.stdout.trim().to_string(), r)
    };
    let new_code = || {
        let (code, r) = setup_code();
        if r.code != 0 {
            fatal!(t, "setup-code: {r:?}");
        }
        code
    };
    let stale = new_code();
    std::thread::sleep(secs(4));

    let sock = join(&[&short_temp(t), "o.sock"]);
    let owner = ["run", "--owner", "--data-dir", &join(&[&tmp, "owner"]), "--socket", &sock];
    start(t, "owner", NO_ENV, &program(&bin, "aided"), &owner);
    let app = Local::connect(t, &sock);
    let url = format!("http://{addr}");
    let set_up = |code: &str| {
        let req = lv1::SetupRequest {
            relay_url: url.clone(),
            setup_code: code.into(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            label: "test-mac".into(),
            ..Default::default()
        };
        app.setup(req).map_err(|e| e.to_string())
    };
    let r = set_up(&stale);
    if !r.as_ref().is_err_and(|e| e.contains("expired") && e.contains("aide-relay setup-code")) {
        fatal!(t, "an expired setup code: {r:?}");
    }
    let next = new_code();
    if next == stale || next.is_empty() {
        fatal!(t, "no new setup code: {next:?}");
    }
    if set_up(&stale).is_ok() {
        fatal!(t, "the old setup code set the server up");
    }
    set_up(&next).or_fatal(t, "the new setup code");
    let (code, r) = setup_code();
    if code != "already set up" {
        fatal!(t, "setup-code once set up: {r:?}");
    }

    // Set up, the time passing and a restart change nothing for the owner.
    relay.stop();
    std::thread::sleep(secs(4));
    let relay = serve();
    if relay.output().contains("Setup code") {
        fatal!(t, "a server set up printed a setup code:\n{}", relay.output());
    }
    let key = SoftwareKey::generate();
    let joiner = rv1::Joiner {
        kind: rv1::JoinKind::JOIN_KIND_AGENT.into(),
        public_key: marshal_public_key(&key.public()),
        label: "agent".into(),
        ..Default::default()
    };
    let req = rv1::LogInRequest {
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        joiner: joiner.into(),
        ..Default::default()
    };
    let public = public_client(&aide_peer::Connector::Network, &url);
    block(public.log_in(req)).or_fatal(t, "logging in after the setup code's time and a restart");
}
