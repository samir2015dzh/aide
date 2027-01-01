use std::time::{Duration, SystemTime};

use aide_e2e::phone::{app_json, app_value, record};
use aide_e2e::*;

/// The owner puts a session off on the desktop (稍后再看); its machine keeps
/// it, so the phone (the Android app's own core, logged in to the same
/// account) reads the same time, not due. What the phone takes back is back
/// on the desktop's watch at once. aided restarts: still put off. Put off
/// once more, for a moment, from the phone, it is due by itself on both, and
/// over on both once the desktop opens it. The phone asks as the app does, in
/// its own JSON, and what it read at each step is recorded for the app's
/// LaterTest (AIDE_ANDROID_LATER_RECORD names the file; later-recorded.json
/// among its test resources holds one).
pub fn TestPutOffSession(t: &T) {
    let w = OwnerMac::fake(t);
    let (phone, _) = Phone::pixel(&w);

    let start = |title: &str| {
        let (s, r) = w.start_session(MINUTE, &["--title", title, "--prompt", "say 好了", "--wait"]);
        if s.session_id.is_empty() {
            fatal!(t, "start {title}: {r:?}");
        }
        s.session_id
    };
    let (kept, other) = (&start("晚上再看的发布"), &start("顺手的小改"));
    let scr = Screen::watch(t, &w.app());
    let on_screen =
        |id: &str, want: &sv1::Session| scr.has(|s| s.sessions.get(id).is_some_and(|s| s.later == want.later));
    let on_phone = |id: &str, want: &sv1::Session| {
        phone.app.wait_session(t, id, &format!("the session read later={:?}", want.later), |s| s.later == want.later)
    };
    let request = |id: &str, by: Option<Duration>| {
        let until = by.map(|d| (SystemTime::now() + d).into()).into();
        sv1::SetSessionLaterRequest { session_id: id.into(), until, ..Default::default() }
    };
    // Put off by a while, or taken back: the session as the machine answers.
    let answered = |by: Option<Duration>, s: sv1::Session| {
        if s.later.is_set() != by.is_some() || s.later.due {
            fatal!(t, "put off by {by:?}: {s:?}");
        }
        s
    };
    let on_desktop = |id: &str, by: Option<Duration>| {
        let r = w.app().set_session_later(request(id, by)).or_fatal(t, "put off");
        answered(by, r.session.into_option().unwrap_or_default())
    };
    let from_phone = |id: &str, by: Option<Duration>| {
        let a = phone.ask("SetSessionLater", &app_json(&request(id, by)));
        if a.status != 200 {
            fatal!(t, "put off by {by:?} on the phone: {} {}", a.status, a.text());
        }
        answered(by, serde_json::from_value(a.json()["session"].clone()).or_fatal(t, "the phone's answer"))
    };

    // The desktop puts both off.
    let s = on_desktop(kept, Some(60 * MINUTE));
    let o = on_desktop(other, Some(60 * MINUTE));
    eventually(t, secs(10), "both put off on the desktop's watch", || on_screen(kept, &s) && on_screen(other, &o));
    let off = on_phone(kept, &s);

    // The phone takes one back: the desktop's watch has it.
    let back = from_phone(other, None);
    eventually(t, secs(10), "taken back from the phone, on the desktop's watch", || on_screen(other, &back));

    // aided restarts: the other still is, until the same time.
    w.restart_owner(false);
    scr.follow(t, &w.app());
    eventually(t, secs(30), "still put off on the desktop's watch after the restart", || {
        on_screen(kept, &s) && on_screen(other, &back)
    });
    on_phone(kept, &s);

    // Its time comes: due on both, which did nothing for it.
    let soon = from_phone(kept, Some(secs(3)));
    let mut due = soon.clone();
    due.later.get_or_insert_default().due = true;
    eventually(t, secs(30), "due on the desktop's watch", || on_screen(kept, &due));
    let due = on_phone(kept, &due);

    // The desktop opens it: over, on both.
    let req = sv1::MarkSessionSeenRequest { session_id: kept.into(), opened: true, ..Default::default() };
    w.app().mark_session_seen(req).or_fatal(t, "open");
    eventually(t, secs(10), "over on the desktop's watch", || on_screen(kept, &back));
    let over = on_phone(kept, &back);

    let doc = json!({
        "off": app_value(&off), "due": app_value(&due), "over": app_value(&over), "back": app_value(&back),
        "asks": [app_value(&request(other, None)), app_value(&request(kept, Some(secs(3))))],
    });
    record(t, "AIDE_ANDROID_LATER_RECORD", &doc);
}
