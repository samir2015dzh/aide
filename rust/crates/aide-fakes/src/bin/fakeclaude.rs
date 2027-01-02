//! fakeclaude is a stand-in Claude Code for end-to-end tests of
//! signing it in from Aide (工单 #118), on every platform. Its state is in
//! FAKE_CLAUDE_DIR: signed in while signed-in is there; in CLAUDE_CONFIG_DIR
//! instead when that is set, as Claude Code keeps an account's sign-in in
//! its folder (工单 #191). Its `auth login`
//! prints the address to open, as Claude Code does when no browser opens,
//! reads the code the page would show from its input, and signs in only with
//! "good-code"; any other fails, "OAuth error: Invalid code". Anything else
//! it is asked (its models, its usage) it answers with nothing.
//!
//! Started for a session (-p, stream-json), it runs one as Claude Code does
//! as far as its permission mode goes (工单 #200): it writes its arguments to
//! FAKE_CLAUDE_DIR/args, runs in the mode --permission-mode names (bypass
//! with --dangerously-skip-permissions), says it in its init line, answers
//! each message "mode: <mode>", and takes a set_permission_mode, saying the
//! new mode in a status line; a message holding "compact-now" is answered
//! after a compact_boundary line, as Claude Code compacts its context
//! (工单 #292). FAKE_CLAUDE_NO_MODE names a mode it does not
//! have (as auto, where the account or model has none): asked for it, it
//! runs in manual ("default") instead, as Claude Code does.
//!
//! It names its conversation as Claude Code does (所有者 2026-12-18 裁定，
//! 工单 #292 跟进): the title it holds is kept in FAKE_CLAUDE_DIR/title-<id>
//! and said in a session_title_changed line as it starts; a rename_session
//! request or a "/rename <name>" message renames it, said in the same line;
//! generate_session_title answers "标题：" and the description's first ten
//! characters. Each request it takes is written to FAKE_CLAUDE_DIR/requests.
//!
//! What it was told in a conversation is kept in FAKE_CLAUDE_DIR/said-<id>,
//! and --fork-session goes on in a copy of the one resumed, under an id of
//! its own. A message holding "what-was-said" is answered with all of it;
//! "write-file <name>" has it write the file where it runs, if Aide's hook
//! lets it, and say which; one holding "hold-on" leaves its turn open until
//! the next message.

use std::io::Write;
use std::path::Path;

use aide_base::gofile;
use aide_fakes::{append, env, lines, send};
use serde_json::{Value, json};

/// The address its sign-in prints (a placeholder host).
const URL: &str = "https://sign-in.example/oauth/authorize?code=true&client_id=aide-e2e&state=batchk";

fn main() {
    aide_fakes::panics_end_it();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = aide_fakes::or(&[&env("CLAUDE_CONFIG_DIR"), &env("FAKE_CLAUDE_DIR")]);
    let signed = Path::new(&dir).join("signed-in");
    if args.iter().any(|a| a == "-p") {
        session(Path::new(&env("FAKE_CLAUDE_DIR")), &args);
        return;
    }
    match args.join(" ").as_str() {
        "--version" => println!("2.1.330 (Claude Code)"),
        "auth status" => println!("{{\"loggedIn\":{}}}", signed.metadata().is_ok()),
        "auth login" => {
            print!("Browser didn't open? Use the url below to sign in\n\n{URL}\n\nPaste code here if prompted > ");
            let _ = std::io::stdout().flush();
            let mut code = String::new();
            let _ = std::io::stdin().read_line(&mut code);
            if code.trim() != "good-code" {
                eprintln!("OAuth error: Invalid code");
                std::process::exit(1);
            }
            if let Err(e) = gofile::write_file(&signed, b"", 0o600) {
                eprintln!("{e}");
                std::process::exit(1);
            }
            println!("Login successful.");
        }
        _ => {}
    }
}

/// The mode it runs in when asked for `m`.
fn take(m: &str) -> String {
    if m == "manual" || m == env("FAKE_CLAUDE_NO_MODE") { "default".into() } else { m.into() }
}

fn say(v: Value) {
    send(Some(&v));
}

fn title_changed(id: &str, title: &str) {
    say(json!({"type": "system", "subtype": "session_title_changed", "title": title, "session_id": id}));
}

fn retitle(file: &Path, id: &str, title: &str) {
    let _ = gofile::write_file(file, title.as_bytes(), 0o600);
    title_changed(id, title);
}

/// The turn's reply, and its end.
fn say_last(text: &str) {
    say(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}}));
    say(json!({"type": "result", "subtype": "success", "result": text,
        "usage": {"input_tokens": 1, "output_tokens": 1}}));
}

