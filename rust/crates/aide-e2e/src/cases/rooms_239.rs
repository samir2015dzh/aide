use aide_e2e::*;
use mv1::RoomDeliveryState;

/// 工单 #239 R-02, R-03 E2E, through the owner daemon, its machine and a real
/// relay, as the app does it: a room with the machine's coding agent. The
/// owner's words go to it as they are: a #s_ in them naming no session fails
/// nothing and throws its session away. A second word while its turn is under
/// way (here: waiting on its question, which the owner answers in the
/// session) gets a turn of its own after it, and each answer in the room is
/// the answer to the word it answers; so does one that comes during the
/// owner's own turn in the session. A room's turn interrupted in the session
/// settles its word as not answered. A message the owner sends in the session
/// while a turn for the room is under way is not taken into it: the room gets
/// that turn's answer, and the owner's message a turn of its own after it.
pub fn TestRoomWakesE2E(t: &T) {
    let w = OwnerMac::fake(t);
    let app = w.app();
    w.wait_online();
    let member = mv1::CreateRoomMember { name: "Claude Code".into(), ..w.room_member("claude") };
    let key = member.bot_key.clone();
    let r = lv1::CreateRoomRequest { name: "修 bug".into(), members: vec![member], ..Default::default() };
    let r = app.create_room(r).or_fatal(t, "create the room");
    let (host, room_id) = (&r.host_machine_id, &r.room_id);
    // The owner's word to it; its message id.
    let post = |text: &str| {
        let req = lv1::PostRoomMessageRequest {
            machine_id: host.clone(),
            room_id: room_id.clone(),
            text: text.into(),
            mentions: vec![key.clone()],
            ..Default::default()
        };
        app.post_room_message(req).or_fatal(t, format_args!("post {text}")).message_id
    };
    // The agent's session in the room.
    let session_of = || {
        let req =
            lv1::ListRoomMessagesRequest { machine_id: host.clone(), room_id: room_id.clone(), ..Default::default() };
        let l = app.list_room_messages(req).or_fatal(t, "the room's messages");
        l.room.members.first().map(|m| m.session_id.clone()).unwrap_or_default()
    };
    // What the agent says of `what`, once it does, which must answer the
    // word `to`; and all the room's messages then.
    let answer = |what: &str, to: &str| {
        let mut msgs = vec![];
        let mut got = None;
        eventually(t, MINUTE, &format!("the agent's {what}"), || {
            msgs = app.room_messages(host, room_id).unwrap_or_default();
            got = msgs.iter().find(|m| m.from == key && m.text.contains(what)).cloned();
            got.is_some()
        });
        let got = got.unwrap();
        if got.in_reply_to != to {
            fatal!(t, "the answer {what} must answer {to}: {got:?}");
        }
        (got, msgs)
    };

    let m1 = post("say 一 #s_nosuchsession");
    let (got, _) = answer("一", &m1);
    if got.text.contains("没完成") {
        fatal!(t, "its answer to a word naming no session: {got:?}");
    }
    let sid = &session_of();
    if sid.is_empty() {
        fatal!(t, "no session for the coding agent");
    }
    let events = || {
        let req = lv1::ListSessionEventsRequest {
            session_id: sid.clone(),
            view: sv1::EventView::EVENT_VIEW_FULL.into(),
            limit: 100,
            ..Default::default()
        };
        app.list_session_events(req).unwrap_or_default().events
    };
    // The session's last question once it isn't `before`: its id, its item's.
    let question = |before: &str| {
        let mut q = (String::new(), String::new());
        eventually(t, MINUTE, "its question", || {
            let mut asked = events().into_iter().filter_map(|e| match e.kind {
                Some(EventKind::QuestionAsked(a)) => {
                    let q = &a.question;
                    let id = (!q.question_id.is_empty() && q.question_id != before).then(|| q.question_id.clone());
                    id.zip(q.items.first().map(|i| i.id.clone()))
                }
                _ => None,
            });
            q = asked.next_back().unwrap_or_default();
            !q.0.is_empty()
        });
        q
    };
    let say_yes = |(question_id, item_id): &(String, String)| {
        let yes = sv1::Answer { item_id: item_id.clone(), selected: vec!["是".into()], ..Default::default() };
        let req = lv1::AnswerQuestionRequest {
            session_id: sid.clone(),
            question_id: question_id.clone(),
            answers: vec![yes],
            ..Default::default()
        };
        app.answer_question(req).or_fatal(t, "AnswerQuestion");
    };
    let send = |text: &str| {
        let req = lv1::SendMessageRequest { session_id: sid.clone(), text: text.into(), ..Default::default() };
        app.send_message(req).or_fatal(t, "SendMessage");
    };

    let m2 = post("ask 确认|要继续吗|是,否");
    let first = question("");
    let m3 = post("say 三");
    say_yes(&first);
    answer("answer: 是", &m2);
    let (_, msgs) = answer("三", &m3);
    let now = session_of();
    if now != *sid {
        fatal!(t, "the coding agent's session {sid} became {now}");
    }
    let replied = RoomDeliveryState::ROOM_DELIVERY_STATE_REPLIED;
    if let Some(m) = msgs.iter().find(|m| m.from == "owner" && m.deliveries[0].state != replied) {
        fatal!(t, "{:?}: {:?}", m.text, m.deliveries[0]);
    }

    // The owner's own turn in the session (its question): the room's word
    // waits for it, and is answered on its own.
    send("ask 再确认|还继续吗|是,否");
    let second = question(&first.0);
    let m4 = post("say 四");
    say_yes(&second);
    let (_, msgs) = answer("四", &m4);
    if msgs.iter().filter(|m| m.from == key && m.text.contains("answer:")).count() != 1 {
        fatal!(t, "the owner's own turn put in the room: {msgs:?}");
    }

    // A turn for the room stopped in the session: its word is settled, not
    // left taken.
    let m5 = post("sleep 60s");
    eventually(t, MINUTE, "its turn under way", || {
        app.session(sid).is_some_and(|s| s.status == sv1::SessionStatus::SESSION_STATUS_RUNNING)
    });
    let stop = lv1::InterruptSessionRequest { session_id: sid.clone(), ..Default::default() };
    app.interrupt_session(stop).or_fatal(t, "InterruptSession");
    eventually(t, MINUTE, "the interrupted word settled", || {
        let l = app.room_messages(host, room_id).unwrap_or_default();
        l.iter().find(|m| m.message_id == m5).is_some_and(|m| {
            let d = &m.deliveries[0];
            d.state == RoomDeliveryState::ROOM_DELIVERY_STATE_FAILED && d.reason.contains("打断")
        })
    });

    // The owner's own message in the session during a turn for the room
    // (工单 #239, section 7.2).
    let m6 = post("say 开始六\nsleep 3s\nsay 房间回答六");
    eventually(t, MINUTE, "the room's turn under way", || {
        events().iter().any(|e| matches!(&e.kind, Some(EventKind::AgentMessage(m)) if m.text == "开始六"))
    });
    send("say 所有者六");
    let (got, _) = answer("房间回答六", &m6);
    if got.text.contains("所有者") {
        fatal!(t, "the room's answer: {got:?}");
    }
    eventually(t, MINUTE, "the owner's message's own turn", || {
        events().iter().any(|e| matches!(&e.kind, Some(EventKind::TurnCompleted(c)) if c.result == "所有者六"))
    });
    let (_, msgs) = answer("房间回答六", &m6);
    if let Some(m) = msgs.iter().find(|m| m.text.contains("所有者六")) {
        fatal!(t, "the owner's message put in the room: {m:?}");
    }
}
