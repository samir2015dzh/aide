//! DSH Desktop with Aide's bridge plugin (apps/dsh-bridge) running for a DSH
//! home, in the stand-in Host of testdata.

use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::machines::look_path;
use crate::program::{Talk, command, repo_root, talk};
use crate::testing::{OrFatal, T};
use crate::util::*;

pub struct DshHost {
    pub talk: Talk,
}

/// Where a home's bridge says where it listens.
pub fn bridge_dir(home: &str) -> String {
    join(&[home, "aide-bridge"])
}

/// The file there that does.
pub fn bridge_file(home: &str) -> String {
    join(&[&bridge_dir(home), "bridge.json"])
}

/// A file of the repository.
pub fn repo_file(path: &[&str]) -> String {
    let p = path.iter().fold(repo_root(), |d, p| d.join(p));
    p.into_os_string().into_string().expect("a path")
}

impl DshHost {
    /// Starts it, writing the prompts into log.
    #[track_caller]
    pub fn start(t: &T, home: &str, log: &str) -> DshHost {
        let plugin = repo_file(&["apps", "dsh-bridge", "src", "index.ts"]);
        DshHost::with(t, "dsh-bridge-host.mjs", home, log, &plugin)
    }

    /// `start` with another stand-in Host or plugin (old_dsh_bridge's).
    #[track_caller]
    pub fn with(t: &T, script: &str, home: &str, log: &str, plugin: &str) -> DshHost {
        let (h, _) = DshHost::launch(t, script, home, log, plugin);
        eventually(t, secs(15), "the bridge plugin's start", || exists(&bridge_file(home)));
        h
    }

    /// `with`, once Node runs the Host; what it said first. The plugin's
    /// rendezvous is not up yet.
    #[track_caller]
    pub fn launch(t: &T, script: &str, home: &str, log: &str, plugin: &str) -> (DshHost, Value) {
        let Some(node) = look_path("node") else { t.skip("node not installed") };
        let _ = std::fs::remove_file(bridge_file(home)); // the last one's
        let script = repo_file(&["rust", "crates", "aide-e2e", "testdata", script]);
        let env = [format!("DSH_HOME={home}"), format!("FAKE_DSH_LOG={log}")];
        let h = DshHost { talk: talk(t, "DSH", &mut command(&env, &node, &[script.as_str(), plugin])) };
        // {"node": version}, which on a Windows runner that scans node.exe
        // before it runs can take longer than the 15 s the plugin has then.
        let first = h.talk.line(secs(120)).or_fatal(t, "node did not run the bridge's Host");
        let said: Value = serde_json::from_str(&first).unwrap_or_default();
        if said["node"].is_null() {
            t.fatal(format_args!("the bridge's Host: {first}"));
        }
        (h, said)
    }

    /// Asks the Host for something, in its own words.
    #[track_caller]
    pub fn ask(&self, t: &T, what: Value) {
        self.talk.say(t, &what.to_string());
    }

    /// Waits for a sidebar of DSH Desktop's that ok says yes to, as it
    /// changes: its rows by session id.
    #[track_caller]
    pub fn sidebar(&self, t: &T, what: &str, within: Duration, mut ok: impl FnMut(&Value) -> bool) {
        self.ask(t, json!({"sidebar": true}));
        let end = Instant::now() + within;
        let mut rows = json!({});
        while let Some(l) = self.talk.line(end.saturating_duration_since(Instant::now())) {
            let m: Value = serde_json::from_str(&l).unwrap_or_default();
            if let Some(all) = m["sidebar"].as_array() {
                rows = all.iter().map(|r| (text(&r["sessionId"]).to_string(), r.clone())).collect();
                if ok(&rows) {
                    return;
                }
            }
        }
        t.fatal(format_args!("no {what} within {within:?}; the sidebar: {rows:#}"))
    }

    /// Closes DSH Desktop: the plugin is disposed.
    pub fn stop(&self) {
        self.talk.close();
    }

    /// The next line for which keep says true (others are dropped).
    #[track_caller]
    pub fn next(&self, t: &T, what: &str, keep: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + MINUTE;
        while let Some(l) = self.talk.line(end.saturating_duration_since(Instant::now())) {
            let m = serde_json::from_str(&l).unwrap_or_default();
            if keep(&m) {
                return m;
            }
        }
        t.fatal(format_args!("DSH was not asked: {what}"))
    }

    /// The prompt DSH got under request_id.
    #[track_caller]
    pub fn prompt(&self, t: &T, request_id: &str) -> Value {
        let what = format!("a prompt {request_id}");
        self.next(t, &what, |m| m["prompt"]["requestId"] == request_id)["prompt"].take()
    }

    /// Has the session's model call aide_message_send with args: its
    /// result, or its error's message.
    #[track_caller]
    pub fn call(&self, t: &T, session_id: &str, args: Value) -> Result<Value, String> {
        let call = json!({"call": {"tool": "aide_message_send", "sessionId": session_id, "args": args}});
        self.talk.say(t, &call.to_string());
        let mut m = self.next(t, "the tool's answer", |m| !m["toolResult"].is_null() || !m["toolError"].is_null());
        match &m["toolError"] {
            Value::Null => Ok(m["toolResult"].take()),
            e => Err(e["message"].as_str().unwrap_or_default().into()),
        }
    }
}

/// A new DSH home, short enough for a Unix socket's path.
#[track_caller]
pub fn dsh_home(t: &T) -> String {
    crate::program::short_temp(t)
}

