use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::SystemTime;

use aide_e2e::dsh::{DshHost, dsh_folder, dsh_header, dsh_home, dsh_session};
use aide_e2e::*;
use base64::Engine;
use mv1::DSHSessionState::DSH_SESSION_STATE_ENDED as ENDED;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};

/// The owner sees the DeepSeek Harness sessions Aide did not start, on each
/// machine (DSH_HOME, as DSH 0.2.2 keeps them), and opens one: its title,
/// when it was last at work and its conversation, read from the remote
/// machine end to end, from this Mac's own in process. The session of DSH's
/// that an Aide session runs, and a DSH subagent's, are not among them. A
/// Mac that is only a machine sees its own. Nothing in either DSH home
/// changes.
pub fn TestDSHNativeSessions(t: &T) {
    let (mac_home, work_home) = (t.temp_dir(), t.temp_dir());
    let w = OwnerMac::with_agents(t, &super::dsh_bridge283::deepseek_env(t, &mac_home), &["deepseek"]);
    let repo = w.repo.as_str();

    // A session Aide starts: DSH writes its log under the id Aide
    // keeps (the scripted agent here does not, so the test does).
    let (mut s, r) = w.start_session(MINUTE, &["--agent", "deepseek", "--prompt", "hello"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    eventually(t, MINUTE, "its turn done", || {
        s = w.get(&s.session_id);
        s.status == "idle" && !s.agent_session_id.is_empty()
    });
    dsh_log(t, &mac_home, &s.agent_session_id, repo, json!({}), &[turn(0, "hello", "hi")]);
    // The owner's own in DSH Desktop on this Mac, its last frame cut short
    // by a write under way, and a subagent's.
    let desktop = titled_log(t, &mac_home, "desktop-1", repo);
    let torn = frame(&[json!({"type": "turn/start", "seq": 7, "time": 1, "data": {"turn": 2}})]);
    append(t, &desktop, &torn[..torn.len() - 5]);
    let of = json!({"origin": "subagent", "parentSession": "desktop-1"});
    dsh_log(t, &mac_home, "sub-1", repo, of, &[turn(0, "x", "y")]);

    // Another computer, a machine only, where another tool's DSH session
    // had its last turn later.
    let home = w.app().status(t);
    let (work, _) = w.other_mac("work-mac", &[format!("DSH_HOME={work_home}")]);
    let work_daemon = w.logged().pop().unwrap(); // the one other_mac started
    w.log_in_machine_only(&work, &home, "work-mac");
    dsh_log(t, &work_home, "tool-7", "/srv/site", json!({}), &[turn(100, "Deploy the site", "Deployed.")]);

    let before = [&mac_home, &work_home].map(|h| (h, snapshot(t, h)));
    // Both machines listed under the names the assertions below read: the
    // work Mac's name reaches this one a moment after its sessions can.
    let mut l = lv1::ListDSHSessionsResponse::default();
    eventually(t, MINUTE, "both machines listed, by name", || {
        l = w.app().list_dsh_sessions(Default::default()).unwrap_or_default();
        let named = |n| l.sessions.iter().any(|e| e.machine_name == n);
        l.unreachable.is_empty() && l.sessions.len() == 2 && named("owner-mac") && named("work-mac")
    });
    let of = |e: &lv1::DSHSessionEntry| {
        let (s, at) = (&e.session, &e.session.last_activity_at);
        let at = at.seconds * 1000 + i64::from(at.nanos) / 1_000_000 - T0;
        format!("{} {} {} {at} {}", e.machine_name, s.session_id, s.title, s.turn_open)
    };
    let got: Vec<_> = l.sessions.iter().map(of).collect();
    if got != ["work-mac tool-7 Deploy the site 105000 false", "owner-mac desktop-1 Explain the repo 6000 false"] {
        fatal!(t, "listed: {got:#?}");
    }
    for e in &l.sessions {
        // Each machine says which DSH home it read, for when DSH Desktop has
        // sessions the list lacks.
        let want = if e.machine_name == "owner-mac" { &mac_home } else { &work_home };
        let read = l.bridges.iter().find(|b| b.machine_id == e.machine_id).map(|b| &b.dsh_home);
        if read != Some(want) {
            error!(t, "{} read DSH home {read:?}, want {want:?}", e.machine_name);
        }
        if e.lost || !e.read_at.is_set() {
            error!(t, "lost, or never read, while its machine answers: {e:?}");
        }
        if cfg!(any(target_os = "linux", windows)) && e.session.state != ENDED {
            error!(t, "{}: {:?}, while DSH does not have it open", e.session.session_id, e.session.state);
        }
    }

    let read = |machine: &str, id: &str| {
        let req = lv1::ReadDSHSessionRequest {
            machine_id: machine.into(),
            session_id: id.into(),
            view: sv1::EventView::EVENT_VIEW_BASIC.into(),
            ..Default::default()
        };
        let r = w.app().read_dsh_session(req).or_fatal(t, format_args!("read {id} on {machine}"));
        let said = r.events.iter().filter_map(|e| match e.kind.as_ref()? {
            EventKind::UserMessage(m) => Some(format!("user: {}", m.text)),
            EventKind::AgentMessage(m) => Some(format!("dsh: {}", m.text)),
            EventKind::ToolCall(c) => Some(format!("tool: {}", c.name)),
            EventKind::TurnCompleted(c) => Some(format!("turn {} done", c.turn)),
            _ => None,
        });
        format!("{}: {}", r.session.title, said.collect::<Vec<_>>().join("; "))
    };
    for (machine, id, want) in [
        ("work-mac", "tool-7", "Deploy the site: user: Deploy the site; tool: bash; dsh: Deployed.; turn 1 done"),
        (
            "owner-mac",
            "desktop-1",
            "Explain the repo: user: Explain the repo; tool: bash; dsh: It is a demo.; turn 1 done",
        ),
    ] {
        let got = read(machine, id);
        if got != want {
            fatal!(t, "{machine}'s: {got}");
        }
    }

    // The machine-only Mac's own app sees its own.
    let own = work.list_dsh_sessions(Default::default()).or_fatal(t, "on work-mac").sessions;
    if own.len() != 1 || own[0].session.session_id != "tool-7" || own[0].machine_name != "work-mac" {
        fatal!(t, "on work-mac: {own:?}");
    }
    let req = lv1::ReadDSHSessionRequest { session_id: "tool-7".into(), ..Default::default() };
    if work.read_dsh_session(req).or_fatal(t, "read on work-mac").events.is_empty() {
        fatal!(t, "nothing read on work-mac");
    }
    for (dir, was) in before {
        unchanged(t, dir, &was);
    }

    // work-mac goes away: its session stays listed as last read, lost, and
    // never as what it does now; this Mac's is read as before.
    let stopped = SystemTime::now();
    work_daemon.stop();
    eventually(t, MINUTE, "work-mac's session lost", || {
        l = w.app().list_dsh_sessions(Default::default()).unwrap_or_default();
        l.unreachable.len() == 1 && l.sessions.len() == 2
    });
    for e in &l.sessions {
        let s = &e.session;
        let as_it_was = match e.machine_name.as_str() {
            "work-mac" => {
                e.lost
                    && s.session_id == "tool-7"
                    && s.title == "Deploy the site"
                    && e.read_at.as_option().is_some_and(|at| time_of(at) <= stopped)
            }
            _ => !e.lost && s.session_id == "desktop-1",
        };
        if !as_it_was {
            error!(t, "with work-mac gone: {e:?}");
        }
    }
    if l.unreachable[0].machine_name != "work-mac" {
        error!(t, "unreachable: {:?}", l.unreachable);
    }
}

/// An agent whose grant sees the sessions it did not start lists a machine's
/// DeepSeek Harness sessions with the aide CLI, as a dispatcher does (session
/// list --native), and opens one (session get, session events), read only:
/// sending to it, or anything else that acts on it, is refused, plainly. One
/// that sees its own sessions sees none; one that sees all in a project,
/// those in its folder. Nothing in DSH's home changes.
pub fn TestDSHNativeCLI(t: &T) {
    let home = t.temp_dir();
    let w = sees_all(t, &home);
    let own = w.add_agent("own", None);
    let in_demo = w.add_agent("in-demo", Some(lv1::GrantSpec { project_ids: strings(&["demo"]), ..all() }));
    titled_log(t, &home, "desktop_1", &join(&[&w.repo, "web"]));
    dsh_log(t, &home, "tool-7", "/srv/site", json!({}), &[turn(100, "Deploy the site", "Deployed.")]);
    let before = snapshot(t, &home);

    let list_native = |env: &[String], args: &[&str]| {
        let r = w.cli_as(env, MINUTE, &concat(&["session", "list", "--native", "-o", "json"], args));
        let doc = r.json();
        if r.code != 0 || doc["ok"] != true || !list(&doc["offline"]).is_empty() || !list(&doc["sessions"]).is_empty() {
            fatal!(t, "session list --native: {r:?}");
        }
        list(&doc["native_sessions"]).to_vec()
    };
    let got = list_native(&w.cli_env, &[]);
    let [site, desktop] = &got[..] else { fatal!(t, "listed {got:?}") };
    let last = jiff::Timestamp::from_millisecond(T0 + 105_000).unwrap().strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let want = json!({"dsh_session_id": "tool-7", "title": "Deploy the site", "cwd": "/srv/site",
        "machine": "owner-mac", "source": "dsh_native", "read_only": true, "last_activity_at": last});
    if want.as_object().unwrap().iter().any(|(k, v)| site[k] != *v)
        || !text(&site["session_id"]).starts_with("dsh_")
        || desktop["dsh_session_id"] != "desktop_1"
        || desktop["title"] != "Explain the repo"
    {
        fatal!(t, "listed {got:?}");
    }
    if cfg!(any(target_os = "linux", windows)) && site["state"] != "ended" {
        error!(t, "state {}, while DSH does not have it open", site["state"]);
    }
    let again = list_native(&w.cli_env, &["--machine", "owner-mac", "--since", "1000000h"]);
    if again.len() != 2 {
        fatal!(t, "on owner-mac: {again:?}");
    }
    let (site_id, id) = (text(&site["session_id"]), text(&desktop["session_id"]));
    let cli = |args: &[&str], says: &[&str]| w.cli(MINUTE, args).must(t, format_args!("{args:?}"), 0, says);
    cli(&["session", "list", "--native"], &["DSH NATIVE SESSION (READ-ONLY)", id, "Deploy the site"]);
    let r = cli(&["session", "list"], &[]);
    if r.stdout.contains("dsh_") {
        fatal!(t, "session list without --native: {r:?}");
    }

    // Opened by the id the list gave, the session and its conversation.
    let native = cli(&["session", "get", id, "-o", "json"], &[]).json()["native_session"].take();
    if native["session_id"] != id || native["title"] != "Explain the repo" || native["read_only"] != true {
        fatal!(t, "session get: {native}");
    }
    let mut documented = [
        "session_id",
        "source",
        "read_only",
        "takeover",
        "dsh_session_id",
        "title",
        "machine",
        "machine_id",
        "state",
        "turn_open",
        "archived",
        "cwd",
        "agent_preset",
        "error",
        "created_at",
        "last_activity_at",
    ]; // docs/cli-output.md, NativeSession
    documented.sort();
    let mut fields: Vec<_> = native.as_object().unwrap().keys().collect();
    fields.sort();
    if fields != documented {
        fatal!(t, "native_session's fields: {fields:?}");
    }
    cli(&["session", "get", id], &["DSH native, read-only", "title: Explain the repo"]);
    let doc = cli(&["session", "events", id, "-o", "json"], &[]).json();
    let said = list(&doc["events"]).iter().filter_map(|e| match text(&e["type"]) {
        kind @ ("user_message" | "agent_message" | "turn_completed") => Some(format!("{kind} {}", text(&e["text"]))),
        _ => None,
    });
    let said: Vec<_> = said.collect();
    if said != ["user_message Explain the repo", "agent_message It is a demo.", "turn_completed "]
        || doc["page"]["has_more_before"] == true
    {
        fatal!(t, "session events: {said:?} {doc}");
    }
    let r = w.cli(MINUTE, &["session", "events", id, "--limit", "1"]);
    r.must_err(t, "session events --limit 1", 0, &["earlier: --before"]);

    // Nothing goes to it until the owner takes it over, and an agent can't take it over.
    let there = format!("{}/{site_id}", text(&site["machine_id"]));
    for (args, why) in [
        (&["message", "send", "--to", id, "--message", "carry on"][..], "has not taken over"),
        (&["message", "send", "--to", &there, "--message", "carry on"], "has not taken over"),
        (&["session", "send", id, "--message", "carry on"], "agents read it"),
        (&["session", "interrupt", id], "agents read it"),
        (&["session", "archive", id], "agents read it"),
    ] {
        let r = w.cli(MINUTE, &concat(args, &["-o", "json"]));
        let doc = r.json();
        let e = &doc["error"];
        if r.code != 2
            || doc["ok"] == true
            || e["kind"] != "invalid_state"
            || !text(&e["message"]).contains(why)
            || !text(&e["hint"]).contains("session events")
        {
            fatal!(t, "{args:?}: {r:?}");
        }
    }

    // An agent that sees its own sessions sees none of DSH's, nor reads one.
    let got = list_native(&own, &[]);
    if !got.is_empty() {
        fatal!(t, "listed to an agent that sees its own: {got:?}");
    }
    let r = w.cli_as(&own, MINUTE, &["session", "get", id, "-o", "json"]);
    r.must(t, "read by an agent that sees its own", 2, &[r#""not_found""#]);
    // One that sees all in demo, those in demo's folder.
    let got = list_native(&in_demo, &[]);
    if got.len() != 1 || got[0]["session_id"] != id {
        fatal!(t, "listed to an agent of demo's: {got:?}");
    }
    w.cli_as(&in_demo, MINUTE, &["session", "events", site_id]).must(t, "read outside demo", 2, &[]);
    unchanged(t, &home, &before);
}

/// An agent (the owner's dispatcher, here "muse") sends to a DeepSeek
/// Harness session only once the owner took it over: its message goes
/// through the real bridge plugin in a stand-in DSH Host, setting the
/// session's model and permission preset first (as listed by session get),
/// and reads back as the agent's. Before takeover, and for an agent that
/// can't read the session, it is refused, with nothing sent.
pub fn TestDSHTakeoverByAgent(t: &T) {
    let home = dsh_home(t);
    let log = dsh_session(t, &home);
    let w = sees_all(t, &home);
    let muse = w.add_agent("muse", Some(all()));
    let own = w.add_agent("own", None);
    let _host = DshHost::start(t, &home, &log);

    let mut id = String::new();
    eventually(t, MINUTE, "the DSH session listed", || {
        let doc = w.cli_as(&muse, MINUTE, &["session", "list", "--native", "-o", "json"]).json();
        if let [s] = list(&doc["native_sessions"])
            && s["read_only"] == true
        {
            id = text(&s["session_id"]).into();
        }
        !id.is_empty()
    });
    let send = |env: &[String], args: &[&str]| {
        w.cli_as(env, MINUTE, &concat(&["message", "send", "-o", "json", "--to", &id], args))
    };
    let refused = |what: &str, r: Out, says: &str| {
        if r.code == 0 || !r.both().contains(says) {
            fatal!(t, "{what}: {r:?}");
        }
    };

    // Not taken over: refused, nothing sent.
    refused("before takeover", send(&muse, &["--message", "接着做"]), "has not taken over");
    let l = w.app().list_dsh_sessions(Default::default()).or_fatal(t, "the sessions").sessions;
    let [listed] = &l[..] else { fatal!(t, "listed: {l:?}") };
    let (machine_id, session_id) = (listed.machine_id.clone(), "dsh-owners".to_string());
    let req = lv1::SetDSHTakeoverRequest {
        machine_id: machine_id.clone(),
        session_id: session_id.clone(),
        on: true,
        ..Default::default()
    };
    w.app().set_dsh_takeover(req).or_fatal(t, "takeover");
    // An agent that sees only its own sessions can't reach it.
    refused("an agent that can't read it", send(&own, &["--message", "x"]), "not_found");

    // session get shows it taken over, and what it may be set to.
    let doc = w.cli_as(&muse, MINUTE, &["session", "get", &id, "-o", "json"]).json();
    let (native, options) = (&doc["native_session"], &doc["options"]);
    if native["read_only"] != false
        || native["takeover"] != true
        || list(&options["models"]).len() != 2
        || options["models"][0]["model"] != "deepseek/deepseek-v4"
        || options["models"][0]["efforts"] != json!(["low", "high"])
        || options["permissions"] != json!(["ask", "auto"])
    {
        fatal!(t, "session get: {doc}");
    }

    // Non-owner agents may select a model, but may not change the session's permission mode.
    refused(
        "a permission change by an agent",
        send(&muse, &["--message", "换个权限试试", "--permission", "auto"]),
        "only the owner may change a DSH session's permission mode",
    );
    let owners = |text: &str, permission: &str, attachments: Vec<sv1::Attachment>| {
        let req = lv1::SendDSHMessageRequest {
            machine_id: machine_id.clone(),
            session_id: session_id.clone(),
            text: text.into(),
            permission: permission.into(),
            attachments,
            ..Default::default()
        };
        w.app().send_dsh_message(req).or_fatal(t, text);
    };
    owners("所有者切权限", "auto", vec![]);
    // Sent by agent, with the model set first.
    send(&muse, &["--message", "换个模型接着做", "--model", "deepseek/deepseek-v4/high"]).must(t, "send", 0, &[]);
    let asked = std::fs::read_to_string(format!("{log}.actions")).unwrap_or_default();
    for want in [r#""model":"deepseek-v4""#, r#""reasoningEffort":"high""#, r#""/permission auto""#] {
        if !asked.contains(want) {
            fatal!(t, "DSH was asked, without {want}: {asked}");
        }
    }
    refused("a model DSH doesn't offer", send(&muse, &["--message", "x", "--model", "deepseek/gpt-9"]), "");

    // What was said to it, the last at the end.
    let said = || {
        let req = lv1::ReadDSHSessionRequest {
            machine_id: machine_id.clone(),
            session_id: session_id.clone(),
            limit: 100,
            ..Default::default()
        };
        let events = w.app().read_dsh_session(req).or_fatal(t, "read").events;
        let said = events.into_iter().filter_map(|e| match e.kind {
            Some(EventKind::UserMessage(m)) => Some(*m),
            _ => None,
        });
        said.collect::<Vec<_>>()
    };
    // The conversation shows whose it is: the agent's, by its name.
    let all = said();
    let last = all.last().or_fatal(t, "no message read back");
    if last.text != "换个模型接着做" || matches!(last.from.as_str(), "" | "owner") || last.from_name != "muse" {
        fatal!(t, "the agent's message reads as {last:?}");
    }

    // The owner's with files (工单 #315): saved on that machine and named in the message, the picture
    // also shown to the model; read back, the files are the message's own.
    if let Some(m) = all.iter().find(|m| !m.attachments.is_empty()) {
        fatal!(t, "files before any was sent: {m:?}");
    }
    let picture = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    let file = |name: &str, kind: &str, data: &[u8]| sv1::Attachment {
        name: name.into(),
        media_type: kind.into(),
        data: data.to_vec(),
        ..Default::default()
    };
    let files = vec![file("截图.png", "image/png", picture), file("清单.txt", "text/plain", "一\n二\n".as_bytes())];
    owners("看看这两个", "", files);
    let last = said().pop().unwrap();
    let kept = match &last.attachments[..] {
        [a, b] if a.image && b.name == "清单.txt" => read(t, &b.path),
        _ => fatal!(t, "the message with files reads as {last:?}"),
    };
    if !last.text.starts_with("看看这两个\n\n") || last.from != "owner" {
        fatal!(t, "the message with files reads as {last:?}");
    }
    if kept != "一\n二\n" {
        fatal!(t, "the file the session was told of: {kept:?}");
    }
    if !read(t, &log).contains(&base64::prelude::BASE64_STANDARD.encode(picture)) {
        fatal!(t, "DSH was not given the picture");
    }
}

/// What an agent that sees every session may do.
fn all() -> lv1::GrantSpec {
    lv1::GrantSpec { task_visibility: iv1::TaskVisibility::TASK_VISIBILITY_ALL.into(), ..Default::default() }
}

/// The owner's computer with a DSH home, whose agent sees every session.
#[track_caller]
fn sees_all(t: &T, home: &str) -> OwnerMac {
    OwnerMac::with(t, Setup { env: vec![format!("DSH_HOME={home}")], grant: Some(all()), ..Setup::default() })
}

/// When the sessions here began: 2026-11-01T09:00:00Z.
const T0: i64 = 1_793_523_600_000;

/// Lines of a session's log, compressed as DSH does.
pub fn frame(lines: &[Value]) -> Vec<u8> {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    compress_to_vec(text.as_bytes(), CompressionLevel::Fastest)
}

/// Writes a session's log in a DSH home as DSH 0.2.2 does: its header, with
/// more added, in a zstd frame, then a frame per batch of events. Its file.
#[track_caller]
pub fn dsh_log(t: &T, home: &str, id: &str, cwd: &str, more: Value, batches: &[Vec<Value>]) -> String {
    let mut head = dsh_header(id, cwd, T0);
    head.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
    let frames = std::iter::once(frame(&[head])).chain(batches.iter().map(|b| frame(b)));
    let log = join(&[&dsh_folder(home, id, cwd), "session.v4.jsonl.zstd"]);
    write(t, &log, frames.flatten().collect::<Vec<u8>>());
    log
}

/// The log of a session with one turn, "Explain the repo", its title.
#[track_caller]
fn titled_log(t: &T, home: &str, id: &str, cwd: &str) -> String {
    let title = json!({"type": "session/title", "data": {"title": "Explain the repo"}});
    let batches = [turn(0, "Explain the repo", "It is a demo."), events(6, vec![title])];
    dsh_log(t, home, id, cwd, json!({}), &batches)
}

#[track_caller]
pub fn append(t: &T, file: &str, bytes: &[u8]) {
    let f = std::fs::OpenOptions::new().append(true).open(file);
    f.and_then(|mut f| f.write_all(bytes)).or_fatal(t, file);
}

/// events numbered from seq, a second apart.
pub fn events(seq: i64, mut events: Vec<Value>) -> Vec<Value> {
    for (e, seq) in events.iter_mut().zip(seq..) {
        e["seq"] = seq.into();
        e["time"] = (T0 + seq * 1000).into();
    }
    events
}

/// A first turn of DSH's: a prompt, a tool call and its result, a reply.
pub fn turn(seq: i64, prompt: &str, reply: &str) -> Vec<Value> {
    let msg = |role: &str, kind: &str, text: &str| {
        json!({"id": "m", "role": role, "content": [{"type": "text", "text": text}], "source": {"kind": kind},
            "toolCallId": "c"})
    };
    let event = |kind: &str, data: Value| json!({"type": kind, "data": data});
    let shown = |kind: &str, data: Value| json!({"type": kind, "data": data, "surfaceOp": "append"});
    let call = json!({"turn": 1, "step": 0, "callId": "c", "name": "bash", "arguments": r#"{"command":"ls"}"#});
    let result = json!({"turn": 1, "step": 0, "message": msg("tool", "tool", "README.md")});
    let said = json!({"turn": 1, "step": 1, "message": msg("assistant", "model", reply), "stream": []});
    events(
        seq,
        vec![
            event("turn/start", json!({"turn": 1})),
            shown("user/message", msg("user", "user", prompt)),
            event("tool/call", call),
            shown("tool/result", result),
            shown("assistant/message", said),
            event("turn/end", json!({"turn": 1, "reason": {"kind": "completed"}})),
        ],
    )
}

/// Every file and folder under dir: its time, and a file's content.
type Snapshot = BTreeMap<std::path::PathBuf, (SystemTime, Option<Vec<u8>>)>;

#[track_caller]
fn snapshot(t: &T, dir: &str) -> Snapshot {
    fn walk(path: &Path, out: &mut Snapshot) -> std::io::Result<()> {
        let m = std::fs::symlink_metadata(path)?;
        let content = if m.is_dir() { None } else { Some(std::fs::read(path)?) };
        out.insert(path.into(), (m.modified()?, content));
        if m.is_dir() {
            for e in std::fs::read_dir(path)? {
                walk(&e?.path(), out)?;
            }
        }
        Ok(())
    }
    let mut out = Snapshot::new();
    walk(Path::new(dir), &mut out).or_fatal(t, dir);
    out
}

/// Fails the test when anything under dir is not as it was.
#[track_caller]
fn unchanged(t: &T, dir: &str, was: &Snapshot) {
    let now = snapshot(t, dir);
    let differ: Vec<_> = now.keys().chain(was.keys()).filter(|p| now.get(*p) != was.get(*p)).collect();
    if !differ.is_empty() {
        fatal!(t, "DSH's home {dir} changed: {differ:?}");
    }
}
