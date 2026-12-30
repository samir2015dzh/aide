use std::collections::HashMap;
use std::time::SystemTime;

use aide_e2e::worlds::{ClaudeSession, claude_transcript};
use aide_e2e::*;

/// The Claude app's sessions as an app lists them; none while it can't.
fn sessions(w: &OwnerMac) -> lv1::ListClaudeSessionsResponse {
    w.app().list_claude_sessions(Default::default()).unwrap_or_default()
}

fn read_session(t: &T, w: &OwnerMac, machine: &str, id: &str, after_seq: u64) -> mv1::ReadClaudeSessionResponse {
    let req = lv1::ReadClaudeSessionRequest {
        machine_id: machine.into(),
        session_id: id.into(),
        after_seq,
        view: sv1::EventView::EVENT_VIEW_FULL.into(),
        ..Default::default()
    };
    let res = w.app().read_claude_session(req).or_fatal(t, format_args!("read {id} on {machine}"));
    if !res.session.error.is_empty() {
        fatal!(t, "read {id} on {machine}: {}", res.session.error);
    }
    res
}

/// The environment of another machine whose Claude app is as the installer
/// sets it up (%APPDATA%\Claude), Claude Code's config moved, with one
/// session, 整理笔记, in a folder with no git at all; and its transcript.
fn notes_machine(t: &T) -> ([String; 2], String) {
    let (app_data, config) = (t.temp_dir(), join(&[&t.temp_dir(), "cc"]));
    let notes = join(&[&t.temp_dir(), "笔记"]);
    std::fs::create_dir_all(&notes).or_fatal(t, &notes);
    let s = ClaudeSession {
        id: "c-notes",
        title: "整理笔记",
        cwd: &notes,
        at: SystemTime::now(),
        prompt: "列一下待办",
        reply: "三件。",
    };
    s.write(t, &join(&[&app_data, "Claude", "claude-code-sessions"]), &config);
    let transcript = claude_transcript(&config, &notes, "c-notes");
    ([format!("APPDATA={app_data}"), format!("CLAUDE_CONFIG_DIR={config}")], transcript)
}

/// The owner sees the Claude Code sessions the Claude desktop app has, on
/// each machine, by title, with the GitHub repository its folder's origin
/// names (none when it has none), and opens one: its conversation read from
/// Claude Code's transcript, from the remote machine end to end and from this
/// computer's own in process. The two machines keep them as the app does in
/// two different ways. A machine gone keeps its sessions listed, lost.
pub fn TestClaudeNativeSessions(t: &T) {
    // This computer: an MSIX app's Claude-Data\claude_<id>, Claude Code's
    // config in ~/.claude, the folder a checkout of a GitHub repository.
    let repo = join(&[&t.temp_dir(), "site"]);
    write(t, &join(&[&repo, ".git", "config"]), "[remote \"origin\"]\n\turl = https://github.com/octo/site.git\n");
    let site = ClaudeSession {
        id: "c-site",
        title: "改首页",
        cwd: &repo,
        at: SystemTime::now() - secs(3600),
        prompt: "首页标题改一下",
        reply: "改好了。",
    };
    let w = OwnerMac::new(t, &desktop_app(t, &[site]));
    // Another computer, a machine only.
    let home = w.app().get_status(Default::default()).or_fatal(t, "status");
    let (work, _) = w.other_mac("work-pc", &notes_machine(t).0);
    let work_daemon = w.logged().pop().unwrap();
    w.log_in_machine_only(&work, &home, "work-pc");

    let mut list = lv1::ListClaudeSessionsResponse::default();
    let mut listed = |what: &str, unreachable: usize| {
        eventually(t, MINUTE, what, || {
            list = sessions(&w);
            list.unreachable.len() == unreachable && list.sessions.len() == 2
        });
        list.clone()
    };
    let list = listed("both machines' sessions", 0);
    let got = list.sessions.iter().map(|e| {
        let s = &e.session;
        format!("{} {} {} {} {} {}", e.machine_name, s.session_id, s.title, s.repo, s.status, e.lost)
    });
    let got: Vec<_> = got.collect();
    if got
        != [
            "work-pc local_c-notes 整理笔记  completed false",
            "owner-mac local_c-site 改首页 octo/site completed false",
        ]
    {
        fatal!(t, "listed: {got:#?}");
    }
    if list.indexes.len() != 2 {
        fatal!(t, "indexes: {:?}", list.indexes);
    }

    for (machine, id, want) in [
        ("work-pc", "local_c-notes", "整理笔记: user: 列一下待办; agent: 三件。"),
        ("owner-mac", "local_c-site", "改首页: user: 首页标题改一下; agent: 改好了。"),
    ] {
        let res = read_session(t, &w, machine, id, 0);
        let got = format!("{}: {}", res.session.title, talk(&res.events));
        if got != want {
            fatal!(t, "{machine}'s: {got}");
        }
    }

    // work-pc goes: its session stays, lost; this computer's as ever.
    work_daemon.stop();
    for e in listed("work-pc's session lost", 1).sessions {
        if e.lost != (e.machine_name == "work-pc") {
            error!(t, "{} {}: lost {}", e.machine_name, e.session.session_id, e.lost);
        }
    }
}

