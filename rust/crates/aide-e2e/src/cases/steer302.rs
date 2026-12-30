use aide_e2e::phone::{app_value, record};
use aide_e2e::*;
use sv1::{SendMode, SessionStatus, SteerSupport};

/// The owner's phone (工单 #302), on the core the app runs and through the
/// relay, sends into a running turn as chosen: one for the next turn waits
/// in the session, in sight; one steered goes into the turn past it, though
/// it was sent later; a resend of either is the same message; one the turn
/// does not take waits, said so; an agent that takes nothing mid-turn says
/// so of its session. What the phone read is recorded for the app's
/// SteerUiTest (AIDE_ANDROID_STEER_RECORD names the file;
/// apps/android/app/src/test/resources/steer302-recorded.json holds one),
/// which draws it on the app's pages.
pub fn TestSteerOrQueueThroughRelay(t: &T) {
    let gemini = format!("AIDE_GEMINI_BIN={}", program(&bin_dir(t), "fakeacp"));
    let state = format!("FAKE_ACP_STATE={}", join(&[&t.temp_dir(), "fakeacp"]));
    let w = OwnerMac::new(t, &["AIDE_FAKE_PROVIDERS=1", &gemini, &state]);
    let (phone, st) = Phone::pixel(&w);
    let app = &phone.app;

    let get = |id: &str| app.session(id).unwrap_or_default();
    let events = |id: &str| app.page_events(t, id);
    // A session of the owner's, its first turn at work: it said 开工了 (ACP's
    // words are an event only once its next step begins).
    let running = |agent: &str, title: &str, prompt: &str, steer: SteerSupport| {
        let id = app.start_titled(t, (&st.local_machine_id, "demo"), agent, title, prompt);
        let said = |e: &sv1::SessionEvent| matches!(&e.kind, Some(EventKind::AgentMessage(m)) if m.text == "开工了");
        eventually(t, MINUTE, &format!("{title} at work"), || {
            get(&id).status == SessionStatus::SESSION_STATUS_RUNNING
                && (agent == "gemini" || events(&id).iter().any(said))
        });
        let s = get(&id);
        if s.steer != steer {
            fatal!(t, "steer of {title}: {:?}", s.steer);
        }
        id
    };
    // How a message goes, and it: "QUEUED say x".
    let routed = |route: String, text: &str| format!("{} {text}", route.trim_start_matches("MESSAGE_ROUTE_"));
    let waiting = |s: &sv1::Session| {
        let all = s.queued_messages.iter().map(|q| routed(format!("{:?}", q.route), &q.text));
        all.collect::<Vec<_>>().join(" | ")
    };
    let send = |id: &str, text: &str, mode: SendMode| {
        let req = lv1::SendMessageRequest {
            session_id: id.into(),
            text: text.into(),
            client_message_id: format!("cmid {text}"),
            mode: mode.into(),
            ..Default::default()
        };
        app.send_message(req).or_fatal(t, format_args!("send {text}")).session.into_option().unwrap_or_default()
    };
    // Sent, and sent again as after a lost answer: what waits then.
    let twice = |id: &str, text: &str, mode: SendMode, want: &str| {
        for _ in 0..2 {
            let got = waiting(&send(id, text, mode));
            if got != want {
                fatal!(t, "waiting after {text:?}: {got:?}");
            }
        }
    };
    // The messages after the first, as the conversation has them.
    let sent = |id: &str, want: &str| {
        let all = events(id).into_iter().filter_map(|e| match &e.kind {
            Some(EventKind::UserMessage(u)) => {
                Some(format!("{} {}", e.turn_id, routed(format!("{:?}", u.route), &u.text)))
            }
            _ => None,
        });
        let got = all.skip(1).collect::<Vec<_>>().join(" | ");
        if got != want {
            fatal!(t, "messages {got:?}, want {want:?}");
        }
    };
    let idle = |id: &str| {
        app.wait_session(t, id, "its turns done", |s| {
            s.status == SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count == 2
        })
    };
    let mut doc = json!({});
    let mut keep = |key: &str, id: &str| {
        doc[key] = app_value(&get(id));
        doc[format!("{key}Events")] = app_value(&events(id));
    };
    let (steer, queue) = (SendMode::SEND_MODE_STEER, SendMode::SEND_MODE_QUEUE);

    let a = &running("claude", "改首页配色", "say 开工了\nsleep 6s\nsay 配色改好了", SteerSupport::STEER_SUPPORT_YES);
    keep("running", a);
    twice(a, "say 移动端也改好了", queue, "QUEUED say 移动端也改好了");
    twice(a, "say 收到，按钮用深蓝", steer, "QUEUED say 移动端也改好了");
    // As apps from before the choice send it: into the turn, where the agent takes it.
    send(a, "say 链接也是", SendMode::SEND_MODE_UNSPECIFIED);
    keep("queued", a);
    let s = idle(a);
    sent(a, "1 STEERED say 收到，按钮用深蓝 | 1 STEERED say 链接也是 | 2 QUEUED say 移动端也改好了");
    if s.result != "移动端也改好了" || !waiting(&s).is_empty() || s.steer != SteerSupport::STEER_SUPPORT_UNSPECIFIED
    {
        fatal!(t, "done: {:?}, waiting {:?}, steer {:?}", s.result, waiting(&s), s.steer);
    }
    keep("done", a);

    let refuses = "refuse-steer\nsay 开工了\nsleep 3s\nsay 审完了";
    let b = &running("claude", "代码审查", refuses, SteerSupport::STEER_SUPPORT_YES);
    twice(b, "say 顺带看测试", steer, "STEER_FAILED say 顺带看测试");
    keep("failed", b);
    idle(b);
    sent(b, "2 STEER_FAILED say 顺带看测试");
    keep("failedDone", b);

    let cannot = SteerSupport::STEER_SUPPORT_AGENT_CANNOT;
    let c = &running("gemini", "整理文档", "say 开工了\nsleep 6s\nsay 整理完了", cannot);
    let got = waiting(&send(c, "say 目录也更新", queue));
    if got != "QUEUED say 目录也更新" {
        fatal!(t, "waiting: {got:?}");
    }
    keep("cannot", c);
    idle(c);
    sent(c, "2 QUEUED say 目录也更新");

    let queued = json!(["cmid say 移动端也改好了"]);
    let first = |key: &str| &doc[key]["queuedMessages"][0];
    let steered = |e: &Value| e["userMessage"]["route"] == "MESSAGE_ROUTE_STEERED";
    for (what, ok) in [
        ("running", doc["running"]["steer"] == "STEER_SUPPORT_YES"),
        ("queued", first("queued")["clientMessageIds"] == queued && first("queued")["route"] == "MESSAGE_ROUTE_QUEUED"),
        ("queuedEvents", list(&doc["queuedEvents"]).iter().any(steered)),
        ("failed", first("failed")["route"] == "MESSAGE_ROUTE_STEER_FAILED"),
        ("cannot", doc["cannot"]["steer"] == "STEER_SUPPORT_AGENT_CANNOT"),
    ] {
        if !ok {
            fatal!(t, "what the app reads in {what}: {}", doc[what]);
        }
    }
    record(t, "AIDE_ANDROID_STEER_RECORD", &doc);
}
