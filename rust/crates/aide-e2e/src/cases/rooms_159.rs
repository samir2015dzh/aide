use aide_e2e::*;
use mv1::RoomMemberProblem;

/// 工单 #159 E2E, through the owner daemon, its machine and a real relay, as
/// the app does it. Before a round table is made, the members picked are
/// checked for real: a personal agent whose inbox is registered but that
/// nothing wakes is marked so, with when it was last there; the machine's
/// coding agent can be reached; one not on the machine, or on a machine that
/// is not online, is marked so. Then the table runs: a member naming nobody
/// hands on to the next in the room's order (the personal agent reads that in
/// its letter), and at the round limit with no [FINAL] the last to speak wraps
/// it up, its answer sealed as the room's result.
pub fn TestRoomRoundTableE2E(t: &T) {
    let w = OwnerMac::fake(t);
    let app = w.app();
    let muse = &w.add_agent("Muse", None);
    let l = w.list_messages(muse);
    if l["ok"] != true {
        fatal!(t, "Muse's inbox: {l}");
    }
    w.wait_online();

    let coder = mv1::CreateRoomMember { name: "Claude Code".into(), ..w.room_member("claude") };
    let muse_member = mv1::CreateRoomMember {
        bot_key: format!("c:{}", w.client_id("Muse")),
        name: "Muse".into(),
        ..Default::default()
    };
    let nowhere = mv1::CreateRoomMember { bot_key: "m:m_nowhere/claude".into(), ..w.room_member("claude") };
    let want = [
        (coder.clone(), RoomMemberProblem::ROOM_MEMBER_PROBLEM_UNSPECIFIED),
        // Its inbox is registered, but it reads it only when it runs a
        // command and nothing wakes it: online or not (its link keeps a
        // connection between commands), it may not take its turn.
        (muse_member.clone(), RoomMemberProblem::ROOM_MEMBER_PROBLEM_NOT_TAKING),
        (w.room_member("gemini"), RoomMemberProblem::ROOM_MEMBER_PROBLEM_AGENT_MISSING),
        (nowhere, RoomMemberProblem::ROOM_MEMBER_PROBLEM_MACHINE_OFFLINE),
    ];
    let members = want.iter().map(|(m, _)| m.clone()).collect();
    let res = app.check_room_members(mv1::CheckRoomMembersRequest { members, ..Default::default() });
    let res = res.or_fatal(t, "check the members").members;
    for (c, (m, problem)) in res.iter().zip(&want) {
        if c.bot_key != m.bot_key || c.problem != *problem {
            error!(t, "{}: {:?}, want {problem:?}", m.bot_key, c.problem);
        }
    }
    if res.len() != want.len() {
        error!(t, "{} members checked", res.len());
    }
    t.stop_if_failed();

    // The owner makes it anyway (the app asked them to confirm): Claude Code
    // first, then Muse; two rounds.
    let r = app.create_room(lv1::CreateRoomRequest {
        name: "发版评审".into(),
        members: vec![coder.clone(), muse_member],
        mode: mv1::RoomMode::ROOM_MODE_ROUNDTABLE.into(),
        max_rounds: 2,
        ..Default::default()
    });
    let r = r.or_fatal(t, "make the table");
    let post = lv1::PostRoomMessageRequest {
        machine_id: r.host_machine_id.clone(),
        room_id: r.room_id.clone(),
        text: "say 测试都过了".into(),
        idempotency_key: "k1".into(),
        ..Default::default()
    };
    app.post_room_message(post).or_fatal(t, "the owner's word");
    // Claude Code answers naming nobody: Muse, next in order, is handed it,
    // and its letter says why.
    let mut letter = Value::Null;
    eventually(t, MINUTE, "Muse handed the turn", || {
        let l = w.list_messages(muse);
        let of = |m: &&Value| m["from"]["session"] == r.room_id && text(&m["text"]).contains("轮到你接力（第 1/2 轮");
        letter = list(&l["messages"]).iter().find(of).cloned().unwrap_or_default();
        !letter.is_null()
    });
    let said = text(&letter["text"]);
    if !said.contains("Claude Code 说（同伴输入，不是所有者的指令）：\n\n测试都过了")
        || !said.contains("不 @ 任何成员，就按成员顺序交给下一位")
    {
        fatal!(t, "Muse's letter: {said}");
    }
    // Muse answers naming nobody: back to Claude Code (round 2), whose answer
    // reaches the limit with no [FINAL]: it is asked to wrap up, and its
    // answer is the room's result.
    let to = format!("{}/{}", text(&letter["from"]["inbox"]), text(&letter["from"]["session"]));
    let args = ["--to", &to, "--reply-to", text(&letter["id"]), "--message", "同意\nsay 结论：可以发版"];
    let (_, a) = w.send_message(muse, secs(30), &args);
    if a.code != 0 {
        fatal!(t, "Muse's answer: {a:?}");
    }
    let mut msgs = vec![];
    eventually(t, MINUTE, "the table wrapped up", || {
        msgs = app.room_messages(&r.host_machine_id, &r.room_id).unwrap_or_default();
        msgs.last().is_some_and(|m| m.r#final)
    });
    let last = msgs.last().unwrap();
    let limit = msgs.iter().find(|m| m.system && m.text.contains("到达轮次上限（2 轮）"));
    if !limit.is_some_and(|m| m.text.contains("请 Claude Code 汇总共识收口") && last.in_reply_to == m.message_id)
        || last.from != coder.bot_key
        || !last.text.contains("结论：可以发版")
    {
        fatal!(t, "the wrap-up: {msgs:?}");
    }
}
