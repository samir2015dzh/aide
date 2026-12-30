use aide_e2e::phone::{app_value, record};
use aide_e2e::*;

/// The desktop app pins a session (工单 #295 条目 1); its machine keeps it,
/// so the phone (the Android app's own core, logged in to the same account)
/// reads it pinned too, on its list and its watch, and its finished turn is
/// still a new result (pinning is not seeing). The phone unpins another; the
/// desktop's watch has it at once. aided restarts (its machine with it): the
/// pin is still there, on the desktop's watch again and on the phone's list.
/// What the phone read is recorded for the app's PinnedSessionsTest
/// (AIDE_ANDROID_PINNED_RECORD names the file;
/// apps/android/app/src/test/resources/pinned295-recorded.json holds one),
/// which draws it on the app's list.
pub fn TestPinnedSession295(t: &T) {
    let w = OwnerMac::fake(t);
    let (phone, _) = Phone::pixel(&w);

    let start = |title: &str| {
        let (s, r) = w.start_session(MINUTE, &["--title", title, "--prompt", "say 好了", "--wait"]);
        if s.session_id.is_empty() {
            fatal!(t, "start {title}: {r:?}");
        }
        s.session_id
    };
    let (pinned, other) = (&start("盯住的发布"), &start("顺手的小改"));
    let scr = Screen::watch(t, &w.app());
    let on_screen = |id: &str, want: bool| scr.has(|s| s.sessions.get(id).is_some_and(|s| s.pinned == want));
    let on_phone = |id: &str, want: bool| {
        phone.app.wait_session(t, id, &format!("the session read pinned={want}"), |s| s.pinned == want)
    };
    let pin = |app: &Local, id: &str, pinned: bool| {
        let req = sv1::SetSessionPinnedRequest { session_id: id.into(), pinned, ..Default::default() };
        let r = app.set_session_pinned(req).or_fatal(t, "pin");
        if r.session.pinned != pinned {
            fatal!(t, "pin: {r:?}");
        }
    };

    // The desktop pins both.
    pin(&w.app(), pinned, true);
    pin(&w.app(), other, true);
    eventually(t, secs(10), "both pinned on the desktop's watch", || on_screen(pinned, true) && on_screen(other, true));
    let s = on_phone(pinned, true);
    if s.seen.turns != 0 {
        fatal!(t, "pinning saw its turn: {:?}", s.seen);
    }

    // The phone unpins one: the desktop's watch has it.
    pin(&phone.app, other, false);
    eventually(t, secs(10), "unpinned from the phone, on the desktop's watch", || on_screen(other, false));
    let unpinned = on_phone(other, false);

    // aided restarts: the pin is kept.
    w.restart_owner(false);
    scr.follow(t, &w.app());
    eventually(t, secs(30), "still pinned on the desktop's watch after the restart", || {
        on_screen(pinned, true) && on_screen(other, false)
    });
    let after = on_phone(pinned, true);
    if !w.app().session(pinned).is_some_and(|s| s.pinned) {
        fatal!(t, "not pinned on the desktop's list after the restart");
    }
    let doc = json!({"pinned": app_value(&after), "unpinned": app_value(&unpinned)});
    record(t, "AIDE_ANDROID_PINNED_RECORD", &doc);
}
