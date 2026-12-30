use std::time::SystemTime;

use aide_agy::agyapp::agyfixture::{Turn, conversation};
use aide_e2e::*;
use connectrpc::ErrorCode;

/// The owner sees the conversations the Antigravity app keeps on each
/// machine, this computer's in process and another's through the relay, and
/// reads one end to end (工单 #184). A machine with no Antigravity app has
/// none and says so (no folder); an id is never a path.
pub fn TestAntigravityAppSessions(t: &T) {
    const OURS: &str = "6a1f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b";
    const THEIRS: &str = "7b2f0c3e-2b4d-4e5f-8a9b-0c1d2e3f4a5b";
    let at = SystemTime::now() - secs(3600);
    // A home of Gemini's whose app keeps one conversation.
    let gemini = |id: &str, title: &str, cwd: &str, ask: &str, reply: &str, at: SystemTime| {
        let home = t.temp_dir();
        let turns = [Turn { user: true, text: ask, at }, Turn { user: false, text: reply, at: at + MINUTE }];
        conversation(join(&[&home, "antigravity"]).as_ref(), id, title, cwd, &turns);
        [format!("GEMINI_HOME={home}")]
    };
    let w = OwnerMac::new(t, &gemini(OURS, "本机的", "", "这台", "好。", at));
    let app = w.app();
    let home = app.get_status(Default::default()).or_fatal(t, "status");
    let there = gemini(THEIRS, "那台的", "file:///srv/notes", "那台", "收到。", at + secs(120));
    for (name, env) in [("work-pc", &there), ("bare-pc", &[format!("GEMINI_HOME={}", t.temp_dir())])] {
        let (mac, _) = w.other_mac(name, env);
        w.log_in_machine_only(&mac, &home, name);
    }

    let mut list = lv1::ListAntigravitySessionsResponse::default();
    eventually(t, MINUTE, "all three machines answer", || {
        app.list_antigravity_sessions(Default::default()).is_ok_and(|l| {
            list = l;
            list.unreachable.is_empty() && list.folders.len() == 3
        })
    });
    let listed = list.sessions.iter().map(|e| {
        let s = &e.session;
        format!("{} {} {} {} {}", e.machine_name, s.title, s.cwd, s.source, s.turns)
    });
    let listed: Vec<_> = listed.collect();
    if listed != ["work-pc 那台的 /srv/notes db 2", "owner-mac 本机的  db 2"] {
        fatal!(t, "listed: {listed:#?}");
    }
    if list.folders.iter().filter(|f| !f.folder.is_empty()).count() != 2 {
        fatal!(t, "folders: {:?}", list.folders);
    }
    let read = |machine: &str, id: &str| {
        app.read_antigravity_session(lv1::ReadAntigravitySessionRequest {
            machine_id: machine.into(),
            session_id: id.into(),
            view: sv1::EventView::EVENT_VIEW_FULL.into(),
            ..Default::default()
        })
    };
    for (machine, id, want) in [
        ("work-pc", THEIRS, "那台的: user: 那台; agent: 收到。"),
        ("owner-mac", OURS, "本机的: user: 这台; agent: 好。"),
    ] {
        let res = read(machine, id).or_fatal(t, format_args!("read {id} on {machine}"));
        let got = format!("{}: {}", res.session.title, talk(&res.events));
        if got != want {
            fatal!(t, "{machine}'s: {got}");
        }
    }
    let got = read("work-pc", "../../x");
    if !got.as_ref().is_err_and(|e| e.code == ErrorCode::NotFound) {
        fatal!(t, "a path for an id: {got:?}");
    }
}
