use aide_e2e::phone::{app_value, record};
use aide_e2e::*;

/// What the Android app goes by on a session's page, as its core has it from
/// a real machine. Opened on the phone, a finished turn is seen: `seen.turns`
/// counts it, and one `turn_completed` of that turn says where the line
/// 「从这里开始是新的」 goes once another agent asks for a second. Read back
/// part by part, as finding in it does, the conversation is whole, in order,
/// down to its first event. And of two other sessions that ask, one answered
/// from the phone waits no more, while the other is the next to answer. What
/// the phone read is recorded for the app's SessionReadingTest
/// (AIDE_ANDROID_READING_RECORD names the file; session-reading-recorded.json
/// among its test resources holds one).
pub fn TestAndroidSessionReading(t: &T) {
    let w = OwnerMac::fake(t);
    let phone = Phone::join(&w, &w.app().status(t).relay_url, &t.temp_dir(), "Pixel 9", "android");
    let start = |prompt: &str| {
        let (s, r) = w.start_session(MINUTE, &["--prompt", prompt]);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        s.session_id
    };
    let on_phone = |id: &str| {
        let list = phone.app.list_sessions(Default::default()).unwrap_or_default().sessions;
        list.into_iter().find(|s| s.session_id == id).unwrap_or_default()
    };

    let id = start("say retry with jitter");
    eventually(t, MINUTE, "the first turn done on the phone", || on_phone(&id).progress.turn_count == 1);
    let a = phone.ask("MarkSessionSeen", &json!({"sessionId": id, "opened": true}).to_string());
    if a.status != 200 {
        fatal!(t, "opened on the phone: {} {}", a.status, a.text());
    }
    w.send(MINUTE, &id, "say jitter added");
    let mut session = sv1::Session::default();
    eventually(t, MINUTE, "the second turn done on the phone", || {
        session = on_phone(&id);
        session.progress.turn_count == 2 && session.progress.phase != "running"
    });
    if session.seen.turns != 1 {
        fatal!(t, "seen: {} turns, want the one that was opened", session.seen.turns);
    }

    let mut events: Vec<serde_json::Value> = Vec::new();
    loop {
        let before = events.first().map_or("0".into(), |e| text(&e["seq"]).to_string());
        let a = phone.ask(
            "ListSessionEvents",
            &json!({"sessionId": id, "beforeSeq": before, "limit": 3, "view": "EVENT_VIEW_BASIC"}).to_string(),
        );
        let page = a.json();
        let mut part = page["events"].as_array().cloned().unwrap_or_default();
        if a.status != 200 || part.is_empty() {
            fatal!(t, "the events before {before}: {} {}", a.status, a.text());
        }
        part.append(&mut events);
        events = part;
        if page["hasMoreBefore"] != true {
            break;
        }
    }
    let seqs: Vec<u64> = events.iter().map(|e| text(&e["seq"]).parse().unwrap_or(0)).collect();
    if seqs[0] != 1 || !seqs.windows(2).all(|w| w[1] == w[0] + 1) {
        fatal!(t, "read back part by part: {seqs:?}");
    }
    let ends = events.iter().filter(|e| e["turnCompleted"]["turn"] == 1).count();
    if ends != 1 {
        fatal!(t, "the first turn's end is told {ends} times");
    }

    let (answered, next) = (start("ask Color|Which color?|red,blue"), start("ask Size|Which size?|S,M"));
    let asks = |id: &str| on_phone(id).progress.pending_question.is_set();
    eventually(t, MINUTE, "both questions on the phone", || asks(&answered) && asks(&next));
    let q = on_phone(&answered).progress.pending_question.clone().into_option().unwrap_or_default();
    phone.app.answer(&answered, &q, "blue").or_fatal(t, "answer");
    eventually(t, MINUTE, "the one answered waits no more", || !asks(&answered));
    let waiting: Vec<_> = [&answered, &next].iter().map(|id| app_value(&on_phone(id))).collect();
    if !asks(&next) {
        fatal!(t, "the other one no longer asks");
    }
    record(
        t,
        "AIDE_ANDROID_READING_RECORD",
        &json!({"session": app_value(&session), "events": events, "answered": answered, "next": next, "sessions": waiting}),
    );
}
