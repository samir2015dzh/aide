use std::io::Write;
use std::time::{Duration, Instant};

use aide_e2e::dsh::{DshHost, bridge_file, dsh_home, new_dsh_log, repo_file};
use aide_e2e::*;
use aide_machine::dshbridge::{Bridge, BridgeErr, Image, Model, Selections, dial_bridge};
use base64::Engine;

/// The bridge plugin as DSH Desktop runs it (apps/dsh-bridge, loaded by Node
/// with DSH's services faked) and aided's client of it speak the same
/// protocol: hello, state, a prompt in queue mode under Aide's request id,
/// cancel, a DSH that never takes a message failing as a timeout, and the
/// rendezvous gone when DSH disposes the plugin (the token's refusal is in
/// the plugin's own tests). On Windows the endpoint is a named pipe.
pub fn TestDSHBridgePlugin(t: &T) {
    let home = dsh_home(t);
    let entry = repo_file(&["apps", "dsh-bridge", "src", "index.ts"]);
    let began = Instant::now();
    // Readiness comes in two steps, each with its own signal:
    //  1. Node runs: the Host script's first line, {"node": version}, written
    //     before it loads anything. How long that takes is the computer's,
    //     not the plugin's: a fresh Windows runner scans the first node.exe
    //     it starts before it runs, which once took longer than the 15 s this
    //     test allowed for everything (windows-e2e, 2026-11-19). So it may
    //     take up to 2 minutes while Node is alive; Node ending fails at
    //     once, with what it printed.
    //  2. The plugin is ready: {"ready": true}, once DSH's apply() returned:
    //     the plugin loaded (its TypeScript stripped by Node) and its
    //     rendezvous is up. That is the plugin's own work: 15 s, as before.
    let (host, hello) = DshHost::launch(t, "dsh-bridge-host.mjs", &home, "", &entry);
    let node_started = began.elapsed();
    let next = |what: &str| -> Value {
        let Some(line) = host.talk.line(secs(15)) else {
            let ended = host.talk.proc.ended();
            fatal!(t, "no {what} from the plugin after {:?}; the Host's exit code is {ended:?}", began.elapsed());
        };
        serde_json::from_str(&line).or_fatal(t, line)
    };
    // The next line, which must say want under key.
    let asked = |what: &str, key: &str, want: Value| {
        let m = next(what);
        if m[key] != want {
            fatal!(t, "DSH was asked {m}, want {key}: {want}");
        }
    };
    // Where DSH has a tool registry, the plugin registers the tool a
    // taken-over session answers with, as it starts.
    asked("tool registered", "registered", "aide_message_send".into());
    asked("start", "ready", true.into());
    let ready = began.elapsed() - node_started;
    let timing =
        format!("node {} started in {node_started:.0?}; the plugin was ready {ready:.0?} later", hello["node"]);
    t.log(&timing);
    // In CI, also where a passing run shows it (the job's summary).
    if let Some(f) = env("GITHUB_STEP_SUMMARY")
        && let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(f)
    {
        let _ = writeln!(f, "TestDSHBridgePlugin: {timing}\n");
    }

    let end = Instant::now() + secs(30);
    let left = || end.saturating_duration_since(Instant::now());
    let mut dialed = None;
    eventually(t, secs(10), "the plugin answers", || {
        dialed = block(dial_bridge(&home, left())).ok();
        dialed.is_some()
    });
    let mut b = dialed.unwrap();
    if b.hello.protocol != 1 || b.hello.version.is_empty() || !b.hello.services.agents {
        fatal!(t, "hello: {:?}", b.hello);
    }
    for feature in ["options", "selections", "attach", "archive"] {
        if !b.hello.has(feature) {
            fatal!(t, "no {feature} among its features: {:?}", b.hello.features);
        }
    }
    let live = block(b.state(left(), "s_live")).or_fatal(t, "state");
    if live != (true, "running".into()) {
        fatal!(t, "state: {live:?}");
    }
    let cold = block(b.state(left(), "s_cold")).or_fatal(t, "state");
    if cold.0 {
        fatal!(t, "state of a session the Host doesn't run: {cold:?}");
    }
    let as_it_is = Selections::default();
    let prompt = |b: &mut Bridge, within: Duration, session, id, text, sel: &Selections, images: &[Image]| {
        block(b.prompt(within, session, id, text, sel, images, false)).map(drop)
    };
    let refused = |what: &str, r: Result<(), BridgeErr>, code: Option<&str>| match r {
        Err(BridgeErr::Refused { code: c, .. }) if code.is_none_or(|code| c == code) => {}
        r => fatal!(t, "{what}: {r:?}, want it refused, code {code:?}"),
    };
    prompt(&mut b, left(), "s_cold", "aide-01h", "继续，按计划", &as_it_is, &[]).or_fatal(t, "prompt");
    let m = next("prompt");
    let p = &m["prompt"];
    if p["sessionId"] != "s_cold"
        || p["requestId"] != "aide-01h"
        || p["mode"] != "queue"
        || m["signal"] != true
        || !list(&p["content"]).iter().any(|c| c["text"] == "继续，按计划")
    {
        fatal!(t, "DSH was asked {m}");
    }
    // A message's pictures (工单 #315): the plugin reads them where Aide saved
    // them, and DSH gets them after the text; one that is gone goes nowhere.
    let shot = |name: &str| [Image { path: join(&[&home, name]), media_type: "image/png".into() }];
    write(t, &shot("截图 1.png")[0].path, "a picture");
    prompt(&mut b, left(), "s_cold", "aide-img", "看图", &as_it_is, &shot("截图 1.png")).or_fatal(t, "a picture");
    let p = next("prompt with a picture");
    let data = base64::prelude::BASE64_STANDARD.encode("a picture");
    let want = json!([{"type": "text", "text": "看图"}, {"type": "image", "mediaType": "image/png", "data": data}]);
    if p["prompt"]["content"] != want {
        fatal!(t, "DSH was asked {p}");
    }
    let r = prompt(&mut b, left(), "s_cold", "aide-img2", "看图", &as_it_is, &shot("截图 1.pngx"));
    refused("a picture that is gone", r, None);

    // The session's options, then a message that sets its model and permission preset first,
    // as DSH's own pickers do; only what changes is set.
    let o = block(b.options(left(), "s_live")).or_fatal(t, "options");
    if o.models.len() != 2
        || o.models[0].model != "deepseek-v4"
        || o.models[0].efforts != ["low", "high"]
        || o.permissions.len() != 2
        || o.current.permission != "ask"
        || o.current.model.as_ref().is_none_or(|m| m.model != "deepseek-v4-flash")
    {
        fatal!(t, "options: {o:?}");
    }
    let model = |model: &str, effort: &str| {
        Some(Model { provider: "deepseek".into(), model: model.into(), effort: effort.into() })
    };
    let sel = Selections { model: model("deepseek-v4", "high"), permission: "auto".into() };
    let prompted = |id: &str| {
        let m = next("prompt");
        if m["prompt"]["requestId"] != id {
            fatal!(t, "DSH was asked {m}, want the prompt {id}");
        }
        asked("flush", "flush", true.into());
    };
    prompt(&mut b, left(), "s_live", "aide-sel", "换个模型接着做", &sel, &[]).or_fatal(t, "another model");
    asked(
        "selectModel",
        "selectModel",
        json!({"model": "deepseek-v4", "provider": "deepseek", "reasoningEffort": "high", "sessionId": "s_live"}),
    );
    asked("permission", "command", "/permission auto".into());
    prompted("aide-sel");
    prompt(&mut b, left(), "s_live", "aide-sel2", "同样的设置", &sel, &[]).or_fatal(t, "nothing to change now");
    prompted("aide-sel2");
    let not_offered = Selections { model: model("gpt", ""), ..Default::default() };
    let r = prompt(&mut b, left(), "s_live", "aide-bad", "x", &not_offered, &[]);
    refused("a model DSH doesn't offer", r, None);

    if !block(b.cancel(left(), "s_live")).or_fatal(t, "cancel") {
        fatal!(t, "nothing cancelled");
    }
    let m = next("cancel");
    if m["cancel"] != "s_live" || m["reason"] != json!({"kind": "user"}) {
        fatal!(t, "DSH was asked {m}");
    }
    if block(b.cancel(left(), "s_cold")).or_fatal(t, "cancel") {
        fatal!(t, "cancelled a session the Host doesn't run");
    }
    refused("an empty message", prompt(&mut b, left(), "s_live", "aide-02", "  ", &as_it_is, &[]), Some("bad-request"));
    // The plugin gives up on DSH after 20 s and says so.
    let r = prompt(&mut b, left().min(secs(25)), "s_live", "aide-03", "hang", &as_it_is, &[]);
    refused("a DSH that never takes it", r, Some("timeout"));

    // A session another DSH process wrote (Aide's `dsh --profile acp`) goes
    // in DSH Desktop's sidebar (工单 #279): in a workspace made for its
    // folder, under Aide's title.
    // One DSH has not written yet, or whose folder is gone, is refused so.
    let title = "demo · Aide";
    new_dsh_log(t, &home, "s-aide", &join(&[&home, "wt", "s-aide"]));
    let at = block(b.attach(left(), "s-aide", title)).or_fatal(t, "attach");
    if !at.created || !at.added || at.title != title {
        fatal!(t, "attach: {at:?}");
    }
    let placed = json!({"sessionId": "s-aide", "path": at.path, "title": title});
    asked("session in a workspace", "workspaceAttached", placed);
    let again = block(b.attach(left(), "s-aide", title)).or_fatal(t, "attach again");
    if again.added || again.created || again.workspace_id != at.workspace_id {
        fatal!(t, "attach again: {again:?}");
    }
    next("session in a workspace again");
    let r = block(b.attach(left(), "s-unwritten", "")).map(drop);
    refused("a session DSH has not written", r, Some("not-found"));
    let gone = join(&[&home, "wt", "s-removed"]);
    new_dsh_log(t, &home, "s-removed", &gone);
    std::fs::remove_dir_all(&gone).or_fatal(t, &gone);
    let r = block(b.attach(left(), "s-removed", "")).map(drop);
    refused("a session whose folder is gone", r, Some("gone"));

    // Archived in Aide, archived in DSH Desktop's sidebar (工单 #67) by DSH's
    // own workspace registry, never stopping work: once, then back; a session
    // DSH does not know, or one at work here, is refused so.
    let mut archive = |id, on| block(b.archive(left(), id, on));
    archive("s-aide", true).or_fatal(t, "archive");
    asked("session archived", "archived", json!({"sessionId": "s-aide", "stopActivity": false}));
    archive("s-aide", true).or_fatal(t, "archive again");
    archive("s-aide", false).or_fatal(t, "unarchive");
    // Archived twice, it would say so first.
    asked("session unarchived", "unarchived", json!({"sessionId": "s-aide"}));
    refused("archiving a session DSH does not know", archive("s-unwritten", true), Some("not-found"));
    refused("archiving a session at work", archive("s_live", true), Some("busy"));

    // Disposed with DSH: the rendezvous goes, and nothing answers.
    host.stop();
    while next("disposal")["disposed"] != true {}
    if exists(&bridge_file(&home)) {
        fatal!(t, "bridge.json is there after disposal");
    }
    let r = block(dial_bridge(&home, secs(5))).map(drop);
    if r != Err(BridgeErr::NotInstalled) {
        fatal!(t, "after disposal: {r:?}");
    }
}