/// The environment of a computer whose Claude app, an MSIX package's, has
/// these sessions, Claude Code's config in the home folder.
fn desktop_app(t: &T, sessions: &[ClaudeSession]) -> Vec<String> {
    let (home, local) = (t.temp_dir(), t.temp_dir());
    let index = join(&[&local, "Claude-Data", "claude_pubid", "claude-code-sessions"]);
    for s in sessions {
        s.write(t, &index, &join(&[&home, ".claude"]));
    }
    vec![
        // Windows finds the home folder by USERPROFILE, the others by HOME.
        format!("HOME={home}"),
        format!("USERPROFILE={home}"),
        format!("LOCALAPPDATA={local}"),
        // No Claude Code of this computer's: found and checked, it would
        // write into home as the test ends.
        format!("AIDE_CLAUDE_BIN={}", join(&[&home, "no-claude"])),
    ]
}

/// `desktop_app` with two sessions, c-site and c-notes, titled so; and the
/// environment of this computer's CLI agent, whose home its aided finds
/// where the agent keeps it.
fn two_sessions(t: &T, site: &str, notes: &str) -> (Vec<String>, [String; 1]) {
    let work = t.temp_dir();
    let of = |id, title, at, prompt, reply| ClaudeSession { id, title, cwd: &work, at, prompt, reply };
    let now = SystemTime::now();
    let app = desktop_app(
        t,
        &[
            of("c-site", site, now - secs(3600), "首页标题改一下", "改好了。"),
            of("c-notes", notes, now, "列一下待办", "三件。"),
        ],
    );
    let agent = [format!("AIDE_HOME={}", t.temp_dir())];
    (concat(&app, &agent), agent)
}

fn session_start(id: &str) -> Value {
    json!({"session_id": id, "hook_event_name": "SessionStart", "source": "startup"})
}

/// A Claude app session takes messages at the address of its conversation
/// under this computer's CLI agent once that agent's hooks reported the
/// conversation (its SessionStart); before, and for the others, it has none
/// (docs/agent-messages.md §15.4).
pub fn TestClaudeSessionAddress(t: &T) {
    let (env, desk) = two_sessions(t, "改首页", "整理笔记");
    let w = OwnerMac::new(t, &env);
    w.login_agent(&desk, "desk", None);
    let addresses = || -> HashMap<String, String> {
        let list = sessions(&w).sessions.into_iter().filter_map(|e| e.session.into_option());
        list.map(|s| (s.session_id, s.address)).collect()
    };
    let are = |when: &str, site: &str| {
        let a = addresses();
        if a["local_c-site"] != site || !a["local_c-notes"].is_empty() {
            fatal!(t, "addresses {when}: {a:?}, want {site:?} and none");
        }
    };
    eventually(t, MINUTE, "the sessions listed", || addresses().len() == 2);
    are("before any hook ran", "");

    w.hook(&desk, "claude", &session_start("c-site"));
    let c = w.cli_as(&concat(&w.cli_env, &desk), MINUTE, &["message", "contacts", "-o", "json"]).json();
    let me = c["contacts"].as_array().and_then(|l| l.iter().find(|x| x["you"] == true));
    let me = me.and_then(|x| x["address"].as_str()).unwrap_or("");
    if !me.starts_with("c_") {
        fatal!(t, "the agent's address: {me:?}");
    }
    let site = format!("{me}/c-site");
    are("once c-site's hook ran", &site);
    let res = read_session(t, &w, &sessions(&w).sessions[0].machine_id, "local_c-site", 0);
    if res.session.address != site {
        fatal!(t, "read: {:?}", res.session);
    }
}

