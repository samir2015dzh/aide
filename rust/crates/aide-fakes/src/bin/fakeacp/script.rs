//! A prompt's lines, each a command.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aide_base::gofile::{self, errno_text};
use aide_base::{goquote, paths};
use aide_fakes::{append, cut, duration, env, lock, mcp, nanos, on, or, pause, send, text};
use serde_json::{Value, json};

use crate::{
    CANCELLED, STATE, ask, config, dsh, field, in_cwd, load, message, reply, reply_err, save, state_dir, str_of,
    update, with,
};

/// A turn: a prompt and its attachments. Without an id, the agent goes on by
/// itself (wake).
pub struct Turn {
    pub id: Option<Value>,
    pub sid: String,
    pub text: String,
    pub images: Vec<String>,
    pub files: Vec<String>,
}

/// How a line left the turn.
enum Next {
    Line,
    /// The turn ended, answered.
    Over,
    Cancelled,
}

fn next_call() -> String {
    with(|s| {
        s.calls += 1;
        format!("call-{}", s.calls)
    })
}

fn text_content(text: &str) -> Value {
    json!([{"type": "content", "content": {"type": "text", "text": text}}])
}

impl Turn {
    pub fn run(&self) {
        let id = self.id.as_ref().unwrap_or(&Value::Null);
        let Some(mut h) = load(&self.sid) else {
            return reply_err(id, -32002, "unknown session");
        };
        if self.id.is_some() {
            h.turns.push(self.text.clone());
            save(&self.sid, &h);
        }
        let mut usage = json!({"inputTokens": 100, "outputTokens": 20, "cachedReadTokens": 5});
        for line in self.text.split('\n') {
            let (cmd, arg) = cut(line.trim());
            let next = match cmd {
                "tokens" => {
                    let mut n = arg.split_whitespace().map(|f| f.parse::<u64>().unwrap_or(0));
                    let mut next = || n.next().unwrap_or(0);
                    usage = json!({"inputTokens": next(), "outputTokens": next(), "cachedReadTokens": next(),
                        "cachedWriteTokens": next()});
                    let thinking = next();
                    if thinking > 0 {
                        usage["thinkingTokens"] = json!(thinking);
                    }
                    Next::Line
                }
                "history" => {
                    message(&self.sid, &format!("history: {} turns", h.turns.len()));
                    Next::Line
                }
                _ => self.line(id, cmd, arg),
            };
            match next {
                Next::Line => {}
                Next::Over => return,
                Next::Cancelled => return reply(id, json!({"stopReason": "cancelled"})),
            }
        }
        if self.id.is_some() {
            reply(id, json!({"stopReason": "end_turn", "usage": usage}));
        }
    }

