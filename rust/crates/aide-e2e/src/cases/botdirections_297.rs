use aide_e2e::*;

/// 工单 #297 条目 13: the owner's bot directions hold where a message arrives
/// too. One sent while its direction was on, still waiting when the owner
/// turns it off, is refused, not handed to the agent; and a new one is
/// refused before it goes.
pub fn TestBotDirectionsHoldWhereMessagesArrive(t: &T) {
    let w = OwnerMac::fake(t);
    let helper = &w.add_agent("helper", None);
    let send = |message: &str| w.send_message(&w.cli_env, secs(30), &["--to", "helper", "--message", message]);
    let mut d = Value::Null;
    slowly(t, secs(30), "helper reachable", || {
        d = send("sent while allowed").0;
        d["ok"] == true
    });
    let l = w.list_messages(helper);
    let m = &l["messages"][0];
    if list(&l["messages"]).len() != 1 || m["id"] != d["message"]["id"] {
        fatal!(t, "helper's inbox while allowed: {l}");
    }

    let direction = iv1::BotDirection {
        from_bot_key: format!("c:{}", text(&m["from"]["inbox"])),
        to_bot_key: format!("c:{}", text(&d["message"]["to"])),
        ..Default::default()
    };
    let req = lv1::SetBotDirectionsRequest { disable: vec![direction], ..Default::default() };
    w.app().set_bot_directions(req).or_fatal(t, "turn the direction off");
    let l = w.list_messages(helper);
    if !list(&l["messages"]).is_empty() {
        fatal!(t, "a message of a direction turned off, handed to the agent: {l}");
    }
    let (d, r) = send("sent while off");
    if d["ok"] == true || d["error"]["kind"] != "direction_disabled" {
        fatal!(t, "sent while its direction is off: {r:?}");
    }
}
