use aide_e2e::phone::{app_value, record};
use aide_e2e::*;

/// The Android app's end (工单 #276) of a session whose agent leaves work
/// running in the background between turns, on the core the app runs, as the
/// app reads it (protojson): the phone starts the session; its list carries
/// the work while the session waits (the row's chip, the page's tip); when
/// the work ends the session's own turn is told woken, by what; a second
/// session's work, stopped with its process, is told stopped. What the phone
/// read is recorded for the app's BackgroundWorkUiTest
/// (AIDE_ANDROID_BACKGROUND_RECORD names the file;
/// apps/android/app/src/test/resources/background276-recorded.json holds one),
/// which draws it on the app's pages.
pub fn TestAndroidBackgroundWork(t: &T) {
    let w = OwnerMac::fake(t);
    let (phone, st) = Phone::pixel(&w);
    let phone = phone.app;
    let start =
        |title: &str, prompt: &str| phone.start_titled(t, (&st.local_machine_id, "demo"), "claude", title, prompt);
    let idle = |s: &sv1::Session| s.status == sv1::SessionStatus::SESSION_STATUS_IDLE;

    // The work ends, and the session goes on by itself.
    let woke = start("点检项目工单 #10", "say set the check up\nbackground 6s verify at 21:00");
    let waiting = phone.wait_session(t, &woke, "the work in the background on the phone", |s| {
        idle(s) && s.background_tasks == ["verify at 21:00"]
    });
    let after = phone.wait_session(t, &woke, "the turn it began by itself, done", |s| {
        idle(s) && s.progress.turn_count == 2 && s.background_tasks.is_empty()
    });
    let woken_events = phone.page_events(t, &woke);
    let woken = |e: &sv1::SessionEvent| {
        matches!(&e.kind, Some(EventKind::TurnStarted(s))
            if s.turn == 2 && s.woken && s.woken_by == "verify at 21:00 completed")
    };
    if !woken_events.iter().any(woken) {
        fatal!(t, "turn 2, woken by the work's end: {woken_events:?}");
    }

    // The work stops with its process, let go while the session is idle.
    let stopped = start("夜间巡检", "say watching it\nbackground 1h watch the build");
    phone.wait_session(t, &stopped, "the second session's work on the phone", |s| {
        idle(s) && s.background_tasks.len() == 1
    });
    let req = lv1::InterruptSessionRequest { session_id: stopped.clone(), ..Default::default() };
    phone.interrupt_session(req).or_fatal(t, "stop");
    phone.wait_session(t, &stopped, "the work gone with its process", |s| s.background_tasks.is_empty());
    let mut stopped_events = vec![];
    eventually(t, secs(30), "the work told stopped", || {
        stopped_events = phone.page_events(t, &stopped);
        stopped_events.iter().any(|e| {
            matches!(&e.kind, Some(EventKind::BackgroundStopped(b))
                if b.tasks == ["watch the build"] && b.reason == "released")
        })
    });

    // As the app reads them (api/Models.kt: Session.backgroundTasks, TurnStarted.woken and wokenBy, SessionEvent.backgroundStopped).
    let doc = json!({
        "waiting": app_value(&waiting),
        "woken": app_value(&after),
        "wokenEvents": app_value(&woken_events),
        "stoppedEvents": app_value(&stopped_events),
        "stoppedSession": app_value(&phone.wait_session(t, &stopped, "the second session, idle", idle)),
    });
    let some = |events: &str, key: &str, want: Value| {
        list(&doc[events]).iter().any(|e| want.as_object().unwrap().iter().all(|(k, v)| e[key][k] == *v))
    };
    if doc["waiting"]["backgroundTasks"] != json!(["verify at 21:00"])
        || !some("wokenEvents", "turnStarted", json!({"woken": true, "wokenBy": "verify at 21:00 completed"}))
        || !some("stoppedEvents", "backgroundStopped", json!({"tasks": ["watch the build"], "reason": "released"}))
    {
        fatal!(t, "the app reads the work and its end: {doc}");
    }
    if !doc["woken"]["backgroundTasks"].is_null() {
        fatal!(t, "no work in the background once it ended: {}", doc["woken"]);
    }
    record(t, "AIDE_ANDROID_BACKGROUND_RECORD", &doc);
}
