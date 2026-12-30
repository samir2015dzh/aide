use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use aide_e2e::phone::app_json;
use aide_e2e::*;
use sv1::SessionStatus;

/// Acceptance 2 of the Android app (WO #1) on the core the app binds, driven
/// through LocalService as the app drives it: the phone logs in with the
/// account and password (nothing signed on it, no one approving), sees an
/// agent that logged in, follows that agent's session live and answers its
/// question, and the session carries on to its end.
pub fn TestAndroidCore(t: &T) {
    let w = OwnerMac::fake(t);
    let home = w.app().status(t);

    // The app starts its core, and logs in.
    let phone = Phone::join(&w, &home.relay_url, &t.temp_dir(), "Xiaomi 15 Pro", "android");
    let phone = &phone.app;
    let st = phone.status(t);
    if !st.initialized {
        fatal!(t, "the phone after logging in: {st:?}");
    }
    eventually(t, secs(30), "the phone among the Mac's devices", || {
        let ds = w.app().list_devices(Default::default()).unwrap_or_default().devices;
        ds.iter().any(|d| d.platform == "android" && d.label == "Xiaomi 15 Pro")
    });

    // The app's Watch, as the Kotlin app reads it (the JSON codec): its
    // notices come from it (push/LiveNotices.kt) while the connection
    // service keeps the core running. Recorded for the app's
    // LiveNoticesReplayTest (AIDE_ANDROID_WATCH_RECORD names the file).
    let watch = AppWatch::follow(phone);

    // An agent (the cloud assistant) logs in with the account; the phone's
    // Watch brings it, with no one approving.
    let muse = w.add_agent("Muse", None);
    watch.wait(t, "the agent in the app's Watch", |m| m.clients.iter().any(|c| c.label == "Muse"));

    // The agent starts a session that asks; the phone sees it as Muse's, follows it, and answers.
    let start = |prompt: &str| {
        let r = w.cli_as(&muse, MINUTE, &["session", "start", "--project", "demo", "-o", "json", "--prompt", prompt]);
        let id = SessionJson::first(&r.stdout).session_id;
        if id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        id
    };
    let id = &start("ask Color|Which color?|red,blue");
    let req = lv1::StreamSessionEventsRequest {
        session_id: id.clone(),
        follow: true,
        partial: true,
        view: sv1::EventView::EVENT_VIEW_BASIC.into(),
        ..Default::default()
    };
    let stream = phone.stream_session_events(req).or_fatal(t, "follow the session");
    let s = phone.wait_session(t, id, "the question on the phone", |s| {
        let clients = phone.list_clients(Default::default()).unwrap_or_default().clients;
        s.progress.pending_question.is_set() && clients.iter().any(|c| c.client_id == s.created_by && c.label == "Muse")
    });
    // A person answers once the phone showed the question: the app's Watch brought it.
    let asks = |m: &lv1::WatchResponse, id: &str| {
        m.sessions.iter().any(|s| {
            s.session_id == id
                && s.status == SessionStatus::SESSION_STATUS_WAITING_INPUT
                && s.progress.pending_question.is_set()
        })
    };
    watch.wait(t, "the question in the app's Watch", |m| asks(m, id));
    phone.answer(id, &s.progress.pending_question, "red").or_fatal(t, "answer on the phone");
    // The phone's live stream carries the whole turn: the question, its answer and the reply.
    let (mut asked, mut resolved, mut replied) = (false, false, false);
    let end = Instant::now() + MINUTE;
    while !(asked && resolved && replied) {
        match stream.next(end.saturating_duration_since(Instant::now())).map(|e| e.kind) {
            Ok(Some(EventKind::QuestionAsked(_))) => asked = true,
            Ok(Some(EventKind::QuestionResolved(_))) => resolved = true,
            Ok(Some(EventKind::AgentMessage(m))) => replied |= m.text.contains("answer: red"),
            Ok(_) => {}
            Err(e) => {
                fatal!(t, "the phone's stream: asked {asked}, resolved {resolved}, replied {replied}, then {e:?}")
            }
        }
    }
    // Muse's own sessions are Muse's: the phone (the owner) sees them end.
    phone.wait_session(t, id, "the session carries on to its end", |s| {
        s.status == SessionStatus::SESSION_STATUS_IDLE && s.result.contains("answer: red")
    });

    // The owner's own session (started in the Mac's app; w.cli is an agent),
    // and one of Muse's that fails.
    let mine = w.app().start(&home.local_machine_id, in_project("demo", "claude", "say mine"));
    if !mine.as_ref().is_ok_and(|s| s.created_by == "owner") {
        fatal!(t, "the owner's session: {mine:?}");
    }
    let failing = start("sleep 3s\nfail boom");
    watch.wait(t, "the failure in the app's Watch", |m| {
        m.sessions.iter().any(|s| s.session_id == failing && s.progress.last_failure.is_set())
    });

    // The relay goes away while one of Muse's sessions is about to ask: the
    // core tries again until it is back, and the question comes then.
    let later = start("sleep 8s\nask Shade|Which shade?|light,dark");
    w.relay().stop();
    let connected = |m: &lv1::WatchResponse| m.status.as_option().map(|st| st.relay_connected);
    watch.wait(t, "the app sees the relay gone", |m| connected(m) == Some(false));
    std::thread::sleep(secs(10)); // the question is asked meanwhile
    w.start_relay();
    watch.wait(t, "the app reconnected", |m| connected(m) == Some(true));
    watch.wait(t, "the question asked while the relay was away", |m| asks(m, &later));
    if let Some(out) = env("AIDE_ANDROID_WATCH_RECORD") {
        write(t, &out, watch.lines());
    }
}

/// The core's Watch as the app follows it, in JSON: each message, and when
/// it came. Dropped, it stops following.
struct AppWatch {
    got: Arc<Mutex<Vec<(jiff::Timestamp, lv1::WatchResponse)>>>,
    /// The first message `wait` has not looked at.
    next: Cell<usize>,
    _on: Arc<()>,
}

impl AppWatch {
    fn follow(phone: &Local) -> AppWatch {
        let mut phone = phone.clone();
        let config = phone.client.config().clone().json();
        *phone.client.config_mut() = config;
        let (got, on) = (Arc::<Mutex<Vec<_>>>::default(), Arc::new(()));
        let (to, still) = (got.clone(), Arc::downgrade(&on));
        std::thread::spawn(move || {
            while still.strong_count() > 0 {
                if let Ok(stream) = phone.watch(Default::default()) {
                    while still.strong_count() > 0 {
                        match stream.next(secs(1)) {
                            Ok(m) => to.lock().unwrap().push((jiff::Timestamp::now(), m)),
                            Err(NoMessage::Timeout) => {}
                            Err(NoMessage::End(_)) => break,
                        }
                    }
                }
                std::thread::sleep(millis(500)); // again, as the app does
            }
        });
        AppWatch { got, next: Cell::new(0), _on: on }
    }

    /// Waits for a message, from the next one not looked at on, that ok says
    /// yes to.
    #[track_caller]
    fn wait(&self, t: &T, what: &str, ok: impl Fn(&lv1::WatchResponse) -> bool) {
        eventually(t, secs(90), what, || {
            let got = self.got.lock().unwrap();
            let found = got[self.next.get()..].iter().position(|(_, m)| ok(m));
            self.next.set(found.map_or(got.len(), |i| self.next.get() + i + 1));
            found.is_some()
        });
    }

    fn lines(&self) -> String {
        let got = self.got.lock().unwrap();
        got.iter().map(|(at, m)| format!("{{\"at\":\"{at}\",\"watch\":{}}}\n", app_json(m))).collect()
    }
}
