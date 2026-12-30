use aide_e2e::*;

/// 工单 #277: the 点检 #18 case, real aided, relay and CLI. An agent starts a
/// session under a name; the session leaves work running in the background,
/// says its work goes on, and ends its turn. The receipt reaches the agent's
/// inbox under that name, of a kind of its own ("turn_unfinished", saying
/// why), and a list under no name says one waits for that name, instead of
/// nothing; session get keeps why the work is not done and that the receipt
/// was sent. The turn the session begins by itself as the work ends writes a
/// receipt of work done, and the session's unfinished goes.
pub fn TestUnfinishedTurnReceipt(t: &T) {
    let w = OwnerMac::fake(t);
    let (s, r) = w.start_session(
        secs(30),
        &[
            "--as",
            "muse",
            "--prompt",
            "say 采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。\nbackground 12s 采集端分支任务",
        ],
    );
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let listed = |args: &[&str]| {
        let (l, r) = w.messages(secs(30), args);
        if l["ok"] != true {
            fatal!(t, "message list {args:?}: {r:?}");
        }
        l
    };
    let muse = ["--as", "muse"];
    let ack = |m: &Value| _ = w.cli(secs(30), &["--as", "muse", "message", "ack", text(&m["id"])]);

    // Under no name: nothing for the agent itself, but one waits for "muse".
    let mut bare = Value::Null;
    eventually(t, MINUTE, "the receipt waiting for the name", || {
        bare = listed(&[]);
        list(&bare["elsewhere"]).len() == 1
    });
    let one = &bare["elsewhere"][0];
    if !list(&bare["messages"]).is_empty() || one["as"] != "muse" || one["waiting"] != 1 {
        fatal!(t, "under no name: {bare}");
    }
    let r = w.cli(secs(30), &["message", "list"]);
    if !r.stdout.contains(r#"1 more wait for your name "muse": list them with --as muse."#) {
        fatal!(t, "text view under no name: {}", r.stdout);
    }

    let l = listed(&muse);
    let (m, n) = (&l["messages"][0], &l["messages"][0]["news"]);
    if list(&l["messages"]).len() != 1
        || n["kind"] != "turn_unfinished"
        || n["session_id"] != **id
        || n["turn"] != 1
        || n["unfinished"].is_null()
    {
        fatal!(t, "the receipt under the name: {l}");
    }
    let why = list(&n["unfinished"]["reasons"]);
    if why.len() != 2
        || why[0]["kind"] != "background"
        || why[0]["detail"] != "采集端分支任务"
        || why[1]["kind"] != "says_unfinished"
        || !text(&why[1]["detail"]).contains("还在跑")
    {
        fatal!(t, "why: {why:?}");
    }
    if !text(&m["text"]).contains("ended, but its work is NOT finished") {
        fatal!(t, "text: {}", m["text"]);
    }

    // The session once the receipt of the turn says want. It is read before
    // it is acknowledged, when it can only be on its way or sent: once it is,
    // the machine makes it handled whenever it next asks the post office
    // (receiptack.go), at any moment (工单 #301).
    let receipt = |within, turn: u32, want: &str| {
        let mut g = Value::Null;
        eventually(t, within, &format!("the receipt of turn {turn} {want}"), || {
            g = w.get(id).all;
            let to = list(&g["receipt"]["recipients"]);
            g["receipt"]["turn"] == turn && to.len() == 1 && to[0]["state"] == want
        });
        g
    };
    let g = receipt(secs(10), 1, "sent");
    if g["unfinished"]["turn"] != 1 || list(&g["unfinished"]["reasons"]).len() != 2 {
        fatal!(t, "session get, unfinished: {g}");
    }
    let to = &g["receipt"]["recipients"][0];
    if g["receipt"]["kind"] != "turn_unfinished" || to["as"] != "muse" || !text(&to["inbox"]).starts_with("c_") {
        fatal!(t, "session get, receipt: {}", g["receipt"]);
    }
    ack(m);

    // The work ends: the session goes on by itself, and that turn is done.
    let mut l = Value::Null;
    eventually(t, MINUTE, "the woken turn's receipt", || {
        l = listed(&muse);
        list(&l["messages"]).len() == 1
    });
    let n = &l["messages"][0]["news"];
    if n["kind"] != "turn_done" || n["turn"] != 2 || !n["unfinished"].is_null() {
        fatal!(t, "the woken turn's receipt: {l}");
    }
    let done = |g: Value, when: &str| {
        if !g["unfinished"].is_null() || g["receipt"]["kind"] != "turn_done" {
            fatal!(t, "after {when}: {g}");
        }
    };
    done(receipt(secs(30), 2, "sent"), "the work ended");
    // Acknowledged, it ends handled, and stays the receipt of work done.
    ack(&l["messages"][0]);
    done(receipt(MINUTE, 2, "handled"), "it was acknowledged");
}
