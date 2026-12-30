use std::collections::HashMap;

use aide_e2e::*;

/// From one of the owner's devices (the server signs the order), the owner
/// erases Aide everywhere (docs/erase-everything.md). The other device, a Mac
/// that is only a machine, a machine on a server and the agent each erase
/// themselves when the relay refuses them; a machine that was off does so
/// when it next starts. A worktree with uncommitted changes is kept, a clean
/// one is not. The relay can be claimed again, and the Mac set up from
/// scratch.
pub fn TestEraseEverything(t: &T) {
    let env = ["AIDE_FAKE_PROVIDERS=1"];
    // Homes of a her on the Mac and on the servers. Aide no longer has Her,
    // so she was never on on any of these machines: erasing everything must
    // leave them alone (a machine where she was on once erases hers: the
    // machine package's TestEraseHer).
    let hers = || {
        let home = join(&[&t.temp_dir(), "her"]);
        std::fs::create_dir_all(join(&[&home, "bots"])).or_fatal(t, "a her");
        write(t, &join(&[&home, ".her-home"]), ""); // as her marks a home she makes
        let env = concat(&env, &[&format!("HER_HOME={home}"), "HER_CREDENTIAL_STORE=file"]);
        (home, env)
    };
    let (her_mac, mac_env) = hers();
    let (her_vps, vps_env) = hers();
    let w = OwnerMac::new(t, &mac_env);
    let app = w.app();

    // Two sessions on the Mac's machine: one leaves its worktree with
    // uncommitted changes, the other leaves it clean.
    let worktree_of = |prompt: &str| {
        let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", prompt]);
        let dir = w.worktree(&s.session_id);
        if s.status != "idle" || !exists(&dir) {
            fatal!(t, "the session {prompt:?}: {r:?}");
        }
        dir
    };
    let dirty = worktree_of("say working");
    write(t, &join(&[&dirty, "unsaved.txt"]), "work in progress\n");
    let clean = worktree_of("say done");

    // Machines on servers: vps-on runs, vps-off is off when the owner erases
    // everything. vps-late and the agent late are logged in, and never used
    // again until the owner is a new one: the erase never reaches them.
    let data = |name: &str| join(&[&w.tmp, name]);
    for name in ["vps-on", "vps-off", "vps-late"] {
        w.login_machine(name, &data(name), &env, &[]);
    }
    let late_agent = w.add_agent("late", None);
    // On a Mac the app's owner shares the data directory: it stays.
    let apps_own = join(&[&data("vps-on"), "owner", "profiles", "p1", "owner.db"]);
    write(t, &apps_own, "another owner");
    let erased = |name: &str| {
        if exists(&join(&[&data(name), "machine"])) {
            fatal!(t, "{name} kept its machine");
        }
    };
    let run_vps = |name: &str| w.run_machine(name, &data(name), &vps_env);
    let (vps_on, vps_off, vps_late) = (run_vps("vps-on"), run_vps("vps-off"), run_vps("vps-late"));
    eventually(t, secs(30), "the servers online", || {
        ["vps-on", "vps-off", "vps-late"].iter().all(|name| app.online(name))
    });
    vps_off.stop();
    vps_late.stop();
    // A Mac that is only a machine, and a second device of the owner's.
    let (mac3, _) = w.other_mac("mac3", &env);
    let home = app.status(t);
    w.log_in_machine_only(&mac3, &home, "mac3");
    let (mac2, _) = w.other_mac("mac2", &env);
    let req = lv1::LogInRequest {
        relay_url: home.relay_url.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "mac2".into(),
        platform: "macos".into(),
        ..Default::default()
    };
    mac2.log_in(req).or_fatal(t, "log mac2 in");
    eventually(t, secs(30), "mac2 sees the machines", || {
        mac2.list_machines(Default::default()).is_ok_and(|r| r.machines.len() == 5)
    });

    // What it would erase, shown before asking: each device, machine and
    // agent once (the Mac's own machine is the Mac), with who is online.
    eventually(t, secs(30), "the Mac lists mac2 among the devices", || {
        app.list_devices(Default::default()).is_ok_and(|r| r.devices.len() == 2)
    });
    let preview = app.erase_status(Default::default()).or_fatal(t, "what it would erase").items;
    // What it is, whether it is this device, and whether it is online.
    let shown: Vec<_> = preview.iter().map(|i| (format!("{}/{}", i.kind, i.name), i.this_device, i.online)).collect();
    let want = [
        ("device/test-mac", true, false),
        ("device/mac2", false, false),
        ("machine/mac3", false, true),
        ("machine/vps-late", false, false),
        ("machine/vps-off", false, false),
        ("machine/vps-on", false, true),
        ("agent/bot", false, false),
        ("agent/late", false, false),
    ];
    if shown != want.map(|(name, this, online)| (name.to_string(), this, online)) || preview.iter().any(|i| i.done) {
        fatal!(t, "preview: {preview:?}");
    }

    // Erase everything, from the Mac: the server signs the order.
    let before = w.signs();
    let erase_id = app.erase_everything(Default::default()).or_fatal(t, "erase everything").erase_id;
    let signed = w.signs() - before;
    if signed != 1 {
        fatal!(t, "erasing signed {signed} times");
    }
    // Asked again (a second click) while erasing: refused, nothing signed.
    let again = app.erase_everything(Default::default());
    refused(t, "erasing twice", again, ErrorCode::FailedPrecondition, "");
    // The agent learns it at its next command, and forgets its pairing.
    let r = w.cli(secs(30), &["project", "list"]);
    r.must_err(t, "the agent after the erase", 3, &["the owner erased everything"]);
    if exists(&join(&[&w.tmp, "agent", "state.json"])) {
        t.fatal("the agent kept its pairing");
    }

    // The Mac shows each one erasing; vps-off stays to do.
    let status = || -> HashMap<String, lv1::EraseItem> {
        let req = lv1::EraseStatusRequest { erase_id: erase_id.clone(), ..Default::default() };
        let items = app.erase_status(req).or_fatal(t, "the erase's status").items;
        items.into_iter().map(|i| (format!("{}/{}", i.kind, i.name), i)).collect()
    };
    eventually(t, MINUTE, "the others erasing", || {
        let items = status();
        ["device/mac2", "machine/vps-on", "machine/mac3", "agent/bot"]
            .iter()
            .all(|k| items.get(*k).is_some_and(|i| i.done))
    });
    let items = status();
    if items.len() != 8
        || !items.get("device/test-mac").is_some_and(|i| i.this_device && !i.done)
        || !items.get("machine/vps-off").is_some_and(|i| !i.done)
    {
        fatal!(t, "erase items: {items:?}");
    }
    let code = vps_on.wait(t, secs(30));
    if code != 0 {
        fatal!(t, "vps-on exited {code}: {}", vps_on.output());
    }
    erased("vps-on");
    if read(t, &apps_own) != "another owner" {
        t.fatal("erasing the machine erased the app's owner too");
    }

    // The Mac erases itself last, and opens empty, saying what was done.
    app.finish_erase(Default::default()).or_fatal(t, "finish the erase");
    let st = app.status(t);
    let e = &st.erased;
    if st.initialized
        || e.erase_id != erase_id
        || e.pending != ["vps-late", "vps-off", "late"]
        || e.kept_worktrees.len() != 1
    {
        fatal!(t, "the Mac after erasing: {st:?}");
    }
    let kept = &e.kept_worktrees[0];
    let unsaved = read(t, &join(&[kept, "unsaved.txt"]));
    if unsaved != "work in progress\n" {
        fatal!(t, "the kept worktree {kept}: {unsaved:?}");
    }
    if exists(&clean) || exists(&dirty) {
        fatal!(t, "left: the clean worktree {}, the dirty one where it was {}", exists(&clean), exists(&dirty));
    }
    let out = git(t, kept, &["status", "--porcelain"]);
    if !out.contains("unsaved.txt") {
        fatal!(t, "the kept worktree is no longer a worktree: {out:?}");
    }
    let ms = app.list_machines(Default::default());
    refused(t, "listing machines after erasing", ms, ErrorCode::FailedPrecondition, "");
    for her in [&her_mac, &her_vps] {
        if !exists(her) {
            fatal!(t, "a her where Her was never on is gone: {her}");
        }
    }

    // The other device and the machine-only Mac erased themselves.
    eventually(t, secs(30), "mac2 erased", || {
        let st = mac2.get_status(Default::default()).ok();
        st.is_some_and(|st| !st.initialized && st.erased.erase_id == erase_id && st.erased.by == "test-mac")
    });
    eventually(t, secs(30), "mac3 erased", || {
        let st = mac3.get_status(Default::default()).ok();
        st.is_some_and(|st| !st.machine_only && !st.initialized && st.erased.is_set())
    });
    // vps-off, started again, learns it then.
    let vps_off = run_vps("vps-off");
    let code = vps_off.wait(t, MINUTE);
    if code != 0 || !vps_off.output().contains("The owner erased everything") {
        fatal!(t, "vps-off exited {code}: {}", vps_off.output());
    }
    erased("vps-off");

    // A cold start: the server can be set up again, and the Mac with it.
    let relay = join(&[&w.tmp, "relay"]);
    let code = run(t, NO_ENV, secs(10), &w.program("aide-relay"), &["setup-code", "--data-dir", &relay]);
    let req = lv1::SetupRequest {
        relay_url: home.relay_url.clone(),
        setup_code: code.stdout.trim().into(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "test-mac".into(),
        ..Default::default()
    };
    let owner_id = app.setup(req).or_fatal(t, "setting up again").owner_id;
    if owner_id == home.owner_id {
        t.fatal("set up again as the erased owner");
    }
    let st = app.status(t);
    if !st.initialized || st.erased.is_set() {
        fatal!(t, "status once set up again: {st:?}");
    }

    // Those the erase never reached log in to the new owner as they are:
    // their old owner is gone from the server, nothing to log out of first.
    let log_in = |what: &str, bin: &str, env: &[String], args: &[&str]| {
        let r = run(t, &concat(env, &login_env()), secs(30), &w.program(bin), args);
        if r.code != 0 || !r.both().contains("is gone from its server (it erased everything)") {
            fatal!(t, "{what} logging in again: {r:?}");
        }
    };
    let url = home.relay_url.as_str();
    log_in("the late agent", "aide", &late_agent, &["auth", "login", url, "--name", "late"]);
    let args = ["login", url, "--name", "vps-late", "--no-service", "--data-dir", &data("vps-late")];
    log_in("vps-late", "aided", &strings(&env), &args);
}

/// `aided erase` on a server erases its machine only: not while it runs, then
/// unpaired (its owner's devices stop listing it) and its data gone. On one
/// of the owner's devices it says where to erase everything instead.
pub fn TestEraseThisMachine(t: &T) {
    let env = ["AIDE_FAKE_PROVIDERS=1"];
    let w = OwnerMac::new(t, &env);
    let data = join(&[&w.tmp, "vps-1"]);
    w.login_machine("vps-1", &data, &env, &[]);
    let vps = w.run_machine("vps-1", &data, &env);
    let listed = || w.machines().map(|ms| ms.iter().any(|m| m.machine_name == "vps-1"));
    eventually(t, secs(30), "vps-1 online", || listed() == Some(true));
    let erase =
        |within, data: &str| run(t, NO_ENV, within, &w.program("aided"), &["erase", "--yes", "--data-dir", data]);
    let refuses = |what: &str, data: &str, why: &str| {
        let r = erase(secs(30), data);
        if r.code == 0 || !r.stderr.contains(why) {
            fatal!(t, "{what}: {r:?}");
        }
    };

    refuses("erasing a running machine", &data, "stop `aided run` here first");
    vps.stop();
    erase(MINUTE, &data).must(t, "erase", 0, &["“vps-1”", "✓ Aide on this computer is erased"]);
    if exists(&join(&[&data, "machine"])) {
        t.fatal("the machine kept");
    }
    eventually(t, secs(30), "vps-1 gone from the owner's machines", || listed() == Some(false));

    // One of the owner's devices (this Mac's owner role) erases everything
    // instead, in the app.
    let own = join(&[&w.tmp, "owner-mac"]);
    refuses("erase on one of the owner's devices", &own, "erase Aide on all your devices in the app");
}
