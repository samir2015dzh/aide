use aide_e2e::phone::app_json;
use aide_e2e::*;

/// The Android app's end (工单 #277) of a session whose turn ended without
/// its work being done, as the app reads it (protojson) from the core it
/// runs: an agent's session 点检工单 #18, started under the name muse
/// expecting a pull request, says its branch tasks still run and ends its
/// turn: unfinished, why, and its receipt sent to muse; a second session of
/// the agent's, done, has neither the mark nor anything but a receipt of
/// work done. What the phone read is recorded for the app's UnfinishedUiTest
/// (AIDE_ANDROID_UNFINISHED_RECORD names the file;
/// apps/android/app/src/test/resources/unfinished277-recorded.json holds one).
pub fn TestAndroidUnfinishedTurn(t: &T) {
    let w = OwnerMac::fake(t);
    let (phone, _) = Phone::pixel(&w);

    let start = |args: &[&str]| {
        let (s, r) = w.start_session(secs(30), &concat(&["--as", "muse"], args));
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        s.session_id
    };
    let says = "采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。";
    let unfinished = start(&["--expect-pr", "--title", "点检工单 #18", "--prompt", &format!("say {says}")]);
    let done = start(&["--title", "例行巡检", "--prompt", "say 巡检做完了，没有发现问题。"]);

    // The session as the phone's list has it, its receipt sent.
    let listed = |id: &str| {
        let mut s = None;
        eventually(t, MINUTE, "the session's receipt sent, on the phone", || {
            let list = phone.app.list_sessions(Default::default()).unwrap_or_default().sessions;
            s = list.into_iter().find(|x| x.session_id == id);
            s.as_ref().is_some_and(|s| {
                let to = &s.receipt.recipients;
                s.status == sv1::SessionStatus::SESSION_STATUS_IDLE
                    && to.len() == 1
                    && to[0].state == sv1::receipt_recipient::State::STATE_SENT
            })
        });
        s.unwrap()
    };
    let req = lv1::StreamSessionEventsRequest {
        session_id: unfinished.clone(),
        view: sv1::EventView::EVENT_VIEW_BASIC.into(),
        ..Default::default()
    };
    let events = phone.app.stream_session_events(req).or_fatal(t, "the events").all(t, MINUTE);

    // As the app reads them (api/Models.kt: Session.unfinished, receipt, expectPullRequest).
    let first = app_json(&listed(&unfinished));
    let second = app_json(&listed(&done));
    let kinds = r#"{"kind":"KIND_SAYS_UNFINISHED","detail":""#;
    let pr = r#""},{"kind":"KIND_NO_PULL_REQUEST","detail":"aide/"#;
    for (doc, want) in [
        (&first, r#""expectPullRequest":true"#),
        (&first, &format!(r#""unfinished":{{"turn":1,"reasons":[{kinds}{says}{pr}"#)),
        (&first, r#""receipt":{"turn":1,"kind":"turn_unfinished","recipients":[{"inbox":"c_"#),
        (&first, r#""name":"muse","state":"STATE_SENT""#),
        (&second, r#""receipt":{"turn":1,"kind":"turn_done","recipients":[{"inbox":"c_"#),
        (&second, r#""state":"STATE_SENT""#),
    ] {
        if !doc.contains(want) {
            fatal!(t, "the app reads {want}: {doc}");
        }
    }
    if second.contains(r#""unfinished""#) {
        fatal!(t, "a session whose work is done is not unfinished: {second}");
    }
    if let Some(out) = env("AIDE_ANDROID_UNFINISHED_RECORD") {
        let value = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        let events: Vec<Value> = events.iter().map(|e| value(&app_json(e))).collect();
        let doc = json!({"unfinished": value(&first), "done": value(&second), "unfinishedEvents": events});
        write(t, &out, format!("{}\n", serde_json::to_string_pretty(&doc).unwrap()));
    }
}
