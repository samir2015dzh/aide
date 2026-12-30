use aide_e2e::phone::{app_value, record};
use aide_e2e::*;

/// 工单 #310: a session rolled back from the Android app's own core, asked in
/// the JSON the app sends: a preview to before the owner's second message; a
/// file changes, and the rollback on that preview is refused for the reason
/// the app looks again on; on a new one it is done, the file no snapshot
/// holds kept, and the phone's events say so. What the phone was answered is
/// recorded for the app's RollbackUiTest (AIDE_ANDROID_ROLLBACK_RECORD names
/// the file; apps/android/app/src/test/resources/rollback310-recorded.json
/// holds one).
pub fn TestAndroidRollback(t: &T) {
    let w = OwnerMac::fake(t);
    let (phone, st) = Phone::pixel(&w);
    let app = &phone.app;
    let ask = |method: &str, body: Value| {
        let a = phone.ask(method, &body.to_string());
        (a.status, serde_json::from_slice::<Value>(&a.body).or_fatal(t, format_args!("{method}: {}", a.status)))
    };

    let first = "write 方案.md 一\nsay 第一版方案写好了。";
    let id = sv1::StartSessionRequest {
        idempotency_key: "rollback".into(),
        title: "登录页改版".into(),
        ..in_project("demo", "claude", first)
    };
    let mut started = String::new();
    eventually(t, MINUTE, "a session started from the phone", || {
        started = app.start(&st.local_machine_id, id.clone()).unwrap_or_default().session_id;
        !started.is_empty()
    });
    let id = &started;
    let idle = |turns: u32| {
        app.wait_session(t, id, &format!("idle after turn {turns}"), |s| {
            s.status == sv1::SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count == turns
        })
    };
    idle(1);
    let second = "write 方案.md 二\nwrite src/登录页.tsx two\nsay 登录页也改好了。";
    let req = lv1::SendMessageRequest {
        session_id: id.clone(),
        text: second.into(),
        client_message_id: "second".into(),
        ..Default::default()
    };
    app.send_message(req).or_fatal(t, "send");
    let session = app_value(&idle(2));
    let machines = app.list_machines(Default::default()).or_fatal(t, "machines").machines;
    let [machine] = &machines[..] else { fatal!(t, "machines: {machines:?}") };

    // The session's events, up to the one last says yes to.
    let events = |what: &str, last: &dyn Fn(&sv1::SessionEvent) -> bool| {
        let mut got = app.page_events(t, id);
        let Some(i) = got.iter().position(last) else { fatal!(t, "no {what} in {got:?}") };
        got.truncate(i + 1);
        got
    };
    let turns = events("second turn", &|e| matches!(&e.kind, Some(EventKind::TurnCompleted(c)) if c.turn == 2));
    let seq = turns.iter().rfind(|e| matches!(&e.kind, Some(EventKind::UserMessage(m)) if m.text == second));
    let seq = seq.or_fatal(t, format_args!("no second message in {turns:?}")).seq;

    let wt = w.worktree(id);
    let (mine, plan) = (join(&[&wt, "笔记.txt"]), join(&[&wt, "方案.md"]));
    write(t, &mine, "手写的\n");
    let preview = || {
        let (status, p) = ask("PreviewSessionRollback", json!({"sessionId": id, "messageSeq": seq}));
        if status != 200 {
            fatal!(t, "preview: {status} {p}");
        }
        p
    };
    let back = |preview: &Value| {
        ask("RollbackSession", json!({"sessionId": id, "messageSeq": seq, "previewToken": preview["token"]}))
    };
    let p = preview();
    if text(&p["token"]).is_empty()
        || p["changedCount"] != 2
        || p["newCount"] != 1
        || p["newFiles"][0]["path"] != "笔记.txt"
    {
        fatal!(t, "preview: {p}");
    }

    // Changed since: nothing is rolled back, for the reason the app reads.
    write(t, &plan, "二，又改了\n");
    let (status, stale) = back(&p);
    if status == 200 || !stale.to_string().contains(r#""reason":"rollback_preview_stale""#) {
        fatal!(t, "on a stale preview: {status} {stale}");
    }
    let now = read(t, &plan);
    if now != "二，又改了\n" {
        fatal!(t, "after the refused rollback: {now:?}");
    }
    let again = preview();
    if again["uncommittedCount"] != 1 {
        fatal!(t, "the new preview: {again}");
    }
    let (status, rolled_back) = back(&again);
    if status != 200 {
        fatal!(t, "rollback: {status} {rolled_back}");
    }
    idle(1);
    let (kept, plan) = (read(t, &mine), read(t, &plan));
    if kept != "手写的\n" {
        fatal!(t, "the file no snapshot holds: {kept:?}");
    }
    if plan.trim() != "一" {
        fatal!(t, "方案.md: {plan:?}");
    }
    if exists(&join(&[&wt, "src"])) {
        fatal!(t, "src is still there");
    }
    let after = events("rollback", &|e| matches!(e.kind, Some(EventKind::RolledBack(_))));
    let doc = json!({"session": session, "machine": app_value(machine), "events": app_value(&turns), "preview": p,
        "stale": stale, "again": again, "rolledBack": rolled_back, "eventsAfter": app_value(&after)});
    record(t, "AIDE_ANDROID_ROLLBACK_RECORD", &doc);
}
