use aide_e2e::phone::{app_value, record};
use aide_e2e::*;

/// An agent's question answered from the Android app's notification while the
/// app was not running: the app's process is started for it, its core with it
/// on the data it had, and the answer goes, for the question the notification
/// was about, as soon as the core is connected; until then it is refused with
/// nothing the app takes for a question already taken care of. Answered again
/// (from another notification left standing), the machine refuses it, as the
/// app reads it: failed_precondition with no reason key. What the phone read
/// is recorded for the app's QuestionNoticeTest (AIDE_ANDROID_NOTICE_RECORD
/// names the file; notice-answer-recorded.json among its test resources holds
/// one).
pub fn TestAndroidAnswerFromNotice(t: &T) {
    let w = OwnerMac::fake(t);
    let relay = w.app().status(t).relay_url;
    let dir = t.temp_dir();
    let phone = Phone::join(&w, &relay, &dir, "Pixel 9", "android");

    let (s, r) = w.start_session(MINUTE, &["--prompt", "ask Color|Which color?|red,blue"]);
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let mut asking = sv1::Session::default();
    eventually(t, MINUTE, "the question on the phone", || {
        let list = phone.app.list_sessions(Default::default()).unwrap_or_default().sessions;
        asking = list.into_iter().find(|x| &x.session_id == id).unwrap_or_default();
        asking.progress.pending_question.is_set()
    });
    let q = asking.progress.pending_question.question_id.clone();
    let item = asking.progress.pending_question.items[0].id.clone();
    phone.kill();

    // The button pressed: the process starts, and sends the answer until it went.
    let phone = Phone::start(t, &w.bin, &dir);
    let body = |label: &str| {
        json!({"sessionId": id, "questionId": q, "answers": [{"itemId": item, "selected": [label]}]}).to_string()
    };
    // As the app tells it (AppModel.deliver).
    let gone = |a: &http::Answer| {
        let e = a.json();
        matches!(text(&e["code"]), "failed_precondition" | "not_found")
            && e["details"].as_array().is_none_or(Vec::is_empty)
    };
    eventually(t, MINUTE, "the answer sent", || {
        let a = phone.ask("AnswerQuestion", &body("blue"));
        if gone(&a) {
            fatal!(t, "a question still waiting is called gone: {}", a.text());
        }
        a.status == 200
    });
    eventually(t, MINUTE, "the turn finishes with the answer", || {
        let g = w.get(id);
        g.status == "idle" && g.result.contains("blue")
    });

    let again = phone.ask("AnswerQuestion", &body("red"));
    if again.status == 200 || !gone(&again) {
        fatal!(t, "answered again: {} {}", again.status, again.text());
    }
    record(t, "AIDE_ANDROID_NOTICE_RECORD", &json!({"asking": app_value(&asking), "again": again.json()}));
}