/// Runs a stream-json session with args (工单 #200).
fn session(dir: &Path, args: &[String]) {
    let _ = gofile::write_file(&dir.join("args"), format!("{}\n", args.join(" ")).as_bytes(), 0o600);
    let (mut mode, mut id) = ("default".to_string(), "fake-session".to_string());
    for (i, a) in args.iter().enumerate() {
        match (a.as_str(), args.get(i + 1)) {
            ("--dangerously-skip-permissions", _) => mode = "bypassPermissions".into(),
            ("--permission-mode", Some(m)) => mode.clone_from(m),
            ("--session-id" | "--resume", Some(s)) => id.clone_from(s),
            _ => {}
        }
    }
    mode = take(&mode);
    let kept = |id: &str| dir.join(format!("said-{id}"));
    if args.iter().any(|a| a == "--fork-session") {
        let of = id.clone();
        id = format!("{of}-fork-{}", std::process::id());
        let _ = std::fs::copy(kept(&of), kept(&id));
    }
    let said_file = kept(&id);
    // The file it asked Aide's hook about.
    let mut asked: Option<String> = None;
    let title_file = dir.join(format!("title-{id}"));
    if let Ok(b) = std::fs::read(&title_file) {
        title_changed(&id, &aide_fakes::text(&b));
    }
    let mut inited = false;
    lines(1 << 24, |line| {
        let Ok(l) = serde_json::from_slice::<Value>(line) else { return };
        let control = l["type"] == "control_request";
        let request = &l["request"];
        let field = |k: &str| request[k].as_str().unwrap_or_default();
        if control {
            append(dir.join("requests"), line, 0o600);
        }
        let ok = |response: Value| {
            let id = l["request_id"].as_str().unwrap_or_default();
            say(json!({"type": "control_response",
                "response": {"subtype": "success", "request_id": id, "response": response}}));
        };
        match field("subtype") {
            "initialize" if control && !inited => {
                inited = true;
                ok(json!({}));
                say(json!({"type": "system", "subtype": "init", "session_id": id, "model": "claude-fake",
                    "permissionMode": mode}));
            }
            "rename_session" if control => {
                retitle(&title_file, &id, field("title"));
                ok(Value::Null);
            }
            "generate_session_title" if control => {
                let first: String = field("description").trim().chars().take(10).collect();
                ok(json!({"title": format!("标题：{first}")}));
            }
            "set_permission_mode" if control => {
                mode = take(field("mode"));
                say(json!({"type": "system", "subtype": "status", "status": null, "permissionMode": mode,
                    "session_id": id}));
            }
            _ if l["type"] == "control_response" => {
                let Some(name) = asked.take() else { return };
                let denied = l["response"]["response"]["hookSpecificOutput"]["permissionDecision"] == "deny";
                if !denied {
                    let _ = gofile::write_file(Path::new(&name), b"written\n", 0o644);
                }
                say_last(&format!("{} {name}", if denied { "may not write" } else { "wrote" }));
            }
            _ if l["type"] == "user" => {
                let content = &l["message"]["content"];
                let blocks = content.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str());
                let words = content.as_str().into_iter().chain(blocks).collect::<Vec<_>>().join(" ").replace('\n', " ");
                append(&said_file, words.as_bytes(), 0o600);
                let mut text = format!("mode: {mode}");
                if words.contains("what-was-said") {
                    text = aide_fakes::text(&std::fs::read(&said_file).unwrap_or_default());
                }
                say(json!({"type": "user", "message": {"role": "user", "content": "x"}, "isReplay": true}));
                if let Some(name) = l["message"]["content"].as_str().and_then(|c| c.strip_prefix("/rename ")) {
                    retitle(&title_file, &id, name.trim());
                    text = "renamed".into();
                }
                if aide_fakes::text(line).contains("compact-now") {
                    say(json!({"type": "system", "subtype": "compact_boundary", "session_id": id,
                        "compact_metadata": {"trigger": "auto", "pre_tokens": 180000}}));
                }
                if let Some((_, name)) = words.split_once("write-file ") {
                    let name = name.trim().to_string();
                    say(json!({"type": "control_request", "request_id": "write", "request": {
                        "subtype": "hook_callback", "callback_id": "gate", "tool_use_id": "toolu_write",
                        "input": {"hook_event_name": "PreToolUse", "tool_name": "Write",
                            "tool_input": {"file_path": name, "content": "written"}, "tool_use_id": "toolu_write"}}}));
                    asked = Some(name);
                } else if !words.contains("hold-on") {
                    say_last(&text);
                }
            }
            _ => {}
        }
    });
}
