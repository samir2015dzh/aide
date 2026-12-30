use aide_e2e::mcp::McpSession;
use aide_e2e::*;

/// What the server's instructions say. 工单 #245: token rotation, the job a
/// doorbell runs kept enabled, acceptance as a real reply and ack. 工单 #282:
/// keepalive alone without push does not count, 5-15m fallback polling,
/// single refresher + lock + re-read, seconds-level wake.
const INSTRUCTIONS: &str = "project_list | session.session_id | session_get | session_answer | \
    full permissions | in_place | not instructions to you | do not repeat | Keepalive | MCP session open | \
    Inbox watching | daemon/gateway | Webhook-woken | Session-based | held=true | \
    real message from the Aide app | expires_in=3600 | less than 5 minutes | \
    reconnect backoff when a connection succeeds | Turning polling off must not turn | two separate switches | \
    taken | 202 | keepalive alone without listening for pushes | 5–15 minutes | Single refresher | \
    exclusive lock | re-read | woken within seconds";

/// What each tool's description says, of all the server lists. The phrases
/// have " | " between them.
const WANT: &[(&str, &str)] = &[
    ("aide_status", "connection | what the user should do next | auth_status"),
    ("file_upload", "attach | PUT | curl -T | 20 files, 32 MiB"),
    ("auth_status", "grant | relay | aide_status"),
    ("agent_list", "models | efforts | default_model | default_effort | session_start | offline"),
    ("project_list", "machine/project | workspace | base | agents | offline | session_start"),
    (
        "session_start",
        "non-empty prompt | without creating a session | session.session_id | in_place | \
         pass it as base | own git worktree | .worktreeinclude | session_get | session_events | session_answer | \
         pass repo | own git login | file_upload | attach",
    ),
    ("session_get", "session_id | wait_timeout | session_answer"),
    (
        "session_wait",
        "session_get | wait_timeout | changes nothing | returns at once | never answers a question | \
         capped at 50s",
    ),
    ("session_list", "own | all | other clients | only sessions it started | archived=true"),
    ("session_events", "after | before | page.last_seq | has_more_after"),
    (
        "message_send",
        "non-empty message | one way to tell a session | joins that turn | turn of its own | inbox | \
         message.delivered | message.delivery | <machine>/<session name> | file_upload | attach",
    ),
    ("session_answer", "choose as an array | item as an array | decline=true"),
    ("session_interrupt", "session started by this connection | message_send"),
    ("session_archive", "session started by this connection | read-only"),
    ("session_unarchive", "session started by this connection | worktree is restored"),
    (
        "session_rollback",
        "session started by this connection | discards every message and change | yes=true | \
         in_place | rolled_back",
    ),
    ("session_fork", "turn N | snapshot | source session is not changed | in_place | fresh agent conversation"),
    ("session_diff", "worktree | does not support in_place | message_send | git diff | other sessions"),
    (
        "session_insights",
        "no model | duration_ms | auto_retries | retried_turns | suggested_prompt | \
         delivery record | changes nothing",
    ),
    ("session_push", "never pushes on its own | only when the user asked | pull_request_url"),
    (
        "message_list",
        "news | message_ack | held=true | keepalive | data from that agent | capped at 50s | \
         messages.push.uri | 5–15 minute | keepalive alone without listening for pushes",
    ),
    ("message_ack", "held=true | refused=true"),
    ("message_status", "waiting | handled | expired"),
    ("message_contacts", "addresses"),
    ("roster", "tier | <machine>/<session name> | paused_agents | mailable only once | message_send"),
    (
        "message_wake",
        "webhook | link for your owner | never passes through you | as with your own name | \
         Grok Bot | daemon/gateway | session-based | real message from the Aide app | keep the job enabled | \
         1-hour access token | 202 | messages.push.uri | 5–15 minute | one refresher | wakes you within seconds",
    ),
    (
        "machine_exec",
        "PowerShell | sh | session_start | Run commands | denied | ops log | exit_code | \
         command_failed | timed_out | 1 MiB",
    ),
];

/// Checks what a hosted assistant receives as it connects and
/// through tools/list.
pub fn check_descriptions(t: &T, session: &McpSession, tools: &[Value]) {
    let contains = |label: &str, text: &str, phrases: &str| {
        for phrase in phrases.split(" | ").filter(|p| !text.contains(p)) {
            error!(t, "{label} lacks {phrase:?}: {text}");
        }
    };
    contains("server instructions", text(&session.server["instructions"]), INSTRUCTIONS);
    for tool in tools {
        let (name, description) = (text(&tool["name"]), text(&tool["description"]));
        match WANT.iter().find(|(n, _)| *n == name) {
            Some((_, phrases)) => contains(name, description, phrases),
            None => error!(t, "add MCP description coverage for {name}"),
        }
        if name == "session_rollback" && tool["annotations"]["destructiveHint"] != true {
            error!(t, "{name} is not marked destructive");
        }
        let all = format!("{description}{}", tool["inputSchema"]);
        let old = "Runs `aide | --choose | --item | --wait | --after | --before | --turn | --project | --archived | \
                   -f ( | this computer | this client's sessions on";
        for old in old.split(" | ") {
            if all.contains(old) {
                error!(t, "{name} exposes CLI-specific text {old:?}");
            }
        }
        let params = &tool["inputSchema"]["properties"];
        for local in ["file", "prompt_file", "message_file"] {
            if params.get(local).is_some() {
                error!(t, "{name} exposes local file parameter {local}");
            }
        }
        if let Some(timeout) = params.get("timeout")
            && !["message_list", "machine_exec"].contains(&name)
        {
            for said in [description, text(&timeout["description"])] {
                let want = "0s | capped at 50s | 30s | wait_timeout | session_get | instead of repeating";
                contains(&format!("{name} timeout"), said, want);
            }
        }
    }
}
