use aide_e2e::*;

/// The workspace roots (borrowed item 15, docs/machine-ops.md §5) with real
/// binaries: with none set the machine does as before (commands and projects
/// anywhere); the owner sets them on server with `aided roots set`; then an
/// agent's command starts only inside them, through the relay, refused with
/// kind outside_roots for a folder outside, ".." or a link out of a root;
/// the owner's app browses and adds projects only inside them; the project
/// added before stays usable, and `aided roots` names it; cleared, anywhere
/// again.
pub fn TestWorkspaceRoots(t: &T) {
    let env = ["AIDE_FAKE_PROVIDERS=1"];
    let w = OwnerMac::fake(t);
    let app = w.app();
    let cli_env = concat(&w.cli_env, &["AIDE_LOCAL=off"]); // through the relay
    let cli = |args: &[&str]| w.cli_as(&cli_env, MINUTE, args);
    let exec = |dir: &str, args: &[&str]| cli(&[&["machine", "exec", "vps-1", "--workdir", dir], args].concat());
    let data = join(&[&w.tmp, "vps-1"]);
    // The owner, in a shell on the server.
    let aided = |args: &[&str]| run(t, NO_ENV, MINUTE, &w.program("aided"), &[args, &["--data-dir", &data]].concat());
    let base = t.temp_dir();
    let (root, out) = (join(&[&base, "root"]), join(&[&base, "out"]));
    let (inside, outside, old) = (join(&[&root, "app"]), join(&[&out, "app"]), join(&[&out, "old"]));
    for d in [&inside, &outside, &old] {
        std::fs::create_dir_all(d).or_fatal(t, d);
    }

    // A server of the owner's, with a project from before there were roots.
    let vps = w.login_machine("vps-1", &data, &env, &[]);
    aided(&["project", "add", &old, "--in-place"]).must(t, "aided project add", 0, &[]);
    w.run_machine("vps-1", &data, &env);
    eventually(t, secs(30), "vps-1 online", || app.online("vps-1"));

    let clients = app.list_clients(Default::default()).or_fatal(t, "clients").clients;
    let [bot] = &clients[..] else { fatal!(t, "clients: {clients:?}") };
    let spec = lv1::GrantSpec { machine_exec: true, ..(*bot.spec).clone() };
    let req = lv1::UpdateClientRequest { grant_id: bot.grant_id.clone(), spec: spec.into(), ..Default::default() };
    app.update_client(req).or_fatal(t, "the agent may run commands");

    // None set: as before, anywhere.
    aided(&["roots"]).must(t, "aided roots", 0, &["No workspace roots"]);
    eventually(t, secs(30), "exec allowed", || exec(&out, &["--", "echo hi"]).code == 0);
    let browse = |path: &str| {
        let req = lv1::ListMachineFoldersRequest { machine_id: vps.clone(), path: path.into(), ..Default::default() };
        app.list_machine_folders(req)
    };
    browse(&out).or_fatal(t, "browsing without roots");

    // The owner sets the roots on the server; the project from before,
    // outside them, is named and stays.
    let r = aided(&["roots", "set", &root]);
    r.must(t, "aided roots set", 0, &["projects outside them stay usable: old"]);
    aided(&["roots"]).must(t, "aided roots after set", 0, &["root", "! project old"]);

    // Commands: inside run, outside are refused, told why and what to do.
    exec(&inside, &["--", "echo inside"]).must(t, "exec inside", 0, &["inside"]);
    let sep = std::path::MAIN_SEPARATOR;
    let mut escapes = vec![out.clone(), format!("{root}{sep}..{sep}out")];
    let link = join(&[&root, "link"]);
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&out, &link);
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&out, &link);
    match linked {
        Ok(()) => escapes.push(link),
        Err(e) => t.log(format_args!("no symbolic links here ({e}): that escape is left to the unit test")),
    }
    for dir in &escapes {
        let r = exec(dir, &["-o", "json", "--", "echo leaked"]);
        let e = json_doc(t, &r)["error"].take();
        if r.code != 3
            || e["kind"] != "outside_roots"
            || !text(&e["hint"]).contains("aided roots")
            || !text(&e["message"]).contains("workspace roots")
            || r.stdout.contains("leaked\n")
        {
            fatal!(t, "exec in {dir}: {r:?}");
        }
    }
    exec(&out, &["--", "echo leaked"]).must_err(t, "exec outside, text", 3, &["aided roots"]);

    // The owner's app, away from the server: browsing and adding projects
    // inside only.
    let outside_roots = |what: &str, e: Option<ConnectError>| {
        if !e.as_ref().is_some_and(|e| e.message.as_deref().unwrap_or("").contains("workspace roots")) {
            fatal!(t, "{what}: {e:?}");
        }
    };
    outside_roots("browsing outside", browse(&out).err());
    let folders = browse(&root).or_fatal(t, "browsing inside").folders;
    if folders.len() != 1 {
        fatal!(t, "browsing inside: {folders:?}");
    }
    outside_roots("a project outside", app.new_project(&vps, "outside", &outside).err());
    app.new_project(&vps, "inside", &inside).or_fatal(t, "a project inside");
    let r = aided(&["project", "add", &outside, "--in-place"]);
    if r.code == 0 || !r.stderr.contains("workspace roots") {
        fatal!(t, "aided project add outside: {r:?}");
    }

    // The project from before still works.
    let (s, r) = w.start_session(MINUTE, &["--project", "vps-1/old", "--wait", "--prompt", "say still here"]);
    if r.code != 0 || s.session_id.is_empty() {
        fatal!(t, "a session in the project from before the roots: {r:?}");
    }

    // Cleared: anywhere again.
    aided(&["roots", "clear"]).must(t, "aided roots clear", 0, &["cleared"]);
    exec(&out, &["--", "echo again"]).must(t, "exec after clearing", 0, &["again"]);
}
