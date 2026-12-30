use aide_e2e::phone::{app_value, record};
use aide_e2e::program::kill_process;
use aide_e2e::*;
use connectrpc::ErrorCode;
use sv1::{FailureKind, Session, SessionStatus};

fn broke(s: &Session, kind: FailureKind) -> bool {
    s.progress.last_failure.kind == kind
}

/// 工单 #306, end to end with real binaries: three of the owner's sessions
/// break off (stopped by hand, the agent's process killed from outside, its
/// quota used up), and the phone (the Android app's own core) reads each with
/// its true reason, worked out by the apps from what the machine says already.
/// The phone puts one away: the desktop's list has it put away, also after
/// aided restarts, and it is back by itself once the session breaks off
/// again. The phone goes on with each, in the same session, as the app's 继续
/// does: asked twice, it runs once, and the agent resumes its conversation. A
/// session on a machine that is offline can't go on: the call fails, and the
/// phone still lists it. What the phone read is recorded for the app's
/// InterruptionsUiTest (AIDE_ANDROID_UNFINISHED_RECORD names the file;
/// apps/android/app/src/test/resources/unfinished306-recorded.json holds one).
pub fn TestUnfinishedSessions306(t: &T) {
    let gemini = || {
        let state = join(&[&t.temp_dir(), "fakeacp"]);
        [format!("AIDE_GEMINI_BIN={}", program(&bin_dir(t), "fakeacp")), format!("FAKE_ACP_STATE={state}")]
    };
    let grant = Some(lv1::GrantSpec { agents: vec!["gemini".into()], ..Default::default() });
    let w = OwnerMac::with(t, Setup { env: gemini().into(), grant, ..Setup::default() });
    let (phone, home) = Phone::pixel(&w);
    let phone = &phone.app;
    let start = |machine: &str, project: &str, title: &str, prompt: &str| {
        w.app().start_titled(t, (machine, project), "gemini", title, prompt)
    };
    let send = |id: &str, text: &str, key: &str| {
        let (session_id, text) = (id.into(), text.into());
        let client_message_id = key.into();
        phone.send_message(lv1::SendMessageRequest { session_id, text, client_message_id, ..Default::default() })
    };
    let by_hand = FailureKind::FAILURE_KIND_INTERRUPTED;
    let quota = FailureKind::FAILURE_KIND_QUOTA;

    let stop = |id: &str| {
        w.app().wait_session(t, id, "at work", |s| {
            s.status == SessionStatus::SESSION_STATUS_RUNNING && s.progress.last_message_excerpt.contains("开工了")
        });
        let req = lv1::InterruptSessionRequest { session_id: id.into(), ..Default::default() };
        w.app().interrupt_session(req).or_fatal(t, "stop it");
    };
    let work = "say 开工了\nshell echo ready\nsleep 10m";
    let here = &home.local_machine_id;
    let stopped = &start(here, "demo", "改登录页", work);
    stop(stopped);
    let killed = &if cfg!(windows) {
        // No $PPID there: the agent ends itself.
        start(here, "demo", "整理测试", "say 开工了\ncrash")
    } else {
        let file = join(&[&t.temp_dir(), "pid"]);
        let says = format!("say 开工了\nshell echo $PPID > {file}.new && mv {file}.new {file}\nsleep 10m");
        let id = start(here, "demo", "整理测试", &says);
        eventually(t, MINUTE, "the agent's process id", || exists(&file));
        kill_process(read(t, &file).trim().parse().or_fatal(t, "the agent's process id"));
        id
    };
    let spent = &start(here, "demo", "写发布说明", "say 开工了\nquota 2h");

    let three = [
        phone.wait_session(t, stopped, "stopped by hand, on the phone", |s| broke(s, by_hand)),
        phone.wait_session(t, killed, "its process gone, on the phone", |s| {
            broke(s, FailureKind::FAILURE_KIND_AGENT_CRASHED)
        }),
        phone.wait_session(t, spent, "out of quota, on the phone", |s| broke(s, quota)),
    ];
    if !three[2].progress.last_failure.resets_at.is_set() {
        fatal!(t, "the quota's reset: {:?}", three[2].progress.last_failure);
    }

    // Put away from the phone: so on the desktop too, and still once aided
    // restarted.
    let req = sv1::SetInterruptionDismissedRequest { session_id: spent.clone(), dismissed: true, ..Default::default() };
    let r = phone.set_interruption_dismissed(req);
    if !r.as_ref().is_ok_and(|r| r.session.interruption_dismissed) {
        fatal!(t, "put away: {r:?}");
    }
    let away = |s: &Session| s.interruption_dismissed && broke(s, quota);
    w.app().wait_session(t, spent, "put away on the desktop", away);
    w.restart_owner(false);
    w.app().wait_session(t, spent, "still put away after the restart", away);
    let dismissed = phone.wait_session(t, spent, "and on the phone", away);
    // It breaks off again: back by itself.
    eventually(t, MINUTE, "asked again", || send(spent, "quota 3h", "again").is_ok());
    phone.wait_session(t, spent, "back after the new interruption", |s| !s.interruption_dismissed && broke(s, quota));

    // 继续, from the phone: twice (a double tap), run once, in the same
    // session, the agent's conversation resumed.
    let go_on = "继续刚才没做完的任务。";
    let count = || phone.list_sessions(Default::default()).or_fatal(t, "list sessions").sessions.len();
    let before = count();
    for id in [stopped, killed, spent] {
        let s = phone.wait_session(t, id, "read before going on", |_| true);
        let (title, key) = (&s.title, format!("continue-{id}-{}", s.progress.last_event_seq));
        for _ in 0..2 {
            send(id, go_on, &key).or_fatal(t, format_args!("continue {title}"));
        }
        phone.wait_session(t, id, &format!("{title} went on and ended well"), |s| {
            s.status == SessionStatus::SESSION_STATUS_IDLE && !s.progress.last_failure.is_set()
        });
        let req = lv1::ListSessionEventsRequest { session_id: id.clone(), ..Default::default() };
        let events = phone.list_session_events(req).or_fatal(t, "its events").events;
        let said: Vec<&str> = events
            .iter()
            .filter_map(|e| match &e.kind {
                Some(EventKind::UserMessage(u)) => Some(u.text.as_str()),
                _ => None,
            })
            .collect();
        let asked = said.iter().filter(|s| **s == go_on).count();
        if asked != 1 || !said.iter().any(|s| s.contains("say 开工了")) {
            fatal!(t, "{title}: asked to go on {asked} times, of {said:?}");
        }
        send(id, "history", "").or_fatal(t, "ask for its history");
        phone.wait_session(t, id, &format!("{title}'s agent has its earlier turns"), |s| {
            let turns = s.progress.last_message_excerpt.split_once("history: ").and_then(|(_, n)| n.chars().next());
            turns.is_some_and(|n| n >= '2')
        });
    }
    let n = count();
    if n != before {
        fatal!(t, "{n} sessions, {before} before: going on started another");
    }

    // On a machine that is offline: it can't go on, and stays listed with
    // its reason.
    let (other, _) = w.other_mac("work-mac", &gemini());
    let daemon = w.logged().pop().unwrap();
    let there_id = w.log_in_machine_only(&other, &home, "work-mac").local_machine_id;
    let path = git_repo(t, &[("README.md", "# billing\n")]);
    let req = lv1::AddProjectRequest {
        machine_id: there_id.clone(),
        project_id: "billing".into(),
        path,
        ..Default::default()
    };
    other.add_project(req).or_fatal(t, "add billing");
    let there = &start(&there_id, "billing", "对账脚本", work);
    stop(there);
    phone.wait_session(t, there, "stopped on work-mac, on the phone", |s| broke(s, by_hand));
    let scr = Screen::watch(t, phone);
    let on_screen = || scr.see(|s| s.sessions.get(there).cloned()).filter(|s| broke(s, by_hand));
    eventually(t, MINUTE, "on the phone's screen", || on_screen().is_some());
    daemon.stop();
    eventually(t, MINUTE, "work-mac offline on the phone", || {
        let ms = phone.list_machines(Default::default()).unwrap_or_default().machines;
        ms.iter().any(|m| m.machine_id == there_id && !m.online)
    });
    let r = send(there, go_on, "continue-there");
    if !r.as_ref().is_err_and(|e| e.code == ErrorCode::Unavailable) {
        fatal!(t, "going on with a session on an offline machine: {r:?}");
    }
    t.log(format_args!("offline: {r:?}"));
    // As the app holds it, from its watch.
    let offline = on_screen().or_fatal(t, "not listed with its reason any more");
    let doc = json!({"broken": app_value(&three), "dismissed": app_value(&dismissed), "offline": app_value(&offline)});
    record(t, "AIDE_ANDROID_UNFINISHED_RECORD", &doc);
}