/// The bridge plugin's source as it would be at version (older than the one
/// Aide ships, 工单 #283): apps/dsh-bridge/src copied with its VERSION
/// changed. The copy's entry.
#[track_caller]
pub fn old_dsh_bridge(t: &T, version: &str) -> String {
    let dir = t.temp_dir();
    let src = repo_file(&["apps", "dsh-bridge", "src"]);
    let line = regex::Regex::new(r#"export const VERSION = "[^"]*";"#).unwrap();
    for f in std::fs::read_dir(&src).or_fatal(t, &src).flatten() {
        let name = f.file_name().into_string().unwrap_or_default();
        if !name.ends_with(".ts") || name.ends_with(".test.ts") {
            continue;
        }
        let mut text = read(t, &join(&[&src, &name]));
        if name == "index.ts" {
            if !line.is_match(&text) {
                t.fatal("the plugin's VERSION not found");
            }
            text = line.replace(&text, format!("export const VERSION = \"{version}\";")).into_owned();
        }
        let minor: u32 = version.split('.').nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
        if name == "server.ts" && version.starts_with("0.") && minor < 8 {
            // No files with a message yet (工单 #315).
            if !text.contains(r#""images", "#) {
                t.fatal("the plugin's feature images not found");
            }
            text = text.replacen(r#""images", "#, "", 1);
        }
        write(t, &join(&[&dir, &name]), text);
    }
    join(&[&dir, "index.ts"])
}

/// Writes the owner's session "dsh-owners" (one turn, uncompressed) into
/// the home; its log.
#[track_caller]
pub fn dsh_session(t: &T, home: &str) -> String {
    let now = now_millis();
    let text = |s: &str| json!([{"type": "text", "text": s}]);
    let answer = "## 安装说明\n\nREADME 写的是安装步骤。\n\n- 运行 `pnpm install` 安装依赖\n- **无需额外配置**";
    write_dsh_session(
        t,
        home,
        "dsh-owners",
        now,
        &[
            json!({"type": "turn/start", "seq": 0, "time": now, "data": {"turn": 1}}),
            json!({"type": "user/message", "seq": 1, "time": now, "surfaceOp": "append",
                "data": {"id": "m1", "role": "user", "content": text("看一下 README"), "source": {"kind": "user"}}}),
            json!({"type": "assistant/message", "seq": 2, "time": now, "surfaceOp": "append",
                "data": {"message": {"id": "a1", "role": "assistant", "content": text(answer), "source": {"kind": "model"}}}}),
            json!({"type": "turn/end", "seq": 3, "time": now, "data": {"turn": 1, "reason": {"kind": "completed"}}}),
        ],
    )
}

/// Writes a session of the owner's, in the home's folder work/app; its log.
#[track_caller]
pub fn write_dsh_session(t: &T, home: &str, id: &str, at: i64, events: &[Value]) -> String {
    let cwd = join(&[home, "work", "app"]);
    let lines = std::iter::once(&dsh_header(id, &cwd, at)).chain(events).map(|l| format!("{l}\n")).collect::<String>();
    let log = join(&[&dsh_folder(home, id, &cwd), "session.v4.jsonl"]);
    write(t, &log, lines);
    log
}

/// The folder of a session that works in cwd.
pub fn dsh_folder(home: &str, id: &str, cwd: &str) -> String {
    let key = format!("--{}--", cwd.replace(['/', '\\', ':'], "-").trim_matches('-'));
    join(&[home, "sessions", &key, id])
}

/// The first line of its log.
pub fn dsh_header(id: &str, cwd: &str, at: i64) -> Value {
    json!({"type": "session", "version": 4, "id": id, "createdAt": at, "cwd": cwd, "isSeeded": false,
        "delegationDepth": 0})
}

/// Writes the log of a session that works in cwd (made) and has said
/// nothing yet.
#[track_caller]
pub fn new_dsh_log(t: &T, home: &str, id: &str, cwd: &str) {
    std::fs::create_dir_all(cwd).or_fatal(t, cwd);
    let log = join(&[&dsh_folder(home, id, cwd), "session.v4.jsonl"]);
    write(t, &log, format!("{}\n", dsh_header(id, cwd, now_millis())));
}

/// Puts the bridge plugin at version in the profile of DSH Desktop, at at,
/// as DSH's plugin manager does.
#[track_caller]
pub fn put_dsh_plugin(t: &T, home: &str, version: &str, at: SystemTime) {
    let profile = join(&[home, "profiles", "desktop"]);
    let modules = join(&[&profile, "node_modules", "@aide"]);
    let dir = join(&[&modules, "dsh-bridge"]);
    let needs = json!({"dependencies": {"@aide/dsh-bridge": "file:x.tgz"}});
    write(t, &join(&[&profile, "package.json"]), needs.to_string());
    let package = json!({"name": "@aide/dsh-bridge", "version": version});
    write(t, &join(&[&dir, "package.json"]), package.to_string());
    for d in [dir, modules] {
        let mut how = std::fs::OpenOptions::new();
        how.read(true);
        #[cfg(windows)] // a folder, to set its times only
        {
            use std::os::windows::fs::OpenOptionsExt;
            how.access_mode(0x100).custom_flags(0x0200_0000);
        }
        how.open(&d).and_then(|f| f.set_modified(at)).or_fatal(t, &d);
    }
}
