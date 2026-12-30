use std::time::{Duration, Instant};

use aide_e2e::*;
use iv1::Workspace;
use regex::Regex;

/// The P1 acceptance scenarios with real binaries: relay, the owner daemon
/// (driven like Aide.app over its Unix socket), a separate execution machine
/// and the agent CLI.
///
/// By default the coding agents are scripted fakes. With AIDE_REAL_CLI=1
/// the machines run this computer's real Claude Code and Codex.
pub fn TestUserJourney(t: &T) {
    let real = env("AIDE_REAL_CLI").as_deref() == Some("1");
    let bin = bin_dir(t);
    let [relay_bin, daemon_bin, cli_bin] = ["aide-relay", "aided", "aide"].map(|p| program(&bin, p));
    let tmp = t.temp_dir();
    let sock_dir = program::short_temp(t);
    let agent_env = if real {
        let path = std::env::var("PATH").unwrap_or_default();
        vec![format!("PATH={path}:/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin")]
    } else {
        strings(&["AIDE_FAKE_PROVIDERS=1"])
    };
    let daemon = |name: &str, args: &[&str]| {
        let p = start(t, name, &agent_env, &daemon_bin, args);
        p.told_on_failure(t);
        p
    };

    // --- Relay (A1) ---------------------------------------------------------
    let listen = format!("127.0.0.1:{}", free_port(t));
    let relay_url = format!("http://{listen}");
    let relay_data = join(&[&tmp, "relay"]);
    let relay = start(t, "relay", NO_ENV, &relay_bin, &["serve", "--data-dir", &relay_data, "--listen", &listen]);
    relay.told_on_failure(t);
    if !relay.until(secs(20), |out, _| out.contains("relay listening")) {
        fatal!(t, "the relay did not start");
    }
    let code = run(t, NO_ENV, secs(10), &relay_bin, &["setup-code", "--data-dir", &relay_data]).stdout;
    let code = code.trim();
    if code.len() != 19 {
        fatal!(t, "setup code {code:?}");
    }

    // --- Owner Mac: aided --owner + the "app" ---------------------------
    let owner_data = join(&[&tmp, "owner-mac"]);
    let sock = join(&[&sock_dir, "o.sock"]);
    let start_owner = |name: &str, data: &str, sock: &str| {
        let p = daemon(name, &["run", "--owner", "--data-dir", data, "--socket", sock]);
        (p, Local::connect(t, sock))
    };
    let (owner, app) = start_owner("owner", &owner_data, &sock);
    // The server keeps the account; the setup code is good once.
    let setup = |account: &str, password: &str| {
        app.setup(lv1::SetupRequest {
            relay_url: relay_url.clone(),
            setup_code: code.into(),
            account: account.into(),
            password: password.into(),
            label: "test-mac".into(),
            platform: "macos".into(),
            ..Default::default()
        })
    };
    let owner_id = setup(ACCOUNT, PASSWORD).or_fatal(t, "setup").owner_id;
    if let Ok(r) = setup("x", "another password") {
        fatal!(t, "second setup must fail: {r:?}");
    }
    let local = lv1::SetLocalMachineRequest { enabled: true, machine_name: "owner-mac".into(), ..Default::default() };
    let mac = app.set_local_machine(local).or_fatal(t, "local machine").machine_id;

    // --- A2: a separate machine logs in with the account ---------------
    // The server is all a machine or an agent is given.
    let vps_data = join(&[&tmp, "vps-1"]);
    let log_in = |auth: &[String]| {
        let args = ["login", &relay_url, "--name", "vps-1", "--no-service", "--data-dir", &vps_data];
        run(t, &concat(&agent_env, auth), secs(30), &daemon_bin, &args)
    };
    let r = log_in(&[format!("AIDE_ACCOUNT={ACCOUNT}"), "AIDE_PASSWORD=wrong password".into()]);
    if r.code == 0 || !r.stderr.contains("wrong account or password") {
        fatal!(t, "a wrong password: {r:?}");
    }
    let r = log_in(&login_env()).must(t, "aided login", 0, &["Logged in as"]);
    if r.both().contains("airing code") {
        fatal!(t, "aided login: {r:?}");
    }
    let start_vps = || daemon("vps-1", &["run", "--data-dir", &vps_data]);
    let vps_proc = start_vps();
    let mut vps = lv1::Machine::default();
    eventually(t, secs(30), "both machines online", || {
        let ms = app.list_machines(Default::default()).unwrap_or_default().machines;
        if let Some(m) = ms.iter().find(|m| m.machine_name == "vps-1") {
            vps = m.clone();
        }
        // Online, and calling itself by its name, as it logged in.
        ms.iter().filter(|m| m.online && m.status.is_set() && m.status.name == m.machine_name).count() == 2
    });
    // The relay knows a machine's name and version, and nothing else of it.
    if vps.version.is_empty() {
        fatal!(t, "vps-1 listed without its version: {vps:?}");
    }
    let vps = vps.machine_id;

    // --- Projects ------------------------------------------------------------
    let repo1 = git_repo(t, &[("README.md", "# demo on vps\n")]);
    let repo2 = git_repo(t, &[("README.md", "# demo on mac\n")]);
    let add = |machine: &str, id: &str, path: &str, description: &str, workspace: Workspace| {
        app.add_project(lv1::AddProjectRequest {
            machine_id: machine.into(),
            project_id: id.into(),
            path: path.into(),
            description: description.into(),
            workspace: workspace.into(),
            ..Default::default()
        })
    };
    let pick = Workspace::WORKSPACE_UNSPECIFIED;
    // In place: a plain directory (the mode is picked by itself), and a git
    // repository the owner wants worked on directly.
    let notes_dir = t.temp_dir();
    write(t, &join(&[&notes_dir, "notes.md"]), "Remember the falcon.\n");
    let in_place = git_repo(t, &[("README.md", "# worked on in place\n")]);
    // Projects are settings, not permissions: nothing is signed.
    for (machine, id, path, description, workspace) in [
        (&vps, "demo", &repo1, "Demo web app (the VPS copy)", pick),
        (&mac, "demo", &repo2, "Demo web app", pick),
        (&vps, "notes", &notes_dir, "Plain notes, no git", pick),
        (&mac, "live", &in_place, "", Workspace::WORKSPACE_IN_PLACE),
    ] {
        add(machine, id, path, description, workspace).or_fatal(t, format_args!("add project {id}"));
    }
    if add(&vps, "bad", &tmp, "", Workspace::WORKSPACE_WORKTREE).is_ok() {
        fatal!(t, "a worktree project without git accepted");
    }
    let ps = app.list_projects(Default::default()).or_fatal(t, "list projects").projects;
    let right = |p: &lv1::Project| {
        ["notes", "live"].contains(&p.project_id.as_str()) == (p.workspace == Workspace::WORKSPACE_IN_PLACE)
    };
    if ps.len() != 4 || !ps.iter().all(right) {
        fatal!(t, "owner projects: {ps:?}");
    }

    // --- A3: an agent logs in with `aide auth login` -------------------------
    let home = |name: &str| vec![format!("AIDE_HOME={}", join(&[&tmp, name]))];
    let cli = |env: &[String], within: Duration, args: &[&str]| run(t, env, within, &cli_bin, args);
    // Logged in with the account, an agent may use everything; a narrower
    // scope is the owner's to set afterwards, if any.
    let pair = |name: &str, spec: Option<lv1::GrantSpec>| {
        let env = home(name);
        let args = ["auth", "login", &relay_url, "--name", name];
        let r = cli(&concat(&env, &login_env()), secs(30), &args);
        r.must(t, format_args!("login {name}"), 0, &["Logged in"]);
        let Some(spec) = spec else { return env };
        // The Mac learns of it from the server's watch.
        let mut grant_id = String::new();
        eventually(t, secs(30), &format!("the agent {name} listed"), || {
            let cs = app.list_clients(Default::default()).unwrap_or_default().clients;
            grant_id = cs.into_iter().find(|c| c.label == name).map(|c| c.grant_id).unwrap_or_default();
            !grant_id.is_empty()
        });
        let spec = lv1::GrantSpec { label: name.into(), ..spec }.into();
        app.update_client(lv1::UpdateClientRequest { grant_id, spec, ..Default::default() }).or_fatal(t, "its scope");
        env
    };
    let grok_env = pair("grok", None);
    let grok = |within: Duration, args: &[&str]| cli(&grok_env, within, args);
    let r = grok(secs(20), &["auth", "login", &relay_url]);
    if !r.stdout.contains("Already logged in") {
        fatal!(t, "re-login: {r:?}");
    }
    let key = std::fs::metadata(join(&[&tmp, "grok", "client.key"])).or_fatal(t, "client key");
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::PermissionsExt::mode(&key.permissions()) & 0o777;
        if mode != 0o600 {
            fatal!(t, "client key permissions: {mode:o}");
        }
    }
    let _ = key;

    // The one list an agent picks from: every project as machine/project,
    // with the coding agents it may use there and whether it can start now.
    if add(&vps, "long", &repo1, &"x".repeat(201), pick).is_ok() {
        fatal!(t, "a 201-character description accepted");
    }
    let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    let arch = if cfg!(target_arch = "x86_64") { "amd64" } else { "arm64" };
    let wants = [
        "owner-mac/demo",
        "vps-1/demo",
        "vps-1/notes",
        "owner-mac/live",
        "Demo web app (the VPS copy)",
        "Plain notes, no git",
        "claude, codex",
        "ready",
        "in place",
        "worktree from main",
        os,
    ];
    grok(secs(30), &["project", "list"]).must(t, "projects", 0, &wants);
    // The projects an agent lists, by machine/project.
    let listed = |env: &[String]| {
        let doc = json_doc(t, &cli(env, secs(30), &["project", "list", "-o", "json"]));
        let all = list(&doc["projects"]).iter().map(|p| (text(&p["project"]).to_string(), p.clone()));
        Value::Object(all.collect())
    };
    let ps = listed(&grok_env);
    let (demo, notes, own) = (&ps["vps-1/demo"], &ps["vps-1/notes"], &ps["owner-mac/demo"]);
    if ps.as_object().map(|m| m.len()) != Some(4)
        || notes["workspace"] != "in_place"
        || demo["machine"] != "vps-1"
        || own["state"] != "ready"
        || list(&own["agents"]).len() != 2
        || demo["description"] != "Demo web app (the VPS copy)"
        || demo["path"] != *repo1
        || demo["base"] != "main"
        || notes["base"] != ""
        || demo["platform"] != format!("{os}/{arch}")
        || demo["active_sessions"] != 0
        || !demo["running_sessions"].is_null()
    {
        fatal!(t, "projects json: {ps}");
    }
    // A machine's name is a setting: the agent sees the new name (from the
    // machine itself) and the old one is gone.
    let rename = |name: &str| {
        let req =
            lv1::RenameMachineRequest { machine_id: vps.clone(), machine_name: name.into(), ..Default::default() };
        app.rename_machine(req)
    };
    let start_refused = |args: &[&str]| grok(secs(30), &[&["session", "start", "--prompt", "x"], args].concat());
    let sees = |what: &str, project: &str, state: &str| {
        eventually(t, secs(30), what, || listed(&grok_env)[project]["state"] == state)
    };
    rename("vps-one").or_fatal(t, "rename");
    eventually(t, secs(30), "the agent sees the new name", || !listed(&grok_env)["vps-one/demo"].is_null());
    // The old name: unknown, or (while the relay's list lags) refused by
    // the machine itself.
    let r = start_refused(&["--project", "vps-1/demo"]);
    if r.code == 0 {
        fatal!(t, "the old name still resolves: {r:?}");
    }
    rename("vps-1").or_fatal(t, "rename back");
    eventually(t, secs(30), "the name back", || !listed(&grok_env)["vps-1/demo"].is_null());
    // A name with nothing usable (all Chinese) is refused, not saved as "machine".
    refused(t, "rename to an all-Chinese name", rename("我的电脑"), ErrorCode::InvalidArgument, "");
    if listed(&grok_env)["vps-1/demo"].is_null() {
        fatal!(t, "a refused rename changed the name");
    }
    // A name on several machines is picked by its address; the error lists them.
    let r = start_refused(&["--project", "demo"]);
    r.must_err(t, "ambiguous project", 2, &["owner-mac/demo", "vps-1/demo"]);
    for bad in ["vps-9/demo", "vps-1/nope", "nope"] {
        start_refused(&["--project", bad]).must_err(t, bad, 2, &["aide project list"]);
    }
    grok(secs(30), &["projects"]).must(t, "projects is now project list", 2, &[]);
    grok(secs(30), &["machines"]).must(t, "machines is gone", 2, &[]);
    start_refused(&["--machine", "vps-1", "--project", "demo"]).must(t, "--machine is gone", 2, &[]);
    // A paused machine's projects say so.
    let pause = |paused| {
        let req = lv1::SetMachinePausedRequest { machine_id: mac.clone(), paused, ..Default::default() };
        app.set_machine_paused(req).or_fatal(t, "pause");
    };
    pause(true);
    sees("paused machine listed", "owner-mac/demo", "paused");
    let r = grok(secs(30), &["project", "list"]);
    if !r.stdout.contains("paused") {
        fatal!(t, "projects, paused: {r:?}");
    }
    pause(false);
    sees("machine resumed", "owner-mac/demo", "ready");

    // --- A3/A4: sessions with Claude (vps-1) and Codex (owner Mac) ---------
    let prompt = |script: &'static str, natural: &'static str| if real { natural } else { script };
    let start = |within: Duration, agent: &str, project: &str, args: &[&str]| {
        let model: &[&str] = if real && agent == "claude" { &["--model", "haiku"] } else { &[] };
        grok(within, &[&["session", "start", "--project", project, "--agent", agent], args, model].concat())
    };
    let send = |id: &str, args: &[&str]| grok(6 * MINUTE, &[&["session", "send", id, "--wait"], args].concat());
    let get = |id: &str| grok(secs(30), &["session", "get", id, "-o", "json"]);
    let diff = |id: &str| grok(secs(30), &["session", "diff", id]).must(t, "diff", 0, &[]).stdout;
    let events = |id: &str| grok(secs(30), &["session", "events", id, "--limit", "1000"]).stdout;
    let task = prompt(
        "say working\nwrite hello.txt hello from aide",
        "Create a file hello.txt containing exactly: hello from aide. Then reply: done",
    );
    let args = ["--wait", "-o", "json", "--idempotency-key", "e2e-s1", "--prompt", task];
    let r = start(6 * MINUTE, "claude", "vps-1/demo", &args).must(t, "claude session", 0, &[]);
    let s1 = SessionJson::first(&r.stdout);
    if s1.status != "idle" || !s1.session_id.starts_with("s_") {
        fatal!(t, "session after wait: {}", r.stdout);
    }
    let s1 = s1.session_id;
    let d = diff(&s1);
    if !d.contains("hello.txt") || !d.contains("+hello from aide") {
        fatal!(t, "diff: {d}");
    }
    if exists(&join(&[&repo1, "hello.txt"])) {
        fatal!(t, "session wrote into the owner's working tree");
    }

    // A5: follow-up turn keeps context.
    let task = prompt(
        "say second turn\nwrite second.txt two",
        "Create second.txt containing: two. Then tell me the name of the first file you created, nothing else.",
    );
    send(&s1, &["--message", task]).must(t, "send", 0, if real { &["hello.txt"] } else { &[] });
    let r = grok(secs(30), &["session", "diff", &s1, "--turn", "2"]);
    if !r.stdout.contains("second.txt") || r.stdout.contains("hello.txt") {
        fatal!(t, "turn 2 diff: {r:?}");
    }

    let task = prompt(
        "write codex.txt from codex\nsay done",
        "Create a file codex.txt containing exactly: from codex. Then reply: done",
    );
    let r = start(8 * MINUTE, "codex", "owner-mac/demo", &["--wait", "-o", "json", "--prompt", task]);
    let r = r.must(t, "codex session", 0, &[]);
    let d = diff(&SessionJson::first(&r.stdout).session_id);
    if !d.contains("codex.txt") {
        fatal!(t, "codex diff: {d}");
    }

    // A5: a message sent while the agent works joins the running turn: the
    // caller gets the answer to it, and the session still has one turn.
    const BOTH: [(&str, &str); 2] = [("claude", "vps-1/demo"), ("codex", "owner-mac/demo")];
    for (agent, project) in BOTH {
        let task =
            prompt("say working\ntool-sleep 3s\nsay first", "Run the shell command `sleep 20`, then reply: first");
        let r = start(2 * MINUTE, agent, project, &["-o", "json", "--prompt", task]);
        let id = SessionJson::first(&r.stdout).session_id;
        if r.code != 0 || id.is_empty() {
            fatal!(t, "{agent} busy session: {r:?}");
        }
        let end = Instant::now() + 2 * MINUTE;
        loop {
            let r = get(&id);
            if text(&r.json()["session"]["current_tool"]).contains("sleep") {
                break;
            }
            if Instant::now() > end {
                fatal!(t, "{agent} never ran the tool: {}\n{}", r.stdout, events(&id));
            }
            std::thread::sleep(millis(500));
        }
        let more = prompt(
            "write steer.txt steered\nsay BANANA",
            "Additional instruction: also create a file steer.txt containing exactly: steered. End your final reply with the word BANANA.",
        );
        send(&id, &["--message", more]).must(t, format_args!("{agent} steer"), 0, &["BANANA"]);
        let after = get(&id).json()["session"].take();
        if after["status"] != "idle" || after["turns"] != 1 {
            fatal!(t, "{agent} after the steer: {after}");
        }
        let d = diff(&id);
        if !d.contains("+steered") {
            fatal!(t, "{agent} steer diff: {d}");
        }
    }

    // Files: an image the agent looks at and a text file it reads, sent
    // with the CLI's --file.
    let (green, notes) = (join(&[&tmp, "green.png"]), join(&[&tmp, "notes.txt"]));
    write(t, &green, png(64, |_, _| [0, 0x80, 0, 0xff]));
    write(t, &notes, "The secret number is 4217.\n");
    for (agent, project) in BOTH {
        let task = prompt(
            "images",
            "What single color fills the attached image? Also read the attached notes.txt. Reply with only: <color> <secret number>",
        );
        let r = start(6 * MINUTE, agent, project, &["--wait", "-f", &green, "--file", &notes, "--prompt", task]);
        let wants: &[&str] = if real { &["green", "4217"] } else { &["images: green.png"] };
        if r.code != 0 || !wants.iter().all(|w| r.stdout.to_lowercase().contains(w)) {
            fatal!(t, "{agent} did not see the files: {r:?}");
        }
        let id = session_id_of(&r.stderr);
        let log = events(&id);
        if !log.contains("attached: green.png (image/png") || !log.contains("attached: notes.txt (text/plain") {
            fatal!(t, "{agent} logs: {log}");
        }
        let d = diff(&id);
        if d.contains("notes.txt") {
            fatal!(t, "{agent}: attachments leaked into the diff: {d}");
        }
        // A follow-up with only a file.
        let blue = join(&[&tmp, &format!("{agent}-blue.png")]);
        write(t, &blue, png(64, |_, _| [0, 0, 0xff, 0xff]));
        let more = prompt("images", "And this one? Reply with only the color.");
        let r = send(&id, &["-f", &blue, "--message", more]);
        if r.code != 0 || !r.stdout.to_lowercase().contains(if real { "blue" } else { "-blue.png" }) {
            fatal!(t, "{agent} follow-up with a file: {r:?}");
        }
    }
    let r = grok(secs(30), &["session", "start", "--project", "vps-1/demo", "-f", &tmp]);
    r.must(t, "attaching a directory", 2, &[]);

    // Questions: the agent asks mid-turn; --wait returns with exit code 8
    // and the question; `answer` (or a message) resumes the turn.
    let ask = prompt(
        "ask Color|Which color do you prefer?|Red,Blue\nsay done",
        "Ask me which color I prefer, Red or Blue, with your tool for asking the user a question, and wait for my answer. Then reply with only the chosen color.",
    );
    for ((agent, project), answer) in BOTH.into_iter().zip([["answer", "--choose", "2"], ["send", "--message", "Blue"]])
    {
        let r = start(6 * MINUTE, agent, project, &["--wait", "--prompt", ask]);
        let id = session_id_of(&r.stderr);
        let r = r.must(t, format_args!("{agent} question"), 8, &["? ", "Blue"]);
        if !r.stderr.contains(&format!("aide session answer {id}")) {
            fatal!(t, "{agent} question: {r:?}");
        }
        let r = grok(secs(30), &["session", "get", &id]);
        if !r.stdout.contains("· waiting input ·") || !r.stdout.contains("? [Color]") {
            fatal!(t, "{agent} get while waiting: {r:?}");
        }
        let r = grok(6 * MINUTE, &["session", answer[0], &id, "--wait", answer[1], answer[2]]);
        if r.code != 0 || real && !r.stdout.to_lowercase().contains("blue") {
            fatal!(t, "{agent} answered: {r:?}");
        }
        let log = events(&id);
        if !log.contains("↳ answered by c_") || !real && !log.contains("answer: Blue") {
            fatal!(t, "{agent} logs: {log}");
        }
        let r = grok(secs(30), &["session", "answer", &id, "--text", "late"]);
        r.must(t, format_args!("{agent} answer with no question"), 2, &[]);
    }
    // The owner answers from the app.
    let r = start(6 * MINUTE, "claude", "vps-1/demo", &["--wait", "--prompt", ask]);
    let r = r.must(t, "question for the owner", 8, &[]);
    let id = session_id_of(&r.stderr);
    let answers = vec![sv1::Answer { selected: strings(&["Blue"]), ..Default::default() }];
    let req = lv1::AnswerQuestionRequest { session_id: id.clone(), answers, ..Default::default() };
    app.answer_question(req).or_fatal(t, "owner answer");
    eventually(t, 4 * MINUTE, "the owner's answer is used", || {
        let log = events(&id);
        log.contains("↳ answered by owner: Blue") && log.contains("✓ turn 1 done")
    });
    let r = start(6 * MINUTE, "claude", "vps-1/demo", &["--wait", "--question-timeout", "0", "--prompt", ask]);
    let r = r.must(t, "a question nobody answers", 0, &[]);
    let log = events(&session_id_of(&r.stderr));
    if !log.contains("no answer: the agent continues on its own") {
        fatal!(t, "logs: {log}");
    }

    // The owner's app sees a reply on another machine as it is written: drafts
    // come through the relay, end to end, and add up to the stored message.
    let task = prompt(
        "sleep 2s\ndraft Hello |from |the |VPS, |as it |is |written\nsleep 500ms\nsay Hello from the VPS, as it is written",
        "Count from one to forty in English words, separated by spaces, and nothing else.",
    );
    let r = start(MINUTE, "claude", "vps-1/demo", &["-o", "json", "--prompt", task]);
    let req = lv1::StreamSessionEventsRequest {
        session_id: SessionJson::first(&r.stdout).session_id,
        follow: true,
        partial: true,
        ..Default::default()
    };
    let stream = app.stream_session_events(req).or_fatal(t, "stream with drafts");
    let (mut draft, mut drafts, mut message) = (String::new(), 0, String::new());
    let end = Instant::now() + 4 * MINUTE;
    let ended = loop {
        match stream.next(end.saturating_duration_since(Instant::now())).map(|e| e.kind) {
            Ok(Some(EventKind::AgentDraft(d))) => {
                drafts += 1;
                if d.whole {
                    draft.clear();
                }
                draft += &d.text;
            }
            Ok(Some(EventKind::AgentMessage(m))) => message = m.text.clone(),
            Ok(Some(EventKind::TurnCompleted(_))) => break None,
            Ok(_) => {}
            Err(e) => break Some(e),
        }
    };
    if drafts < 2 || message.is_empty() || !real && draft != message {
        fatal!(t, "drafts through the relay: {drafts}, last {draft:?}, message {message:?} ({ended:?})");
    }
    drop(stream);

    // In-place projects: the agent works in the directory itself.
    let ps = listed(&grok_env);
    if ps["vps-1/notes"]["workspace"] != "in_place" || ps["vps-1/demo"]["workspace"] != "worktree" {
        fatal!(t, "projects: {ps}");
    }
    start_refused(&["--project", "vps-1/notes", "--base", "HEAD"]).must(t, "--base on an in-place project", 2, &[]);
    let holds = |dir: &str, file: &str, want: &str| {
        let got = std::fs::read_to_string(join(&[dir, file])).unwrap_or_default();
        if !got.contains(want) {
            fatal!(t, "the in-place session's {file}: {got:?}");
        }
    };
    let task = prompt(
        "write todo.txt buy milk\nsay done",
        "Create a file todo.txt containing exactly: buy milk. Then reply: done",
    );
    let r = start(6 * MINUTE, "claude", "notes", &["--wait", "--prompt", task]);
    let r = r.must(t, "in-place claude session", 0, &[]);
    holds(&notes_dir, "todo.txt", "buy milk");
    let id = session_id_of(&r.stderr);
    if real {
        let r = send(&id, &["--message", "What does notes.md say? Reply with its text only."]);
        if r.code != 0 || !r.stdout.to_lowercase().contains("falcon") {
            fatal!(t, "in-place session reading the owner's file: {r:?}");
        }
    }
    let r = grok(secs(30), &["session", "diff", &id]);
    if r.code == 0 || !r.stderr.contains("works in place") {
        fatal!(t, "diff of an in-place session: {r:?}");
    }
    let head = git(t, &in_place, &["rev-parse", "HEAD"]);
    let task = prompt(
        "write feature.txt from codex\nsay done",
        "Create a file feature.txt containing exactly: from codex. Do not commit. Then reply: done",
    );
    let r = start(8 * MINUTE, "codex", "live", &["--wait", "--prompt", task]);
    r.must(t, "in-place codex session", 0, &[]);
    holds(&in_place, "feature.txt", "from codex");
    let now = ["rev-parse HEAD", "branch --list aide/*", "status --porcelain"]
        .map(|c| git(t, &in_place, &c.split(' ').collect::<Vec<_>>()));
    if now[0] != head || !now[1].is_empty() || !now[2].contains("?? feature.txt") {
        fatal!(t, "in-place git repo: HEAD, branches, status {now:?} (HEAD was {head})");
    }

    // A5: cancel a running session.
    let task = prompt("sleep 60s", "Run the shell command `sleep 60` and then reply done.");
    let r = start(secs(30), "claude", "vps-1/demo", &["-o", "json", "--prompt", task]);
    let id = SessionJson::first(&r.stdout).session_id;
    eventually(t, MINUTE, "long session running", || get(&id).stdout.contains("running"));
    // The project counts it while its turn runs, and not once it is interrupted.
    let n = listed(&grok_env)["vps-1/demo"]["active_sessions"].take();
    if n != 1 {
        fatal!(t, "vps-1/demo with a turn running: active_sessions {n}");
    }
    grok(secs(30), &["session", "interrupt", &id]).must(t, "interrupt", 0, &[]);
    eventually(t, secs(30), "vps-1/demo idle after the interrupt", || {
        listed(&grok_env)["vps-1/demo"]["active_sessions"] == 0
    });

    // A5: the owner sees every session across machines.
    let all = app.list_sessions(Default::default()).or_fatal(t, "owner session list").sessions;
    if all.len() < 3 {
        fatal!(t, "owner session list: {all:?}");
    }

    // A9 (part): kill -9 the machine; the lists show it offline (and
    // still succeed); after a restart it reconnects and the history is
    // intact.
    vps_proc.kill();
    eventually(t, secs(30), "vps-1 offline", || {
        let r = grok(secs(30), &["session", "list", "-o", "json"]);
        let doc = r.json();
        let off = list(&doc["offline"]);
        r.code == 0
            && !list(&doc["sessions"]).is_empty()
            && off.len() == 1
            && off[0]["machine"] == "vps-1"
            && text(&off[0]["error"]).is_empty()
    });
    // Its projects cannot be listed while it is away: the list has a row
    // for the machine instead.
    let r = grok(secs(30), &["project", "list"]).must(t, "projects, vps-1 down", 0, &["owner-mac/demo"]);
    let row = Regex::new(r"(?m)^vps-1/\*\s+-\s+-\s+-\s+offline\s+last seen .* ago$").unwrap();
    if r.stdout.contains("vps-1/demo") || !without_inbox_note(&r.stderr).is_empty() || !row.is_match(&r.stdout) {
        fatal!(t, "projects, vps-1 down: {r:?}");
    }
    let r = grok(secs(30), &["session", "list"]);
    r.must(t, "session list, vps-1 down", 0, &["\noffline: vps-1 (last seen "]);
    // What needs vps-1 fails, and may work later; a project name found on
    // no machine online may be on vps-1, so it is not "not found".
    for args in [&["session", "get", &s1][..], &["session", "start", "--project", "nosuch", "--prompt", "x"]] {
        let r = grok(secs(30), &[args, &["-o", "json"]].concat());
        let doc = r.json();
        let e = &doc["error"];
        if r.code != 4 || doc["exit_code"] != 4 || e["kind"] != "unreachable" || e["retryable"] != true {
            fatal!(t, "{args:?}, vps-1 down: {r:?}");
        }
    }
    start_vps();
    eventually(t, secs(40), "vps-1 back", || {
        let r = grok(secs(30), &["session", "events", &s1, "--limit", "1000"]);
        r.code == 0 && r.stdout.contains("turn 2 done")
    });
    // A retried start (same idempotency key) after the crash returns the
    // session that was started, not a new one.
    let args = ["-o", "json", "--idempotency-key", "e2e-s1", "--prompt", "ignored"];
    let base = ["session", "start", "--project", "vps-1/demo", "--agent", "claude"];
    let r = grok(secs(30), &[&base[..], &args].concat());
    if !r.stdout.contains(&s1) {
        fatal!(t, "idempotent retry after restart: {r:?}");
    }

    // A6: narrow the agent to Codex only; the change applies to new sessions
    // and the old (broader) grant version stops working. (An agent may reach
    // a machine that is back a moment before the owner is told that it is.)
    eventually(t, secs(10), "the owner sees vps-1 back", || {
        let ms = app.list_machines(Default::default()).or_fatal(t, "machines").machines;
        ms.iter().filter(|m| m.online).count() == 2
    });
    let clients = app.list_clients(Default::default()).or_fatal(t, "clients").clients;
    if clients.len() != 1 {
        fatal!(t, "clients: {clients:?}");
    }
    let grant_id = clients[0].grant_id.clone();
    let spec = lv1::GrantSpec { agents: strings(&["codex"]), ..clients[0].spec.as_option().cloned().unwrap() }.into();
    let req = lv1::UpdateClientRequest { grant_id: grant_id.clone(), spec, ..Default::default() };
    let acks = app.update_client(req).or_fatal(t, "narrow the agent").acks;
    if acks.iter().filter(|a| a.ok).count() != 2 {
        fatal!(t, "update acks: {acks:?}");
    }
    let r = grok(secs(30), &[&base[..], &["--prompt", "say x"]].concat());
    r.must(t, "agent outside the updated grant", 3, &[]);
    let r = grok(secs(30), &["auth", "status"]);
    if !r.stdout.contains("v2") {
        fatal!(t, "auth status after update: {r:?}");
    }

    // A10 prep: a second agent that will survive losing the first Mac untouched.
    let scope = lv1::GrantSpec { machine_ids: vec![vps.clone()], agents: strings(&["claude"]), ..Default::default() };
    let scout = pair("scout", Some(scope));
    // An agent granted no project that exists sees an empty list that says what to do.
    let idle = pair("idle", Some(lv1::GrantSpec { project_ids: strings(&["nothing-here"]), ..Default::default() }));
    cli(&idle, secs(30), &["project", "list"]).must(t, "empty project list", 0, &["ask the owner"]);
    // It sees only its machine's projects, and only the coding agent it may use.
    let ps = listed(&scout);
    if ps.as_object().map(|m| m.len()) != Some(2) || list(&ps["vps-1/demo"]["agents"]).len() != 1 {
        fatal!(t, "scoped agent sees: {ps}");
    }

    // A8: revoke grok.
    let rev = app.revoke_client(lv1::RevokeClientRequest { grant_id, ..Default::default() }).or_fatal(t, "revoke");
    if !rev.acks.iter().all(|a| a.ok) {
        fatal!(t, "revoke acks: {:?}", rev.acks);
    }
    grok(secs(30), &["project", "list"]).must(t, "a revoked agent", 3, &[]);

    // A10: a second computer logs in with the account, no one approving
    // (docs/accounts.md). Then the first is lost and signed out from the
    // second: the machine and the agents keep working, the first
    // computer's own machine goes.
    let (_, app2) = start_owner("owner second-mac", &join(&[&tmp, "second-mac"]), &join(&[&sock_dir, "o2.sock"]));
    let log_in = |password: &str| {
        app2.log_in(lv1::LogInRequest {
            relay_url: relay_url.clone(),
            account: ACCOUNT.into(),
            password: password.into(),
            label: "second-mac".into(),
            platform: "macos".into(),
            ..Default::default()
        })
    };
    refused(t, "a wrong password", log_in("wrong password"), ErrorCode::PermissionDenied, "");
    log_in(PASSWORD).or_fatal(t, "log in");
    let st = app2.status(t);
    if !st.initialized || st.owner_id != owner_id || st.device_key_id.is_empty() {
        fatal!(t, "second Mac status: {st:?}");
    }
    let mut first = lv1::Device::default();
    eventually(t, secs(30), "both computers among the devices", || {
        let ds = app2.list_devices(Default::default()).unwrap_or_default().devices;
        let two = ds.len() == 2;
        first = ds.into_iter().find(|d| !d.this_device).unwrap_or_default();
        two && !first.machine_id.is_empty()
    });
    if first.label != "test-mac" || first.machine_id != mac {
        fatal!(t, "the first Mac as the second sees it: {first:?} (its machine {mac})");
    }
    let remove =
        |key_id: &str| app2.remove_device(lv1::RemoveDeviceRequest { key_id: key_id.into(), ..Default::default() });
    if remove(&st.device_key_id).is_ok() {
        fatal!(t, "a device removed itself");
    }

    // The first Mac is lost; the second removes it.
    owner.stop();
    let removed = remove(&first.key_id).or_fatal(t, "remove device");
    // The server signed everything: nothing to sign again.
    if removed.reissued_machines != 0 || removed.reissued_grants != 0 {
        fatal!(t, "remove result: {removed:?}");
    }
    eventually(t, secs(30), "vps-1 answers the second Mac", || {
        let req = lv1::ListProjectsRequest { machine_id: vps.clone(), ..Default::default() };
        app2.list_projects(req).is_ok_and(|r| r.projects.len() == 2) // demo and notes
    });
    if app2.machine(&mac).is_some() {
        fatal!(t, "the removed Mac's own machine is still listed");
    }
    eventually(t, MINUTE, "the agent sees vps-1", || {
        let r = cli(&scout, secs(30), &["project", "list"]);
        r.code == 0 && r.stdout.contains("vps-1/demo")
    });
    let task = prompt("say after removal", "Reply with exactly: after removal");
    let mut args = vec!["session", "start", "--project", "demo", "--agent", "claude", "--wait", "--prompt", task];
    if real {
        args.extend(["--model", "haiku"]);
    }
    let r = cli(&scout, 6 * MINUTE, &args);
    if r.code != 0 || !r.stdout.to_lowercase().contains("after removal") {
        fatal!(t, "agent after the first Mac was removed: {r:?}");
    }

    // The first Mac comes back: refused, it learns it was signed out and resets.
    let (_, app) = start_owner("owner", &owner_data, &sock);
    eventually(t, MINUTE, "the first Mac knows it was removed", || {
        app.get_status(Default::default()).is_ok_and(|st| st.removed)
    });
    app.leave(Default::default()).or_fatal(t, "leave");
    if app.get_status(Default::default()).unwrap_or_default().initialized {
        fatal!(t, "still set up after leaving");
    }
    if app2.leave(Default::default()).is_ok() {
        fatal!(t, "a device still logged in left");
    }
}

/// The session id in what `--wait` says on stderr ("session s_… on …").
fn session_id_of(stderr: &str) -> String {
    stderr.split_whitespace().find(|f| f.starts_with("s_")).unwrap_or_default().into()
}
