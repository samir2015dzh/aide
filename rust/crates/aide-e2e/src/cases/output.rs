use std::collections::BTreeSet;

use aide_e2e::*;
use regex::Regex;

/// The kinds of errors that end a command with an exit code.
fn kinds(code: i32) -> &'static [&'static str] {
    match code {
        1 => &["internal"],
        2 => &["usage", "not_found", "invalid_state"],
        3 => &["not_paired", "revoked", "denied"],
        4 => &["unreachable"],
        5 => &[
            "archived",
            "auth",
            "quota",
            "context_overflow",
            "model_unavailable",
            "invalid_request",
            "refused",
            "limit_reached",
            "resume_rejected",
            "timeout",
            "missing_credentials",
            "start_failed",
            "base_ref_unavailable",
            "interrupted",
            "memory_limit",
            "unknown",
        ],
        6 => &["wait_timeout"],
        7 => &["rate_limit", "provider_error", "network", "agent_crashed", "stalled", "busy"],
        8 => &["needs_input"],
        _ => &[],
    }
}

const SESSION_KEYS: &str = "session_id title project machine machine_id project_id agent agent_session_id \
    mode model effort requested workspace branch repo repo_branch status turns current_tool last_message \
    result question last_failure diff_stat usage last_event_seq created_by created_at updated_at state link \
    state_text stale machine_online read_at heartbeat_at heartbeat_age_seconds last_event_at \
    last_event_age_seconds stalled_seconds";

/// Left out when they don't apply (docs/cli-output.md): a session the CLI's
/// agent started has its last turn's receipt (工单 #277).
const OPTIONAL_KEYS: [&str; 4] = ["background_tasks", "expect_pull_request", "unfinished", "receipt"];

const EVENT_TYPES: [&str; 10] = [
    "status",
    "turn_started",
    "user_message",
    "agent_message",
    "tool_call",
    "tool_result",
    "turn_completed",
    "error",
    "question_asked",
    "question_resolved",
];

/// Checks a session's shape and returns it.
#[track_caller]
fn session(t: &T, what: &str, mut doc: Value) -> Value {
    let s = doc["session"].take();
    check_session(t, what, &s);
    s
}

#[track_caller]
fn check_session(t: &T, what: &str, s: &Value) {
    let Some(all) = s.as_object() else { fatal!(t, "{what}: no session: {s}") };
    let keys: BTreeSet<&str> = all.keys().map(String::as_str).filter(|k| !OPTIONAL_KEYS.contains(k)).collect();
    let want: BTreeSet<&str> = SESSION_KEYS.split_whitespace().collect();
    if keys != want {
        fatal!(t, "{what}: session keys {keys:?}, want {want:?}");
    }
    if !s["turns"].is_number() || !s["last_event_seq"].is_number() || !s["usage"]["input_tokens"].is_number() {
        fatal!(t, "{what}: a number that is not one in {s}");
    }
    if let Some(r) = all.get("receipt") {
        let to = r["recipients"].as_array().map_or(&[][..], Vec::as_slice);
        let state = |x: &Value| ["sent", "waiting", "dropped"].iter().any(|s| x["state"] == *s);
        if !r["turn"].is_number() || r["kind"] == "" || to.is_empty() || !to.iter().all(state) {
            fatal!(t, "{what}: receipt {r}");
        }
    }
}

