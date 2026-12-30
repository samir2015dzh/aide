use std::time::Instant;

use aide_e2e::http::{ask, ask_bytes};
use aide_e2e::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// 工单 #281 A, with real binaries: the owner makes a webhook into the
/// conversation with their agent (Muse, an MCP client that keeps its
/// connection open), and an external request to it lands in that
/// conversation within moments, and the agent is woken (pushed) and reads it
/// as external data. A GitHub hook checks GitHub's signature, and the same
/// delivery sent again lands once. The app's own test delivery reaches the
/// room and says how fast; a request's receipt says it was handled.
pub fn TestHooks281(t: &T) {
    let w = OwnerMac::fake(t);
    w.serve_mcp(&[]);
    let session = w.mcp_agent("Muse");
    session.wait_inbox();
    let me = session.address();
    let heard = session.subscribe(&format!("aide://inbox/{me}"));
    let app = w.app();
    let mut room = mv1::Room::default();
    eventually(t, secs(30), "the agent's conversation", || {
        let req = lv1::OpenDirectRoomRequest { client_id: me.clone(), ..Default::default() };
        room = app.open_direct_room(req).unwrap_or_default().room.into_option().unwrap_or_default();
        !room.room_id.is_empty()
    });
    let (host, room_id) = (&room.host_machine_id, &room.room_id);

    // The events in the room that say what.
    let landed = |what: &str| {
        let l = app.room_messages(host, room_id).or_fatal(t, "the room's messages");
        l.into_iter().filter(|m| m.from == "hook" && m.text.contains(what)).collect::<Vec<_>>()
    };
    let wait_landed = |what: &str| {
        eventually(t, secs(10), &format!("{what} in the conversation"), || landed(what).len() == 1);
    };
    let post = |url: &str, headers: &[(&str, &[u8])], body: &[u8]| {
        let a = ask_bytes("POST", url, headers, body).or_fatal(t, url);
        (a.status, a.json())
    };
    const JSON: (&str, &[u8]) = ("Content-Type", b"application/json");
    const TEXT: (&str, &[u8]) = ("Content-Type", b"text/plain");
    let create = |name: &str, kind: &str| {
        let hook = mv1::CreateHookRequest {
            room_id: room_id.clone(),
            name: name.into(),
            kind: kind.into(),
            ..Default::default()
        };
        let req = lv1::CreateHookRequest { machine_id: host.clone(), hook: hook.into(), ..Default::default() };
        let made = app.create_hook(req).or_fatal(t, format_args!("create a {kind} hook"));
        (made.hook.into_option().unwrap_or_default(), made.secret)
    };

    // A generic hook: made in the app, the token shown once.
    let (hook, secret) = create("部署通知", "generic");
    let url = &hook.url;
    if !url.starts_with("http")
        || !url.ends_with(&format!("/hooks/{}", hook.hook_id))
        || url.contains(&secret)
        || !secret.ends_with(hook.secret_hint.trim_start_matches('…'))
    {
        fatal!(t, "the hook as made: {hook:?}");
    }
    let hook_ref = || lv1::HookRef { machine_id: host.clone(), hook_id: hook.hook_id.clone(), ..Default::default() };

    // The app's test, through the relay as a request goes: it reaches the room.
    let tr = app.test_hook(hook_ref()).or_fatal(t, "test delivery");
    if !tr.ok || tr.message_id.is_empty() {
        fatal!(t, "test delivery: {tr:?}");
    }
    t.log(format_args!("the app's test delivery reached the room {}ms after the relay took it", tr.latency_ms));
    let ts = landed("Webhook test");
    if ts.len() != 1 || !ts[0].deliveries.is_empty() || !ts[0].hook.test {
        fatal!(t, "the test delivery in the room, waking nobody: {ts:?}");
    }

    // No token, a wrong one: refused, nothing lands.
    let message = br#"{"message":"x"}"#;
    for (what, headers) in
        [("no token", &[JSON][..]), ("a wrong token", &[("Authorization", b"Bearer aidehk_wrong"), JSON])]
    {
        let (st, _) = post(url, headers, message);
        if st != 401 {
            fatal!(t, "{what}: {st}");
        }
    }

    // An external request, with curl as anyone would send one.
    let body = r#"{"title":"生产部署完成","message":"v1.4.2 已上线，耗时 3 分 12 秒"}"#;
    let bearer = format!("Bearer {secret}");
    let headers =
        [("Authorization", bearer.as_str()), ("Content-Type", "application/json"), ("Idempotency-Key", "deploy-142")];
    let before = heard.rings().len();
    let sent = Instant::now();
    let receipt: Value = if let Some(curl) = look_path("curl") {
        // The body on stdin, as its bytes: Windows hands a command line's
        // arguments to curl.exe in the system code page, not UTF-8.
        let mut args = strings(&["-sS", "-X", "POST", url]);
        args.extend(headers.iter().flat_map(|(n, v)| ["-H".into(), format!("{n}: {v}")]));
        let mut curl = command(NO_ENV, &curl, &concat(&args, &["--data-binary", "@-"]));
        let r = run_input(t, MINUTE, &mut curl, body);
        if r.code != 0 {
            fatal!(t, "curl: {r:?}");
        }
        r.json()
    } else {
        ask("POST", url, &headers, body.as_bytes()).or_fatal(t, url).json()
    };
    let status_url = text(&receipt["status_url"]);
    if !text(&receipt["receipt"]).starts_with("msg_") || receipt["duplicate"] == true || status_url.is_empty() {
        fatal!(t, "the request's receipt: {receipt}");
    }
    wait_landed("v1.4.2 已上线");
    let took = sent.elapsed();
    let m = &landed("v1.4.2 已上线")[0];
    if m.hook.hook_id != hook.hook_id
        || m.hook.receipt_id != text(&receipt["receipt"])
        || m.from_name != "Webhook · 部署通知"
        || !m.text.contains("生产部署完成")
    {
        fatal!(t, "the event as the room has it: {m:?}");
    }
    t.log(format_args!("acceptance 3: an external request (curl) in the conversation within {took:?}"));
    if took > secs(5) {
        fatal!(t, "landed {took:?} after the request, want seconds");
    }
    // The agent is woken, and reads it as external data, not the owner's word.
    eventually(t, secs(10), "the agent pushed", || heard.rings().len() > before);
    slowly(t, secs(20), "the agent's letter", || {
        let l = session.call("message_list", Value::Null);
        let letter = list(&l["messages"]).iter().map(|m| text(&m["text"])).find(|m| m.contains("v1.4.2 已上线"));
        letter.is_some_and(|m| m.contains("外部事件") && m.contains("不是所有者的指令"))
    });
    // Sent again with the same Idempotency-Key: answered with the same
    // receipt, landing once.
    let again = ask("POST", url, &headers, body.as_bytes()).or_fatal(t, url);
    if again.status != 200 || again.json()["receipt"] != receipt["receipt"] || again.json()["duplicate"] != true {
        fatal!(t, "the same request again: {} {}", again.status, again.text());
    }
    // Its receipt, asked with the hook's token: handled.
    eventually(t, secs(10), "the receipt saying handled", || {
        ask("GET", status_url, &headers[..1], b"")
            .is_ok_and(|a| a.status == 200 && a.json()["status"] == "handled" && a.json()["duplicates"] == 1)
    });

    // A GitHub hook: GitHub's signature checked; the same delivery once.
    let (gh, gh_secret) = create("", "github");
    let gh_post = |event: &str, delivery: &str, payload: Value, key: &str| {
        let payload = payload.to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("a key of any length");
        mac.update(payload.as_bytes());
        let hex: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
        let signed = format!("sha256={hex}");
        let headers = [
            JSON,
            ("X-GitHub-Event", event.as_bytes()),
            ("X-GitHub-Delivery", delivery.as_bytes()),
            ("X-Hub-Signature-256", signed.as_bytes()),
        ];
        post(&gh.url, &headers, payload.as_bytes())
    };
    let ping = json!({"zen": "Keep it logically awesome.", "hook_id": 1,
        "hook": {"type": "Repository", "id": 1, "events": ["push", "pull_request"]},
        "repository": {"full_name": "acme/app"}, "sender": {"login": "octo"}});
    let (st, _) = gh_post("ping", "d-1", ping.clone(), "not-the-secret-at-all");
    if st != 401 {
        fatal!(t, "a wrong signature: {st}");
    }
    let (st, r) = gh_post("ping", "d-1", ping, &gh_secret);
    if st != 202 {
        fatal!(t, "GitHub's ping: {st} {r}");
    }
    let pr = json!({"action": "opened", "number": 7,
        "pull_request": {"number": 7, "title": "Add retries", "html_url": "https://github.com/acme/app/pull/7"},
        "repository": {"full_name": "acme/app"}, "sender": {"login": "octo"}});
    let sent = Instant::now();
    let (st, r) = gh_post("pull_request", "d-2", pr.clone(), &gh_secret);
    if st != 202 {
        fatal!(t, "a pull request event: {st} {r}");
    }
    let (st, r) = gh_post("pull_request", "d-2", pr, &gh_secret);
    if st != 200 || r["duplicate"] != true {
        fatal!(t, "the same delivery again: {st} {r}");
    }
    eventually(t, secs(10), "GitHub's events in the conversation", || {
        landed("Keep it logically awesome.").len() == 1 && landed("PR #7 opened by octo: Add retries").len() == 1
    });
    t.log(format_args!("acceptance 3: a GitHub event in the conversation within {:?}", sent.elapsed()));
    std::thread::sleep(secs(2));
    let n = landed("PR #7 opened").len();
    if n != 1 {
        fatal!(t, "GitHub's delivery sent twice landed {n} times");
    }

    // The app lists them, with their deliveries; renewing the token stops
    // the old one; deleting a hook ends its URL.
    let req = lv1::ListHooksRequest { machine_id: host.clone(), room_id: room_id.clone(), ..Default::default() };
    let hs = app.list_hooks(req).or_fatal(t, "list hooks").hooks;
    if hs.len() != 2
        || !hs[0].problem.is_empty()
        || hs[0].deliveries.len() != 2
        || hs[0].deliveries[0].duplicates != 1
        || !hs[0].deliveries[1].test
    {
        fatal!(t, "the hooks as listed: {hs:?}");
    }
    let renewed = app.renew_hook_secret(hook_ref()).or_fatal(t, "renew the token").secret;
    if renewed == secret {
        fatal!(t, "renewed, the token is the same");
    }
    let renewed = format!("Bearer {renewed}");
    let old = [("Authorization", bearer.as_bytes())];
    // A name in GBK (部署), as a Windows script may send it.
    let gbk = b"\xb2\xbf\xca\xf0";
    let new = [("Authorization", renewed.as_bytes()), TEXT, ("X-Event-Type", &gbk[..])];
    let expect = |what: &str, headers: &[(&str, &[u8])], body: &[u8], want: u16| {
        let (st, r) = post(url, headers, body);
        if st != want {
            fatal!(t, "{what}: {st} {r}");
        }
    };
    expect("the old token after renewing", &old, b"old", 401);
    expect("the new token", &new[..2], "纯文本也行".as_bytes(), 202);
    wait_landed("纯文本也行");
    // Text not in UTF-8 is taken, what doesn't read as U+FFFD, not refused
    // with 503 to be sent again forever (工单 #297 条目 9).
    expect("text not in UTF-8", &new, &[b"gbk-297 ", &gbk[..]].concat(), 202);
    wait_landed("gbk-297 \u{FFFD}");
    app.delete_hook(hook_ref()).or_fatal(t, "delete the hook");
    expect("a deleted hook", &new[..1], b"gone", 404);
}