/// An agent that sees all sessions finds the Claude app's sessions in its
/// roster (the owner's ruling of 2026-11-22, work order #26), kind
/// claude_app_session: the one whose conversation the CLI agent's hooks
/// reported is mailable at that conversation's address, and a message to its
/// roster name goes there; the other is listed, not mailable, and writing to
/// it says how to make it so. An agent that sees only its own sessions lists
/// none.
pub fn TestRosterListsClaudeAppSessions(t: &T) {
    let (env, desk) = two_sessions(t, "fix the home page", "sort the notes");
    let all = lv1::GrantSpec { task_visibility: iv1::TaskVisibility::TASK_VISIBILITY_ALL.into(), ..Default::default() };
    let w = OwnerMac::with(t, Setup { env, grant: Some(all), ..Setup::default() });
    w.login_agent(&desk, "desk", None);
    w.hook(&desk, "claude", &session_start("c-site"));

    let roster = |env: &[String]| {
        let r = w.cli_as(env, MINUTE, &["roster", "-o", "json"]);
        let mut doc = json_doc(t, &r);
        let mut all = doc["endpoints"].as_array_mut().map(std::mem::take).unwrap_or_default();
        all.retain(|e| e["kind"] == "claude_app_session");
        all
    };
    let mut apps = vec![];
    eventually(t, MINUTE, "the Claude app's sessions in the roster", || {
        apps = roster(&w.cli_env);
        apps.len() == 2
    });
    let named = |name: &str| apps.iter().find(|e| e["name"] == name).unwrap_or(&Value::Null);
    let (site, notes) = (named("owner-mac/fix-the-home-page"), named("owner-mac/sort-the-notes"));
    let address = |e: &Value| e["address"].as_str().unwrap_or("").to_string();
    if site["mailable"] != true
        || !address(site).starts_with("c_")
        || !address(site).ends_with("/c-site")
        || site["agent"] != "claude"
        || site["tier"] != "turn"
    {
        fatal!(t, "the reported one: {site} (all {apps:?})");
    }
    if notes["mailable"] == true || !address(notes).ends_with("/local_c-notes") {
        fatal!(t, "the unreported one: {notes}");
    }

    let to = ["message", "send", "--to"];
    w.cli_ok(MINUTE, &[&to[..], &["owner-mac/fix-the-home-page", "--message", "the tests pass"]].concat());
    let inbox = w.cli_as(&desk, MINUTE, &["--as", "c-site", "message", "list", "-o", "json"]);
    if !inbox.stdout.contains("the tests pass") {
        fatal!(t, "the conversation's inbox: {inbox:?}");
    }
    let r = w.cli(MINUTE, &[&to[..], &["owner-mac/sort-the-notes", "--message", "hi"]].concat());
    let said = r.both();
    if r.code != 2 || !said.contains("takes no messages yet") || !said.contains("aide message hook claude --install") {
        fatal!(t, "send to the unmailable one: {r:?}");
    }

    let own = roster(&w.add_agent("own", None));
    if !own.is_empty() {
        fatal!(t, "an agent that sees only its own sessions: {own:?}");
    }
}

/// Claude Code conversations starting at once, each SessionStart its own
/// `aide message hook claude` process, are each reported (工单 #239 I-03):
/// every one of them has its address, none lost to another hook's write.
pub fn TestConcurrentSessionStartsAllAddressed(t: &T) {
    let (home, cli_home) = (t.temp_dir(), t.temp_dir());
    // No coding agent of this computer's is found and started in home, whose
    // files it would write as the test ends.
    let shell = join(&[&t.temp_dir(), "sh"]);
    if cfg!(unix) {
        write_script(t, &shell, "#!/bin/sh\nprintf '__AIDE_PATH__/usr/bin:/bin'\n");
    }
    let desk = [format!("AIDE_HOME={cli_home}")];
    let env =
        [format!("HOME={home}"), format!("USERPROFILE={home}"), "PATH=/usr/bin:/bin".into(), format!("SHELL={shell}")];
    let w = OwnerMac::new(t, &concat(&env, &desk));
    w.login_agent(&desk, "desk", None);
    let ids: Vec<String> = (0..8).map(|i| format!("conv-{i}")).collect();
    std::thread::scope(|s| {
        for id in &ids {
            s.spawn(|| w.hook(&desk, "claude", &session_start(id)));
        }
    });
    let reported = read(t, &join(&[&cli_home, "conversations.json"]));
    let doc: Value = serde_json::from_str(&reported).unwrap_or_default();
    for id in &ids {
        if doc["conversations"][id].is_null() {
            error!(t, "{id} not reported: {reported}");
        }
    }
}

/// An app's Claude session the owner has open on another machine is followed
/// as Claude Code goes on writing it (工单 #246): the desktop reads what came
/// after the last event it shows, that turn only, not the last page again,
/// and a read with nothing new sends nothing.
pub fn TestClaudeNativeSessionFollowed(t: &T) {
    let w = OwnerMac::new(t, &desktop_app(t, &[]));
    let home = w.app().get_status(Default::default()).or_fatal(t, "status");
    let (env, transcript) = notes_machine(t);
    let (work, _) = w.other_mac("work-pc", &env);
    w.log_in_machine_only(&work, &home, "work-pc");
    eventually(t, MINUTE, "work-pc's session", || sessions(&w).sessions.len() == 1);
    let read = |after| read_session(t, &w, "work-pc", "local_c-notes", after);
    let first = read(0);
    if first.events.len() != 2 {
        fatal!(t, "first read: {first:?}");
    }
    let mut f = std::fs::File::options().append(true).open(&transcript).or_fatal(t, &transcript);
    for l in [
        json!({"type": "user", "message": {"role": "user", "content": "第三件呢"}}),
        json!({"type": "assistant", "message":
            {"role": "assistant", "content": [{"type": "text", "text": "交周报。"}]}}),
    ] {
        use std::io::Write;
        writeln!(f, "{l}").or_fatal(t, &transcript);
    }
    let mut last = first.events[1].seq;
    // Then nothing new: nothing sent.
    for want in ["user: 第三件呢; agent: 交周报。", ""] {
        let next = read(last);
        let kinds = if want.is_empty() { 0 } else { 2 };
        if next.has_more_after || talk(&next.events) != want || next.events.len() != kinds {
            fatal!(t, "read after {last}: {next:?}, want {want:?}");
        }
        last = next.events.last().map_or(last, |e| e.seq);
    }
}
