use std::time::SystemTime;

use aide_e2e::mcp::{OauthApp, mcp_address};
use aide_e2e::*;

/// 工单 #281 B, end to end with real binaries: an MCP agent that keeps its
/// connection open and subscribes to its own inbox is woken within moments,
/// with no polling: when the owner writes to it from the app (acceptance 1),
/// and when a session it started ends its turn (acceptance 2, the news
/// carrying the session's id, title and where its result is). With the
/// subscription gone (the push way cut), nothing is lost: message_list still
/// finds the message, and the subscription that opens again is told at once
/// of what waits (acceptance 4).
pub fn TestMCPPush281(t: &T) {
    let w = OwnerMac::fake(t);
    w.relay_args.lock().unwrap().push("--mcp".into());
    w.restart_relay();
    let mut app = OauthApp::new(t, &mcp_address(t, &w.app()), "Muse");
    let page = app.authorize();
    let page = app.connect(&page);
    let token = app.finish(&page).access;
    let session = app.session(&token);
    // As eventually, asking once a second: the gateway limits how often.
    let slowly = |within, what: &str, ok: &mut dyn FnMut() -> bool| {
        eventually(t, within, what, || {
            let done = ok();
            if !done {
                std::thread::sleep(secs(1));
            }
            done
        });
    };
    slowly(secs(40), "the agent among the contacts, with an inbox", &mut || {
        let d = session.call("message_contacts", Value::Null);
        let has = |key: &str, v: Value| d["contacts"].as_array().is_some_and(|l| l.iter().any(|c| c[key] == v));
        d["ok"] == true && has("kind", "mcp".into()) && !has("has_inbox", false.into())
    });
    let me = session.address();
    let push = || session.call("aide_status", Value::Null)["messages"]["push"].take();
    let uri = format!("aide://inbox/{me}");
    let st = push();
    if st["uri"] != uri.as_str() || st["subscribed"] == true {
        fatal!(t, "aide_status's push before subscribing: {st}");
    }
    let bell = session.subscribe(&uri);
    slowly(secs(10), "aide_status saying it is subscribed", &mut || push()["subscribed"] == true);

    let list = || {
        let d = session.call("message_list", Value::Null);
        if d["ok"] != true {
            fatal!(t, "message_list: {d}");
        }
        d["messages"].as_array().cloned().unwrap_or_default()
    };
    let text = |m: &Value| m["text"].as_str().unwrap_or_default().to_string();
    let ack = |l: &[Value]| {
        let ids: Vec<&Value> = l.iter().map(|m| &m["id"]).collect();
        let d = session.call("message_ack", json!({"message_id": ids}));
        if d["ok"] != true {
            fatal!(t, "message_ack: {d}");
        }
    };
    let rung = |n: usize| bell.rings().len() >= n;

    // 1. The owner writes to it from the app: pushed within moments.
    let mut room = mv1::Room::default();
    eventually(t, secs(30), "the agent's conversation", || {
        let req = lv1::OpenDirectRoomRequest { client_id: me.clone(), ..Default::default() };
        let opened = w.app().open_direct_room(req).ok().and_then(|r| r.room.into_option());
        opened.map(|r| room = r).is_some()
    });
    let post = |text: &str, key: &str| {
        let req = lv1::PostRoomMessageRequest {
            machine_id: room.host_machine_id.clone(),
            room_id: room.room_id.clone(),
            text: text.into(),
            idempotency_key: key.into(),
            ..Default::default()
        };
        w.app().post_room_message(req).or_fatal(t, "write to the agent");
    };
    let posted = SystemTime::now();
    post("今天的合并链跑完了吗", "k1");
    eventually(t, secs(10), "a push for the owner's message", || rung(1));
    let (ring, at) = bell.rings()[0].clone();
    let took = at.duration_since(posted).unwrap_or_default();
    t.log(format_args!("acceptance 1: the owner's message pushed to the agent {took:.0?} after it was posted"));
    if took > secs(5) {
        fatal!(t, "pushed {took:?} after the owner wrote, want seconds");
    }
    if ring["type"] != "aide.message"
        || ring["waiting"] != 1
        || !ring["text"].as_str().is_some_and(|x| !x.contains("合并链"))
    {
        fatal!(t, "the push says only that a message waits: {ring}");
    }
    let l = list();
    if l.len() != 1 || !text(&l[0]).contains("今天的合并链跑完了吗") {
        fatal!(t, "the owner's message: {l:?}");
    }
    ack(&l);

    // 2. A session it gave work to ends its turn: pushed within moments, the
    // news saying which session, its title and where the result is.
    let started = SystemTime::now();
    let d = session.call("session_start", json!({"project": "demo", "prompt": "say 合并链跑完了"}));
    if d["ok"] != true {
        fatal!(t, "session_start: {d}");
    }
    eventually(t, MINUTE, "a push for the session's news", || rung(2));
    let at = bell.rings()[1].1;
    let l = list();
    if l.len() != 1 || l[0]["news"]["kind"] != "turn_done" {
        fatal!(t, "the session's news: {l:?}");
    }
    let (news, said) = (&l[0]["news"], text(&l[0]));
    let id = news["session_id"].as_str().unwrap_or_default();
    if id.is_empty()
        || !said.contains(id)
        || !said.contains("Session title:")
        || !said.contains(&format!("aide session get {id}"))
    {
        fatal!(t, "the news must carry the session's id, title and where its result is: {said:?}");
    }
    let ended = news["ended_at"].as_str().and_then(|x| x.parse::<jiff::Timestamp>().ok());
    let ended = SystemTime::from(ended.or_fatal(t, format_args!("the news's ended_at: {news}")));
    let late = at.duration_since(ended).unwrap_or_default();
    t.log(format_args!(
        "acceptance 2: the turn ended {:.0?} after session_start; its news pushed {late:.0?} after the turn ended",
        ended.duration_since(started).unwrap_or_default()
    ));
    if late > secs(5) {
        fatal!(t, "news pushed {late:?} after the turn ended, want seconds");
    }
    ack(&l);

    // 4. The push way cut: nothing pushed, nothing lost; message_list finds
    // it, and a subscription opened again is told at once of what waits.
    bell.unsubscribe();
    slowly(secs(30), "aide_status saying it is not subscribed", &mut || push()["subscribed"] == false);
    let before = bell.rings().len();
    post("推送断开时这条也要到", "k2");
    let mut l = vec![];
    slowly(secs(30), "the message found by polling", &mut || {
        l = list();
        l.len() == 1 && text(&l[0]).contains("推送断开时这条也要到")
    });
    if bell.rings().len() != before {
        t.fatal("pushed with no subscription");
    }
    session.subscribe_again(&bell, &uri);
    eventually(t, secs(10), "what waits, told as the subscription opens again", || bell.rings().len() == before + 1);
    ack(&l);
}
