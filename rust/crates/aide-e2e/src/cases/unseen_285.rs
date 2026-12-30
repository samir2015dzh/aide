use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use aide_e2e::mcp::{OauthApp, mcp_address};
use aide_e2e::*;
use sv1::receipt_recipient::State::STATE_HANDLED;
use sv1::{Session, SessionStatus::SESSION_STATUS_IDLE};

/// Where a session whose turn ended stands for its owner, as every app
/// decides it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shows {
    /// A result the owner has not opened, nor any agent reported.
    New,
    Done,
    /// Anything else: running, failed, waiting.
    Other,
}

fn shows(s: &Session) -> Shows {
    if s.status != SESSION_STATUS_IDLE || s.progress.last_failure.is_set() {
        Shows::Other
    } else if s.seen.is_set() && s.progress.turn_count > s.seen.turns {
        Shows::New
    } else {
        Shows::Done
    }
}

/// A session as the owner's app reads it (aided asking its machine).
#[track_caller]
fn owner_session(w: &OwnerMac, id: &str) -> Session {
    w.app_session(id).or_fatal(&w.t, format_args!("session {id} not listed"))
}

/// 工单 #285 ①, end to end with real binaries: a session the owner's
/// personal agent (Muse, connected through the MCP gateway) started ends its
/// turn; its receipt goes to Muse's inbox, and the owner's app shows a new
/// result not opened. Muse lists it (taken): still not opened, nobody
/// reported it. Muse acknowledges it handled (message_ack): within moments
/// the owner's app shows it done, its receipt read and reported. Held for the
/// owner instead (held=true), it stays a new result; so does a session the
/// owner started, which no agent reports.
pub fn TestUnseenClearedByAgentAck285(t: &T) {
    let w = OwnerMac::fake(t);
    w.serve_mcp(&[]);
    // The Mac comes back to the restarted relay on its own time: the
    // sessions below start on it, which the relay refuses while it is not
    // back ("no project "demo" on the machines online now; offline:
    // owner-mac").
    eventually(t, MINUTE, "the Mac back online", || !w.cli(secs(30), &["project", "list"]).stdout.contains("offline"));

    let mut app = OauthApp::new(t, &mcp_address(t, &w.app()), "Muse");
    let page = app.authorize();
    let page = app.connect(&page);
    let token = app.finish(&page).access;
    let muse = app.session(&token);
    let call = |tool: &str, args: Value| {
        let d = muse.call(tool, args);
        if d["ok"] != true {
            fatal!(t, "{tool}: {d}");
        }
        d
    };
    eventually(t, secs(40), "Muse among the contacts, with an inbox", || {
        let d = muse.call("message_contacts", Value::Null);
        let there = d["ok"] == true
            && d.to_string().contains(r#""kind":"mcp""#)
            && !d.to_string().contains(r#""has_inbox":false"#);
        if !there {
            std::thread::sleep(secs(1));
        }
        there
    });
    // Has Muse start a session and take (list) its receipt: the message's
    // id, and the session's.
    let receipt = |prompt: &str| {
        call("session_start", json!({"project": "demo", "prompt": prompt}));
        let mut m = Value::Null;
        eventually(t, MINUTE, "the session's receipt in Muse's inbox", || {
            let l = call("message_list", Value::Null);
            let done = l["messages"].as_array().and_then(|l| l.iter().find(|m| m["news"]["kind"] == "turn_done"));
            m = done.cloned().unwrap_or_default();
            !m.is_null()
        });
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        (text(&m["id"]), text(&m["news"]["session_id"]))
    };
    let still_new = |what: &str, id: &str| {
        let s = owner_session(&w, id);
        if shows(&s) != Shows::New {
            fatal!(t, "{what}: {:?} {s:?}", shows(&s));
        }
    };

    let (message, id) = receipt("say 合并链跑完了");
    still_new("a finished turn nobody opened or reported", &id);
    // Taken, not acknowledged: still new to the owner, past the machine's
    // first looks at the post office (every 10 s).
    std::thread::sleep(secs(22));
    still_new("only taken by Muse", &id);
    let acked = Instant::now();
    call("message_ack", json!({"message_id": [message]}));
    eventually(t, secs(30), "the turn seen once Muse acknowledged its receipt", || {
        shows(&owner_session(&w, &id)) == Shows::Done
    });
    let took = acked.elapsed();
    let s = owner_session(&w, &id);
    let to = &s.receipt.recipients;
    if s.seen.turns != 1 || to.len() != 1 || to[0].state != STATE_HANDLED {
        fatal!(t, "seen {:?}, receipt {:?}", s.seen, s.receipt);
    }
    t.log(format_args!("acceptance ①: Muse's acknowledgement cleared the new result {took:.0?} after it was made"));

    // Held for the owner: Muse did not report it, the owner is still to see
    // it.
    let (message, id) = receipt("say 这条留给主人看");
    call("message_ack", json!({"message_id": [message], "held": true}));
    std::thread::sleep(secs(22));
    still_new("held for the owner", &id);

    // The owner's own session: no agent reports it.
    let mine = sv1::StartSessionRequest {
        project_id: "demo".into(),
        agent: "claude".into(),
        prompt: "say 主人自己的".into(),
        ..Default::default()
    };
    let id = w.app_start(&w.machine_id, mine);
    w.app_idle(MINUTE, &id, 1);
    still_new("the owner's own session", &id);
}

/// The sessions a screen follows through LocalService.Watch, keeping the
/// later of two states as the apps decided before 工单 #285 (@aide/core
/// isLaterState: by last event, then updated_at; nothing kept of what was
/// seen from an earlier one): what the machine's side of the fix alone must
/// hold up against.
#[derive(Clone, Default)]
struct HeldScreen(Arc<Mutex<HashMap<String, Session>>>);

impl HeldScreen {
    /// Follows until the stream ends.
    fn follow(&self, w: &OwnerMac) {
        let stream = w.app().watch(Default::default()).or_fatal(&w.t, "watch");
        let held = self.0.clone();
        std::thread::spawn(move || {
            while let Ok(m) = stream.next(secs(600)) {
                let mut held = held.lock().unwrap();
                for s in m.sessions {
                    let at = |s: &Session| (s.progress.last_event_seq, time_of(&s.updated_at));
                    if held.get(&s.session_id).is_none_or(|old| at(old) <= at(&s)) {
                        held.insert(s.session_id.clone(), s);
                    }
                }
            }
        });
    }

    fn session(&self, id: &str) -> Option<Session> {
        self.0.lock().unwrap().get(id).cloned()
    }

    fn shows(&self, id: &str) -> Option<Shows> {
        self.session(id).as_ref().map(shows)
    }
}

/// 工单 #285 ②, the sample's case end to end: a session whose turns ended one
/// after another (as DSH's #279 one) shows as a new result; aided restarts
/// (its machine with it) while the app stays open, holding the session as it
/// was; the owner opens it once. Before the fix the app kept what it held,
/// the session read back after the restart being a moment "earlier" (its
/// updated_at back from the store in whole seconds, its last event from the
/// last stored row), and dropped the opened state for the same reason: the
/// result stayed new however often it was opened, until the app restarted.
/// Now it is done at once, and stays so.
pub fn TestUnseenOpenedAfterRestart285(t: &T) {
    let w = OwnerMac::fake(t);
    let (s, r) = w.start_session(MINUTE, &["--title", "桥插件换装", "--prompt", "say 第一步换好了", "--wait"]);
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    w.turn(id, "say 第二步也好了");
    w.wait_status(id, "idle");
    let screen = HeldScreen::default();
    screen.follow(&w);
    eventually(t, secs(30), "a new result on the screen", || screen.shows(id) == Some(Shows::New));
    let before = screen.session(id).unwrap();
    if before.progress.turn_count != 2 {
        fatal!(t, "turns: {:?}", before.progress);
    }

    w.restart_owner(false);
    screen.follow(&w); // the app's watch, again, keeping what it held
    let back = owner_session(&w, id);
    let at = |s: &Session| format!("seq {} at {:?}", s.progress.last_event_seq, time_of(&s.updated_at));
    t.log(format_args!("held {}; read back after the restart {}", at(&before), at(&back)));
    let opened = Instant::now();
    let seen = sv1::MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
    w.app().mark_session_seen(seen).or_fatal(t, "open the session");
    eventually(t, secs(10), "opened once, the result done on the screen", || screen.shows(id) == Some(Shows::Done));
    let took = opened.elapsed();
    t.log(format_args!("acceptance ②: opened once after the restart, done on the screen {took:.0?} later"));
    std::thread::sleep(secs(3));
    if screen.shows(id) != Some(Shows::Done) {
        fatal!(t, "back again: {:?}", screen.shows(id));
    }
}