/// Holds every command's JSON to docs/cli-output.md: one document starting
/// with ok, exit_code and error; an error with a kind that matches the exit
/// code; the documented session and event shapes; lowercase values, numbers
/// as numbers, nothing escaped.
pub fn TestCLIOutputContract(t: &T) {
    let args = strings(&["--retry-delay", "50ms"]);
    let w = OwnerMac::with(t, Setup { env: strings(&["AIDE_FAKE_PROVIDERS=1"]), args, ..Setup::default() });
    let raw = Regex::new(r#""(SESSION_STATUS|FAILURE_KIND|WORKSPACE|QUESTION_RESOLUTION|TASK_VISIBILITY)_|\\u003c"#);
    let raw = raw.unwrap();
    // Runs a command with -o json and checks the envelope.
    let doc = |code: i32, args: &[&str]| -> Value {
        let r = w.cli(MINUTE, &concat(args, &["-o", "json"]));
        if r.code != code {
            fatal!(t, "{args:?}: want exit {code}: {r:?}");
        }
        if !r.stdout.starts_with("{\n  \"ok\": ") || !r.stdout.contains("\n  \"exit_code\": ") {
            fatal!(t, "{args:?}: the document does not start with ok, exit_code:\n{}", r.stdout);
        }
        if raw.is_match(&r.stdout) {
            fatal!(t, "{args:?}: a raw enum or an escape in:\n{}", r.stdout);
        }
        let m = json_doc(t, &r);
        let e = &m["error"];
        let right = if code == 0 {
            m["ok"] == true && e.is_null()
        } else {
            let has = |k: &&str| e.get(k).is_some();
            m["ok"] == false
                && ["kind", "message", "hint", "retryable"].iter().all(has)
                && kinds(code).iter().any(|k| e["kind"] == *k)
        };
        if !right {
            fatal!(t, "{args:?}: exit code {code} with ok={} error={e}", m["ok"]);
        }
        m
    };
    let text = |args: &[&str]| w.cli(MINUTE, args);

    doc(0, &["version"]);
    let r = w.cli_as(&concat(&w.cli_env, &["AIDE_OUTPUT=json"]), MINUTE, &["version"]);
    if !r.stdout.starts_with('{') {
        fatal!(t, "AIDE_OUTPUT=json: {r:?}");
    }
    text(&["version", "-o", "yaml"]).must(t, "-o yaml", 2, &[]);
    doc(0, &["auth", "status"]);
    let l = doc(0, &["project", "list"]);
    if l["offline"] != json!([])
        || l["projects"].as_array().map(Vec::len) != Some(1)
        || l["projects"][0]["project"] != "owner-mac/demo"
    {
        fatal!(t, "projects with every machine online: {l}");
    }

    // Text: --wait prints the session exactly as get does; stdout has the
    // data, stderr only the session ID and the error. The owner has not
    // opened the agent's finished turn: done unseen (docs/session-states.md
    // §2).
    let prompt = "write t.txt t\nsay Wrote t.txt.";
    let r = text(&["session", "start", "--project", "demo", "--wait", "--prompt", prompt]);
    let tid = r.stderr.split_whitespace().nth(1).unwrap_or_default();
    let want = format!(
        "session {tid} · done unseen · owner-mac/demo · claude · 1 turn\n\
         changes: 1 file changed, +1 -0 (`aide session diff {tid}`)\n\nWrote t.txt.\n"
    );
    if r.code != 0 || r.stdout != want || r.stderr != format!("session {tid} in owner-mac/demo\n") {
        fatal!(t, "start --wait text: {r:?}");
    }
    let g = text(&["session", "get", tid]);
    if g.stdout != want || !without_inbox_note(&g.stderr).is_empty() {
        fatal!(t, "get differs from --wait: {g:?}");
    }
    let send = |message: &str| text(&["message", "send", "--to", tid, "--wait", "--message", message]);
    let r = send("fail 429 rate limit");
    if r.code != 7
        || !r.stdout.contains("\nfailure: rate_limit: ")
        || !r.stderr.starts_with(&format!("error: session {tid}: rate_limit: "))
        || r.stderr.matches('\n').count() != 1
    {
        fatal!(t, "failed turn text: {r:?}");
    }
    let r = send("ask Env|Where?|staging,prod\nsay ok");
    if r.code != 8
        || !r.stdout.starts_with(&format!("session {tid} · waiting input ·"))
        || !r.stdout.contains("? [Env] Where?\n  1. staging\n")
        || r.stdout.contains("last: ")
        || !r.stderr.starts_with("error: ")
    {
        fatal!(t, "question text: {r:?}");
    }
    let r = text(&["session", "answer", tid, "--choose", "prod", "--wait"]);
    if r.code != 0 || !r.stdout.ends_with("\n\nok\n") {
        fatal!(t, "answer text: {r:?}");
    }
    let r = text(&["session", "list"]);
    if !r.stdout.contains(tid) || !r.stdout.contains("   ok\n") {
        fatal!(t, "list shows the result of an idle session: {r:?}");
    }
    let s = &doc(0, &["session", "get", tid])["session"];
    if s["last_message"] != "" || s["result"] != "ok" {
        fatal!(t, "idle: last_message {}, result {}", s["last_message"], s["result"]);
    }

    // JSON: each command's session, and what is in it.
    let start = |more: &[&str]| doc(0, &[&["session", "start", "--project", "demo"], more].concat());
    let s = session(t, "start --wait", start(&["--wait", "--prompt", "write a.txt a\nsay <done> & ok"]));
    let id = s["session_id"].as_str().unwrap_or_default();
    if s["status"] != "idle"
        || s["result"] != "<done> & ok"
        || s["project"] != "owner-mac/demo"
        || s["workspace"] != "worktree"
        || s["agent_session_id"] == ""
    {
        fatal!(t, "session: {s}");
    }
    session(t, "start", start(&["--prompt", "say bg"]));
    session(t, "get", doc(0, &["session", "get", id]));
    for s in doc(0, &["session", "list"])["sessions"].as_array().or_fatal(t, "no sessions listed") {
        check_session(t, "list", s);
    }
    let send = |code, message: &str| doc(code, &["session", "send", id, "--wait", "--message", message]);
    let s = session(t, "failed turn", send(7, "fail 429 rate limit"));
    if s["last_failure"]["kind"] != "rate_limit" || s["last_failure"]["retryable"] != true {
        fatal!(t, "last_failure: {}", s["last_failure"]);
    }
    let s = session(t, "question", send(8, "ask Env|Where?|staging,prod\nsay ok"));
    if s["question"]["items"].as_array().map(Vec::len) != Some(1)
        || s["status"] != "waiting_input"
        || s["last_message"] != ""
    {
        fatal!(t, "question: {s}");
    }
    session(t, "answer", doc(0, &["session", "answer", id, "--choose", "prod", "--wait"]));
    let evs = doc(0, &["session", "events", id, "--limit", "1000"]);
    for e in evs["events"].as_array().or_fatal(t, "no events") {
        let known = EVENT_TYPES.iter().any(|x| e["type"] == *x);
        if !e["seq"].is_number() || e["ts"].is_null() || e["turn"].is_null() || !known {
            fatal!(t, "event: {e}");
        }
    }
    let page = &evs["page"];
    if page["has_more_before"] != false || page["has_more_after"] != false {
        fatal!(t, "page: {page}");
    }
    let d = &doc(0, &["session", "diff", id])["diff"];
    if !d["patch"].as_str().is_some_and(|p| p.contains("a.txt")) || d["stat"]["files_changed"] != 1 {
        fatal!(t, "diff: {d}");
    }

    // Errors: each its kind, and what to do.
    let fails = |code, args: &[&str], kind: &str, hint: &str| {
        let e = doc(code, args)["error"].take();
        if e["kind"] != kind || !e["hint"].as_str().is_some_and(|h| h.contains(hint)) {
            fatal!(t, "{args:?}: {e}");
        }
    };
    doc(2, &["session", "get"]); // usage
    doc(2, &["session", "get", "s_zzzzzzzz_x"]); // not_found
    fails(2, &["session", "start", "--project", "nosuch", "--prompt", "x"], "not_found", "");
    doc(2, &["session", "answer", id, "--text", "x"]); // invalid_state: no question
    session(t, "archive", doc(0, &["session", "archive", id]));
    fails(2, &["session", "send", id, "--message", "x"], "invalid_state", "unarchive");
    session(t, "unarchive", doc(0, &["session", "unarchive", id]));
    let l = &doc(0, &["auth", "logout"])["logout"];
    if l["removed"] != true || l["identity"].is_null() {
        fatal!(t, "logout: {l}");
    }
    fails(3, &["project", "list"], "not_paired", "aide auth login");
}
