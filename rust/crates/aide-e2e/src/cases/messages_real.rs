//! Messages with the real Claude Code (AIDE_REAL_CLI=1; it costs tokens).

use std::process::Command;
use std::time::Instant;

use aide_e2e::machines::look_path;
use aide_e2e::program::{Talk, talk};
use aide_e2e::*;

fn real_agents(t: &T) -> String {
    if env("AIDE_REAL_CLI").as_deref() != Some("1") {
        t.skip("real Claude Code only: AIDE_REAL_CLI=1");
    }
    look_path("claude").unwrap_or_else(|| t.skip("claude not installed"))
}

/// Claude Code in an Aide session writes to the agent that started it, with
/// the message_send tool Aide gives it.
pub fn TestRealSessionWrites(t: &T) {
    real_agents(t);
    let w = OwnerMac::new(t, &[&format!("PATH={}", env("PATH").unwrap_or_default())]);
    let prompt = "Use the message_send tool (from the aide MCP server) to send the agent that started this session \
        the message: pong. Then reply with just: done";
    let args = ["--agent", "claude", "--model", "haiku", "--wait", "--prompt", prompt];
    let (s, r) = w.start_session(4 * MINUTE, &args);
    r.must(t, "start", 0, &[]);
    let all = w.list_messages(&w.cli_env);
    let from = |m: &&Value| m["from"]["session"] == s.session_id.as_str() && m["news"].is_null();
    let got = list(&all["messages"]).iter().rfind(from).map_or("", |m| text(&m["text"]));
    if !got.to_lowercase().contains("pong") {
        fatal!(t, "the session's message: {all} (result {:?})", s.result);
    }
}

/// A Claude Code conversation on the user's computer, with Aide's hooks,
/// gets a message addressed to it through its own inbox socket, and an idle
/// conversation answers it in a new turn.
pub fn TestRealClaudeInbox(t: &T) {
    let claude = real_agents(t);
    let w = OwnerMac::fake(t);
    let helper = w.add_agent("helper", None);
    let hook = json!({"type": "command", "command": format!("{:?} message hook claude", w.program("aide"))});
    let hooks = json!({"hooks": {"SessionStart": [{"hooks": [hook]}]}}).to_string();
    let mut cmd = Command::new(claude);
    cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"]);
    cmd.args(["--model", "haiku", "--settings", &hooks]).current_dir(t.temp_dir());
    cmd.envs(w.cli_env.iter().filter_map(|e| e.split_once('=')));
    let claude = talk(t, "claude", &mut cmd);
    let killed = claude.proc.clone();
    t.cleanup(move || killed.kill());

    let ask = json!({"type": "user", "message": {"role": "user", "content": "Reply with just: ready"}});
    claude.say(t, &ask.to_string());
    let (_, conversation) = result(t, &claude);
    let watch = join(&[&w.tmp, "agent", &format!("watch-{conversation}.pid")]);
    eventually(t, secs(20), "the watch running", || exists(&watch));
    let to = format!("{}/{conversation}", w.contact_address(&helper, "bot"));
    let args = ["--to", &to, "--message", "Reply with just the word: received"];
    let (sent, r) = w.send_message(&helper, secs(30), &args);
    if sent["ok"] != true {
        fatal!(t, "helper's message: {r:?}");
    }
    // Idle, the conversation takes it as a new turn.
    let (got, _) = result(t, &claude);
    if !got.to_lowercase().contains("received") {
        fatal!(t, "the turn the message started: {got:?}");
    }
}

/// The next turn's result, and the conversation's id.
fn result(t: &T, claude: &Talk) -> (String, String) {
    let end = Instant::now() + 3 * MINUTE;
    let mut id = String::new();
    while let Some(line) = claude.line(end.saturating_duration_since(Instant::now())) {
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        if let Some(of) = v["session_id"].as_str() {
            id = of.into();
        }
        if v["type"] == "result" {
            if id.is_empty() {
                fatal!(t, "no session id: {v}");
            }
            return (text(&v["result"]).into(), id);
        }
    }
    t.fatal("claude gave no result in time")
}