    fn line(&self, id: &Value, cmd: &str, arg: &str) -> Next {
        let sid = &self.sid;
        match cmd {
            // ACP usage_update: how large the context is, how full (工单 #287)
            "context-size" => {
                let size: u64 = arg.parse().unwrap_or(0);
                update(sid, json!({"sessionUpdate": "usage_update", "used": 1200, "size": size}));
            }
            "compact" => {
                update(sid, json!({"sessionUpdate": "usage_update", "used": 90000, "size": 131072}));
                let home = env("DSH_HOME");
                if !home.is_empty() {
                    dsh::compaction(&home, sid, &with(|s| s.cwd.clone()));
                }
                update(sid, json!({"sessionUpdate": "usage_update", "used": 9000, "size": 131072}));
            }
            "model-options" => config::options_updated(sid, arg),
            "say" => {
                // split between characters, as agents stream
                let r: Vec<char> = arg.replace("\\n", "\n").chars().collect();
                let (a, b) = r.split_at(r.len() / 2);
                message(sid, &a.iter().collect::<String>());
                let thought = json!({"type": "text", "text": "thinking"});
                update(sid, json!({"sessionUpdate": "agent_thought_chunk", "content": thought}));
                message(sid, &b.iter().collect::<String>());
            }
            "stream" => {
                let r: Vec<char> = arg.replace("\\n", "\n").chars().collect();
                for c in r.chunks(4) {
                    message(sid, &c.iter().collect::<String>());
                    if CANCELLED.wait_take(Duration::from_millis(50)) {
                        return Next::Cancelled;
                    }
                }
            }
            "images" => message(sid, &format!("images: {}", self.images.join(","))),
            "files" => message(sid, &format!("files: {}", self.files.join("; "))),
            "ask" => self.elicit(arg),
            "config" => {
                let c = with(|s| format!("config: {} {} {}", s.cur_model, s.effort, s.mode));
                message(sid, &c);
            }
            // Test's fixed prompt (machine.TestAgent): answered as a model would
            "Reply" => message(sid, "ready"),
            "env" => message(sid, &format!("env: {arg}={}", env(arg))),
            "cwd" => {
                let wd = std::env::current_dir().unwrap_or_default();
                let cwd = with(|s| s.cwd.clone());
                message(sid, &format!("cwd: {cwd} {}", wd.to_string_lossy()));
            }
            "args" => {
                let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into()).collect();
                message(sid, &format!("args: {}", args.join(" ")));
            }
            "prompt-has" => {
                let cleaned = self.text.replace(&format!("prompt-has {arg}"), "");
                message(sid, &format!("prompt-has {arg}: {}\n", cleaned.contains(arg)));
            }
            "ask-read" => self.read(arg),
            "mcp-tools" => message(sid, &format!("mcp-tools: {}", mcp_tools().join(","))),
            "mcp-call" => self.mcp_call(arg),
            "write" => self.write(arg),
            "patch" => {
                let (kind, ops) = cut(arg);
                self.tool(kind, "apply_patch", json!({"patch": ops}), "", || {
                    apply_patch(&with(|s| s.cwd.clone()), ops)
                });
            }
            "read" if on("FAKE_ACP_ASK_ALL") => self.read(arg),
            "read" => {
                let abs = in_cwd(arg);
                let call = next_call();
                update(
                    sid,
                    json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": "Read File", "kind": "read",
                        "status": "pending", "rawInput": {}}),
                );
                update(
                    sid,
                    json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "title": format!("Read {arg}"),
                        "locations": [{"path": abs}]}),
                );
                let b = std::fs::read(&abs).unwrap_or_default();
                update(
                    sid,
                    json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed",
                        "rawOutput": text(&b)}),
                );
            }
            "search" => {
                let (pattern, path) = cut(arg);
                let mut input = json!({"pattern": pattern});
                let mut abs = String::new();
                if !path.is_empty() {
                    abs = in_cwd(path);
                    input["path"] = json!(abs);
                }
                self.tool("search", &format!("Search {pattern}"), input, &abs, || (format!("matched {pattern}"), None));
            }
            "unasked" => {
                let call = next_call();
                update(
                    sid,
                    json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": arg, "kind": "execute",
                        "status": "pending", "rawInput": {"command": arg}}),
                );
                let u = json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "in_progress"});
                update(sid, u);
                update(
                    sid,
                    json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed",
                        "rawOutput": "ran"}),
                );
                if CANCELLED.wait_take(Duration::from_secs(5)) {
                    return Next::Cancelled;
                }
            }
            "shell" => {
                self.tool("execute", arg, json!({"command": arg}), "", || shell(arg, &with(|s| s.cwd.clone())));
            }
            "sleep" => {
                if CANCELLED.wait_take(pause(duration(arg))) {
                    return Next::Cancelled;
                }
            }
            "tool-sleep" => {
                let stopped = AtomicBool::new(false);
                let line = format!("sleep {arg}");
                self.tool("execute", &line, json!({"command": line}), "", || {
                    if CANCELLED.wait_take(pause(duration(arg))) {
                        stopped.store(true, Ordering::Relaxed);
                        return (String::new(), Some("cancelled".into()));
                    }
                    (String::new(), None)
                });
                if stopped.into_inner() {
                    return Next::Cancelled;
                }
            }
            "bg" => {
                let (name, command) = cut(arg);
                let input = json!({"CommandLine": command, "WaitMsBeforeAsync": 500});
                self.tool("execute", "run_command", input, "", || {
                    let log = task_log(name);
                    let _ = gofile::mkdir_all(&gofile::dir(Path::new(&log)), 0o755);
                    let _ = gofile::write_file(Path::new(&log), format!("started {name}\n").as_bytes(), 0o644);
                    let said = format!(
                        "Tool is running as a background task with task id: conv/{name}\nTask logs are available at: \
                         {}\n\nLog output:\nstarted {name}\n\nYOU MUST TAKE ONE OF THE FOLLOWING TWO ACTIONS: wait \
                         for the task, or go on with other work.",
                        file_uri(&log)
                    );
                    (said, None)
                });
            }
            "log" => {
                let (name, line) = cut(arg);
                append_log(name, line);
            }
            "done" => {
                let (name, rest) = cut(arg);
                let (code, line) = cut(rest);
                append_log(name, line);
                task_message(name, &format!("finished with result:\nCommand exited with code {code}.\n"));
            }
            "still" => task_message(arg, "is still running after 60s."),
            "kill" => {
                let input = json!({"Action": "kill", "TaskId": format!("conv/{arg}")});
                self.tool("other", "manage_task", input, "", || ("killed".into(), None));
            }
            "wake" => {
                let (gate, script) = cut(arg);
                let gate = state_dir().join(gate);
                let turn = Turn {
                    id: None,
                    sid: sid.clone(),
                    text: script.replace(" ;; ", "\n"),
                    images: Vec::new(),
                    files: Vec::new(),
                };
                std::thread::spawn(move || {
                    for _ in 0..1500 {
                        if gate.metadata().is_ok() {
                            return turn.run();
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                });
            }
            "crash" => std::process::exit(1),
            "fail" => {
                reply_err(id, -32603, arg);
                return Next::Over;
            }
            "fail-code" => {
                let (code, text) = cut(arg);
                reply_err(id, code.parse().unwrap_or(0), text);
                return Next::Over;
            }
            "quota" => {
                let (within, text) = cut(arg);
                let mut data = json!({"poolId": "plan", "meterId": "five_hour", "errorKind": "rate_limit"});
                if let Some(d) = duration(within) {
                    data["resetsAt"] = json!(aide_fakes::rfc3339(nanos() + d));
                }
                let error = json!({"code": -32003, "message": or(&[text, "Quota exceeded"]), "data": data});
                send(Some(&json!({"jsonrpc": "2.0", "id": id, "error": error})));
                return Next::Over;
            }
            _ => {}
        }
        Next::Line
    }

    fn elicit(&self, arg: &str) {
        let (title, opts) = arg.split_once('|').unwrap_or((arg, ""));
        if !with(|s| s.can_elicit) {
            return message(&self.sid, "no elicitation");
        }
        let one_of: Vec<Value> =
            opts.split(',').map(|o| json!({"const": format!("v-{}", o.to_lowercase()), "title": o})).collect();
        let r = ask(
            "elicitation/create",
            json!({"sessionId": self.sid, "mode": "form", "message": title, "requestedSchema": {
                "type": "object", "required": ["choice"], "properties": {
                    "choice": {"type": "string", "title": "Choice", "oneOf": one_of},
                    "note": {"type": "string", "title": "Note", "description": "Anything else"}}}}),
        );
        let said = |k: &str| match &r["result"]["content"][k] {
            Value::Null => "<nil>".into(),
            Value::String(s) => s.clone(),
            v => v.to_string(),
        };
        let action = str_of(&r["result"]["action"]);
        let text = if action == "accept" {
            format!("answer: {} {}", said("choice"), said("note"))
        } else {
            format!("declined: {action}")
        };
        message(&self.sid, &text);
    }

    /// A read that asks permission.
    fn read(&self, arg: &str) {
        let abs = in_cwd(arg);
        self.tool("read", &format!("Read {arg}"), json!({"path": abs}), &abs, || {
            match gofile::read_file(Path::new(&abs)) {
                Ok(b) => (text(&b), None),
                Err(e) => (String::new(), Some(e.to_string())),
            }
        });
    }

    fn write(&self, arg: &str) {
        let (path, body) = cut(arg);
        let abs = in_cwd(path);
        if with(|s| s.presets && s.mode == "read-only") {
            // DSH's sandbox: no permission asked
            let call = next_call();
            update(
                &self.sid,
                json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": "write", "kind": "other",
                    "status": "in_progress", "rawInput": {"file_path": abs}}),
            );
            update(
                &self.sid,
                json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "failed",
                    "content": text_content("Error: [sandbox: file access denied under read-only mode]")}),
            );
            return;
        }
        let input = json!({"path": abs, "content": body});
        self.tool("edit", &format!("Write {path}"), input, &abs, || {
            let abs = Path::new(&abs);
            let _ = gofile::mkdir_all(&gofile::dir(abs), 0o755);
            let r = gofile::write_file(abs, format!("{body}\n").as_bytes(), 0o644);
            (format!("wrote {path}"), r.err().map(|e| e.to_string()))
        });
    }

    fn mcp_call(&self, arg: &str) {
        let (name, js) = cut(arg);
        let args = serde_json::from_str::<Value>(js).ok().filter(Value::is_object).unwrap_or(Value::Null);
        let call = next_call();
        update(
            &self.sid,
            json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": name, "kind": "other",
                "status": "in_progress", "rawInput": args}),
        );
        let (res, failed) = connect_mcp(Duration::from_secs(20))
            .and_then(|mut c| c.call(name, &args))
            .unwrap_or_else(|e| (format!("error: {e}"), true));
        update(
            &self.sid,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": call,
                "status": if failed { "failed" } else { "completed" }, "content": text_content(&res)}),
        );
        message(&self.sid, &res);
    }

    /// A tool call that asks permission, then runs: what it printed, and the
    /// error that failed it.
    fn tool(&self, kind: &str, title: &str, input: Value, path: &str, run: impl FnOnce() -> (String, Option<String>)) {
        let sid = &self.sid;
        let call = next_call();
        // Announce the call first, then fill in its input, as real agents do.
        update(
            sid,
            json!({"sessionUpdate": "tool_call", "toolCallId": call, "title": "Preparing…", "kind": kind,
                "status": "pending", "rawInput": {}}),
        );
        let mut u = json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "title": title, "rawInput": input});
        if !path.is_empty() {
            u["locations"] = json!([{"path": path}]);
        }
        update(sid, u);
        let mut options = vec![
            json!({"optionId": "allow-once", "name": "Allow", "kind": "allow_once"}),
            json!({"optionId": "allow-always", "name": "Always allow", "kind": "allow_always"}),
            json!({"optionId": "reject-once", "name": "Reject", "kind": "reject_once"}),
        ];
        if on("FAKE_ACP_ALLOW_ALWAYS_ONLY") {
            options.remove(0);
        }
        let r = ask(
            "session/request_permission",
            json!({"sessionId": sid, "toolCall": {"toolCallId": call, "title": title, "kind": kind},
                "options": options}),
        );
        let done = |status: &str, text: &str| {
            update(
                sid,
                json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": status,
                    "content": text_content(text)}),
            );
        };
        if r.get("error").is_some() || field(&r["result"]["outcome"], "optionId") != "allow-once" {
            return done("failed", "rejected");
        }
        update(sid, json!({"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "in_progress"}));
        match run() {
            (text, None) => done("completed", &text),
            (text, Some(e)) => done("failed", &format!("{text}{e}")),
        }
    }
}

/// Runs a scripted tool's command line in dir: its output, both streams as
/// they came.
fn shell(line: &str, dir: &str) -> (String, Option<String>) {
    let (sh, flag) = if cfg!(windows) { ("cmd", "/c") } else { ("sh", "-c") };
    let mut c = Command::new(sh);
    c.args([flag, line]).stdin(Stdio::null());
    if !dir.is_empty() {
        c.current_dir(dir);
    }
    let started = std::io::pipe().and_then(|(r, w)| {
        c.stdout(w.try_clone()?).stderr(w);
        Ok((r, c.spawn()?))
    });
    drop(c); // its ends of the pipe
    let (mut r, mut child) = match started {
        Ok(s) => s,
        Err(e) => return (String::new(), Some(format!("exec: {}: {}", goquote::quote(sh), errno_text(&e)))),
    };
    let mut out = Vec::new();
    let _ = std::io::Read::read_to_end(&mut r, &mut out);
    let err = match child.wait() {
        Ok(s) if s.success() => None,
        Ok(s) => Some(match s.code() {
            Some(c) => format!("exit status {c}"),
            None => signalled(s),
        }),
        Err(e) => Some(errno_text(&e)),
    };
    (text(&out), err)
}

/// How Go says a signal ended a program.
#[cfg(unix)]
fn signalled(s: std::process::ExitStatus) -> String {
    let n = std::os::unix::process::ExitStatusExt::signal(&s).unwrap_or(0);
    let name = match n {
        1 => "hangup",
        2 => "interrupt",
        3 => "quit",
        6 => "aborted",
        9 => "killed",
        11 => "segmentation fault",
        13 => "broken pipe",
        15 => "terminated",
        _ => return format!("signal: signal {n}"),
    };
    format!("signal: {name}")
}

#[cfg(not(unix))]
fn signalled(s: std::process::ExitStatus) -> String {
    s.to_string()
}

/// Where background task name logs, as Antigravity keeps them.
fn task_log(name: &str) -> String {
    let dir = state_dir().to_string_lossy();
    paths::join(&[&dir, "brain", ".system_generated", "tasks", &format!("{name}.log")])
}

fn append_log(name: &str, line: &str) {
    append(task_log(name), line.as_bytes(), 0o644);
}

/// Writes what Antigravity tells the agent of task name.
fn task_message(name: &str, text: &str) {
    let dir = state_dir().join("brain").join(".system_generated").join("messages");
    let _ = gofile::mkdir_all(&dir, 0o755);
    let b = json!({"sender": format!("conv/{name}"), "content": format!("Task id \"conv/{name}\" {text}")});
    let n = nanos();
    let tmp = dir.join(format!(".{n}.tmp"));
    let _ = gofile::write_file(&tmp, b.to_string().as_bytes(), 0o644);
    let _ = std::fs::rename(tmp, dir.join(format!("{n}.json")));
}

fn file_uri(path: &str) -> String {
    let p = if cfg!(windows) { path.replace('\\', "/") } else { path.into() };
    let mut u = aide_base::gourl::Url { scheme: "file".into(), ..Default::default() };
    u.path = if p.starts_with('/') { p } else { format!("/{p}") };
    u.string()
}

/// Applies patch's ops (" ;; " between them) in dir: add and update write a
/// file (as write does), delete removes one, move renames one.
fn apply_patch(dir: &str, patch: &str) -> (String, Option<String>) {
    let mut done = Vec::new();
    for op in patch.split(" ;; ") {
        let (verb, rest) = cut(op.trim());
        let (path, text) = cut(rest);
        let at = paths::join(&[dir, path]);
        let abs = Path::new(&at);
        let write = || gofile::write_file(abs, format!("{text}\n").as_bytes(), 0o644).map_err(|e| e.to_string());
        let is = std::fs::metadata(abs);
        let failed = |op: &str, e: std::io::Error| gofile::path_error(op, abs, e).to_string();
        let r = match verb {
            "add" if is.is_ok() => Err(format!("add {path}: the file exists")),
            "add" => {
                let _ = gofile::mkdir_all(&gofile::dir(abs), 0o755);
                write()
            }
            "update" => match is {
                Ok(_) => write(),
                Err(e) => Err(failed(if cfg!(windows) { "CreateFile" } else { "stat" }, e)),
            },
            // os.Remove takes a file or an empty folder.
            "delete" => std::fs::remove_file(abs)
                .or_else(|e| std::fs::remove_dir(abs).map_err(|_| e))
                .map_err(|e| failed("remove", e)),
            "move" => {
                let to = paths::join(&[dir, text]);
                let _ = gofile::mkdir_all(&gofile::dir(Path::new(&to)), 0o755);
                gofile::rename(abs, Path::new(&to)).map_err(|e| e.to_string())
            }
            _ => Err(format!("unknown patch op {}", goquote::quote(verb))),
        };
        if let Err(e) = r {
            return (done.join("\n"), Some(e));
        }
        done.push(format!("{verb} {rest}"));
    }
    (done.join("\n"), None)
}

fn connect_mcp(within: Duration) -> Result<mcp::Client, String> {
    let first = lock(&STATE).as_ref().and_then(|s| s.mcp_servers.first().cloned());
    mcp::Client::connect(&first.ok_or("no mcpServers configured")?, within)
}

fn mcp_tools() -> Vec<String> {
    match connect_mcp(Duration::from_secs(15)).and_then(|mut c| c.tools()) {
        Ok(mut names) => {
            names.sort();
            names
        }
        Err(e) => vec![format!("error:{e}")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().to_str().unwrap();
        let (said, err) = apply_patch(dir, "add a/b.txt one two ;; update a/b.txt three ;; move a/b.txt c/d.txt");
        assert_eq!((said.as_str(), err), ("add a/b.txt one two\nupdate a/b.txt three\nmove a/b.txt c/d.txt", None));
        assert_eq!(std::fs::read_to_string(t.path().join("c/d.txt")).unwrap(), "three\n");
        let (said, err) = apply_patch(dir, "delete c/d.txt ;; update c/d.txt x");
        assert_eq!(said, "delete c/d.txt");
        assert!(err.unwrap().contains("d.txt: "));
        assert_eq!(apply_patch(dir, "paint x").1.unwrap(), "unknown patch op \"paint\"");
    }

    #[test]
    fn uris() {
        if cfg!(unix) {
            assert_eq!(file_uri("/a b/日[1]?.log"), "file:///a%20b/%E6%97%A5%5B1%5D%3F.log");
        }
    }
}
