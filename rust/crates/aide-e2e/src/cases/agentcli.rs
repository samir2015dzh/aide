use std::io::Write;
use std::time::Duration;

use aide_e2e::*;
use regex::Regex;

/// The CLI run the way an agent's harness does: stdin is a pipe the harness
/// keeps open (Machine's child_process default) and stdout is parsed as
/// JSON. Whatever happens, `-o json` prints exactly one JSON document whose
/// exit_code is the process's.
pub fn TestAgentDrivesCLI(t: &T) {
    let env = strings(&["AIDE_FAKE_PROVIDERS=1"]);
    let w = OwnerMac::with(t, Setup { env, args: strings(&["--retry-delay", "50ms"]), ..Setup::default() });
    let agent = |stdin: &str, within: Duration, args: &[&str]| {
        let (from, mut to) = std::io::pipe().or_fatal(t, "a pipe");
        to.write_all(stdin.as_bytes()).or_fatal(t, "its input");
        // Left open, unless the agent pipes a prompt.
        let open = stdin.is_empty().then_some(to);
        let r = run_command(t, within, command(&w.cli_env, &w.program("aide"), args).stdin(from));
        drop(open);
        r
    };
    let say = |within, args: &[&str]| agent("", within, args);
    // With -o json: also its document.
    let ask = |within, args: &[&str]| {
        let r = say(within, &[args, &["-o", "json"]].concat());
        (json_doc(t, &r), r)
    };
    let says = |m: &Value, what: &str| text(&m["error"]["message"]).contains(what);

    // A forgotten prompt fails at once instead of reading the open stdin.
    let (m, r) = ask(secs(20), &["session", "start", "--project", "demo"]);
    if r.code != 2 || m["error"]["kind"] != "usage" || !says(&m, "--prompt-file (- reads stdin)") {
        fatal!(t, "no prompt: {r:?}");
    }
    let (m, r) = ask(secs(20), &["session", "send", "s_x_y"]);
    if r.code != 2 || !says(&m, "--message") {
        fatal!(t, "no message: {r:?}");
    }
    // Asked for, the prompt comes from stdin.
    let args = ["session", "start", "--project", "demo", "--prompt-file", "-", "--wait", "-o", "json"];
    let r = agent("say piped in\n", MINUTE, &args);
    let m = json_doc(t, &r);
    if r.code != 0 || m["ok"] != true || !m["error"].is_null() || m["session"]["result"] != "piped in" {
        fatal!(t, "prompt from stdin: {r:?}");
    }

    // The full final reply is in the JSON, not only an excerpt.
    let report = "A long final report line. ".repeat(40) + "END-OF-REPORT";
    let prompt = format!("write a.txt a\nsay {report}");
    let (m, r) = ask(MINUTE, &["session", "start", "--project", "demo", "--wait", "--prompt", &prompt]);
    if r.code != 0 || m["session"]["result"] != *report || m["session"]["status"] != "idle" {
        fatal!(t, "long result: {r:?}");
    }
    let id = text(&m["session"]["session_id"]);

    // A retryable failure: the session, the failure and the exit code.
    let (m, r) = ask(MINUTE, &["session", "send", id, "--wait", "--message", "fail 429 rate limit exceeded"]);
    let (s, e) = (&m["session"], &m["error"]);
    if r.code != 7
        || s["session_id"] != *id
        || e["kind"] != "rate_limit"
        || e["retryable"] != true
        || e["hint"] == ""
        || s["last_failure"]["retryable"] != true
    {
        fatal!(t, "rate limit: {r:?}");
    }

    // Waiting on a session that is not working returns at once with how its
    // last turn went: here the rate limit, exit code 7.
    let (m, r) = ask(secs(30), &["session", "wait", id]);
    if r.code != 7
        || m["session"]["session_id"] != *id
        || m["error"]["kind"] != "rate_limit"
        || m["session"]["status"] != "idle"
    {
        fatal!(t, "wait on an idle session whose turn failed: {r:?}");
    }

    // A question: the pending question and exit code 8.
    let question = "ask Env|Deploy where?|staging,prod\nsay ok";
    let (m, r) = ask(MINUTE, &["session", "send", id, "--wait", "--message", question]);
    let asks = |m: &Value| m["session"]["question"].is_object() && m["error"]["kind"] == "needs_input";
    if r.code != 8 || !asks(&m) || m["exit_code"] != 8 {
        fatal!(t, "question: {r:?}");
    }
    // Waiting never answers it: session wait ends at once on the question.
    let (m, r) = ask(secs(30), &["session", "wait", id, "--timeout", "20s"]);
    if r.code != 8 || !asks(&m) {
        fatal!(t, "wait on a question: {r:?}");
    }
    let (m, r) = ask(MINUTE, &["session", "answer", id, "--choose", "prod", "--wait"]);
    if r.code != 0 || m["session"]["result"] != "ok" {
        fatal!(t, "answer: {r:?}");
    }

    // Timing out on a new session still says which session it is (its id
    // also came first on stderr), and how to check on it.
    let args = ["session", "start", "--project", "demo", "--wait", "--timeout", "2s", "--prompt", "sleep 8s\nsay late"];
    let (m, r) = ask(MINUTE, &args);
    let slow = text(&m["session"]["session_id"]);
    if r.code != 6
        || !slow.starts_with("s_")
        || m["session"]["status"] != "running"
        || m["error"]["kind"] != "wait_timeout"
        || !r.stderr.starts_with(&format!("session {slow}"))
        || !text(&m["error"]["hint"]).contains(&format!("aide session get {slow}"))
    {
        fatal!(t, "timeout: {r:?}");
    }
    // session wait picks the wait up again: another timeout first (the turn
    // goes on), then the turn's end and its full result.
    let (m, r) = ask(MINUTE, &["session", "wait", slow, "--timeout", "1s"]);
    if r.code != 6 || m["error"]["kind"] != "wait_timeout" || m["session"]["status"] != "running" {
        fatal!(t, "wait times out again: {r:?}");
    }
    let (m, r) = ask(MINUTE, &["session", "wait", slow]);
    if r.code != 0 || !m["error"].is_null() || m["session"]["status"] != "idle" || m["session"]["result"] != "late" {
        fatal!(t, "wait for the turn: {r:?}");
    }
    say(secs(30), &["session", "wait", slow]).must(t, "wait on an idle session (text)", 0, &["late"]);

    // In the background: the command returns at once and says how to check;
    // session get shows the progress and, once idle, the full result.
    let (m, r) = ask(MINUTE, &["session", "send", id, "--message", &format!("sleep 2s\nsay {report}")]);
    if r.code != 0 || m["session"]["session_id"] != *id || !r.stderr.contains(&format!("aide session get {id}")) {
        fatal!(t, "send in the background: {r:?}");
    }
    eventually(t, secs(30), "the background turn's result", || {
        let (m, _) = ask(secs(30), &["session", "get", id]);
        m["session"]["status"] == "idle" && m["session"]["result"] == *report
    });
    let r = say(secs(30), &["session", "get", id]);
    if !r.stdout.contains("END-OF-REPORT") {
        fatal!(t, "get shows the result: {r:?}");
    }
    say(secs(30), &["session", "send", id, "--follow", "--message", "x"]).must(t, "--follow is gone", 2, &[]);

    // Events, a page at a time: the latest by default, then only what is
    // new (--after the last seq seen), or older ones (--before).
    let page = |args: &[&str]| {
        let (m, _) = ask(secs(30), &[&["session", "events", id], args].concat());
        (m["events"].as_array().or_fatal(t, format_args!("no events: {m}")).clone(), m["page"].clone())
    };
    let (events, p) = page(&["--limit", "3"]);
    let seq = |name: &str| p[name].as_i64().or_fatal(t, format_args!("no {name}: {p}"));
    let (first, last) = (seq("first_seq"), seq("last_seq"));
    if events.len() != 3 || last - first != 2 || p["has_more_before"] != true || p["has_more_after"] != false {
        fatal!(t, "latest page: {p}, {events:?}");
    }
    let (events, p) = page(&["--after", &last.to_string()]);
    if !events.is_empty() || p["last_seq"] != last {
        fatal!(t, "nothing new yet: {p}, {events:?}");
    }
    say(MINUTE, &["session", "send", id, "--wait", "--message", "say paging works"]);
    let (events, p) = page(&["--after", &last.to_string()]);
    if !json!(events).to_string().contains("paging works")
        || p["has_more_after"] != false
        || p["has_more_before"] != true
    {
        fatal!(t, "what is new: {p}, {events:?}");
    }
    let (events, p) = page(&["--before", &first.to_string(), "--limit", "2"]);
    if events.len() != 2 || p["last_seq"] != first - 1 {
        fatal!(t, "older: {p}, {events:?}");
    }
    say(secs(30), &["session", "events", id, "--limit", "2"]).must_err(t, "events, text", 0, &["earlier: --before"]);
    for args in [
        &["session", "events", id, "--follow"][..],
        &["session", "logs", id],
        &["session", "events", id, "--after", "1", "--before", "3"],
    ] {
        say(secs(30), args).must(t, format_args!("{args:?}"), 2, &[]);
    }

    // Sessions updated just now are listed --since, with their update time.
    let (m, r) = ask(secs(30), &["session", "list", "--since", "5m"]);
    let listed = list(&m["sessions"]).iter().find(|s| s["session_id"] == *id);
    if r.code != 0 || !listed.is_some_and(|s| s["updated_at"].as_str().is_some_and(|at| !at.starts_with("0001"))) {
        fatal!(t, "session list --since 5m: {r:?}");
    }

    // Every machine offline: the lists still answer (exit 0) and name it
    // in offline; what needs the machine fails with unreachable, which
    // may work later.
    w.owner().stop();
    let mut off = Value::Null;
    eventually(t, secs(30), "owner-mac offline", || {
        let (m, r) = ask(secs(30), &["project", "list"]);
        off = m["offline"][0].clone();
        r.code == 0 && list(&m["offline"]).len() == 1 && off["error"] == ""
    });
    if off["machine"] != "owner-mac" || off["last_seen"].is_null() {
        fatal!(t, "offline: {off}");
    }
    let r = say(secs(30), &["project", "list"]);
    let row = Regex::new(r"(?m)^owner-mac/\*\s+-\s+-\s+-\s+offline\s+last seen .* ago$").unwrap();
    if r.code != 0 || !row.is_match(&r.stdout) || !without_inbox_note(&r.stderr).is_empty() {
        fatal!(t, "project list text, owner-mac offline: {r:?}");
    }
    let (m, _) = ask(secs(30), &["session", "list"]);
    if m["exit_code"] != 0 || m["sessions"] != json!([]) || list(&m["offline"]).len() != 1 {
        fatal!(t, "session list, owner-mac offline: {m}");
    }
    let r = say(secs(30), &["session", "list"]);
    r.must(t, "session list text, owner-mac offline", 0, &["offline: owner-mac (last seen "]);
    for args in [
        &["session", "get", id][..],
        &["session", "start", "--project", "owner-mac/demo", "--prompt", "x"],
        &["session", "start", "--project", "demo", "--prompt", "x"],
    ] {
        let (m, r) = ask(secs(30), args);
        let e = &m["error"];
        if r.code != 4
            || e["kind"] != "unreachable"
            || e["retryable"] != true
            || !says(&m, "offline")
            || !text(&e["hint"]).contains("once it is back")
        {
            fatal!(t, "{args:?}, owner-mac offline: {r:?}");
        }
    }

    // Usage errors report the exit code the process exits with.
    let (m, r) = ask(secs(20), &["session", "get"]);
    if r.code != 2 || m["exit_code"] != 2 {
        fatal!(t, "missing argument: {r:?}");
    }
}
