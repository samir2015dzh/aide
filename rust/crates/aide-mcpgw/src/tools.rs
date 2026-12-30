//! The MCP tools: each CLI command a tool, run
//! for the caller's connection in this process and answering with the
//! command's JSON document; and aide_status, message_wake and file_upload,
//! the gateway's own.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use aide_cli::{Tool, ToolParam};

use crate::descriptions_text::{MESSAGE_WAIT_DESCRIPTION, SESSION_WAIT_TIMEOUT, TOOL_DESCRIPTIONS, WAIT_DESCRIPTION};
use crate::gateway::Gateway;
use crate::goval::{Val, val_obj};
use crate::mcp::{CallResult, Tool as McpTool};
use crate::store::{Connection, STATE_ACTIVE};
use crate::uploads::{ATTACH_DESCRIPTION, UPLOAD_LIMITS, attach_tools};

/// `instructions`: what the server tells the agent at initialize.
pub(crate) const INSTRUCTIONS: &str = include_str!("instructions.txt");

/// The commands that change nothing.
const READ_ONLY: &[&str] = &[
    "auth_status",
    "agent_list",
    "project_list",
    "session_get",
    "session_wait",
    "session_list",
    "session_events",
    "session_diff",
    "session_insights",
    "message_status",
    "message_contacts",
];

/// `maxWait`: a waiting call stays under proxies' idle limits.
const MAX_WAIT: &str = "50s";
const MAX_WAIT_NANOS: i64 = 50_000_000_000;

fn security_meta() -> Val {
    val_obj! {"securitySchemes" => Val::Arr(vec![val_obj!{"type" => "oauth2"}])}
}

/// ToolAnnotations as the SDK writes them.
#[derive(Clone, Default)]
pub(crate) struct Annotations {
    pub destructive: Option<bool>,
    pub open_world: Option<bool>,
    pub read_only: bool,
}

fn wake_annotations() -> Annotations {
    Annotations { destructive: Some(false), open_world: Some(true), read_only: false }
}

fn annotations(t: &Tool) -> Annotations {
    if READ_ONLY.contains(&t.name.as_str()) {
        return Annotations { read_only: true, ..Default::default() };
    }
    let destructive =
        matches!(t.name.as_str(), "session_interrupt" | "session_archive" | "session_rollback" | "machine_exec");
    Annotations { destructive: Some(destructive), open_world: Some(true), read_only: false }
}

fn tool_description(t: &Tool) -> String {
    let mut desc = TOOL_DESCRIPTIONS
        .iter()
        .find(|(n, _)| *n == t.name)
        .map(|(_, d)| d.to_string())
        .unwrap_or_else(|| t.description.clone());
    match t.name.as_str() {
        "session_start" | "message_send" | "session_answer" => {
            desc += "\n\n";
            desc += WAIT_DESCRIPTION;
        }
        "message_list" => {
            desc += "\n\n";
            desc += MESSAGE_WAIT_DESCRIPTION;
        }
        _ => {}
    }
    if attach_tools(&t.name) {
        desc += "\n\n";
        desc += ATTACH_DESCRIPTION;
    }
    desc
}

fn parameter_description(t: &Tool, p: &ToolParam) -> String {
    let n = t.name.as_str();
    let s = |x: &str| Some(x.to_string());
    let d = match p.name.as_str() {
        "project" => s(
            "Where to work: a machine/project address from project_list, or a project name if unique across machines (or pass repo instead)",
        ),
        "agent" if n == "agent_list" => s("Only this coding agent (for example claude or codex)"),
        "agent" => s("Coding agent name from the project's agents in project_list (for example claude or codex)"),
        "model" => s(
            "Model to run: an id from the agent's models in agent_list (default: the agent's default_model there). A model the agent does not offer there fails with the ones it does",
        ),
        "effort" => s(
            "Reasoning effort: one of the model's efforts in agent_list (default: the agent's default_effort there). One the model does not take fails with the ones it does",
        ),
        "mode" => s(
            "Session mode (an ACP agent's permission preset): one of the agent's modes in agent_list (default: the agent's default_mode there). One the agent does not offer fails with the ones it does",
        ),
        "base" => s(
            "Branch, tag or commit the session's worktree is checked out from (worktree projects only; default: the project's base from project_list); one the machine's repository lacks is fetched from its remote",
        ),
        "repo" => s(
            "Instead of project: a GitHub repository to work in (owner/repo or its URL), which the machine clones, or fetches again, with its own git login; one it cannot reach fails without creating a session",
        ),
        "branch" => {
            s("With repo: the branch the session's worktree starts from (default: the repository's default branch)")
        }
        "machine" if n == "session_start" => s(
            "With repo: the machine to work on, by name or id as project_list shows them (default: the only one online)",
        ),
        "machine" if n == "machine_exec" => {
            s("The machine to run it on: its name (or id), as project_list shows it before the slash")
        }
        "prompt" => {
            s("Required non-empty prompt text; omitting it or passing an empty string does not create a session")
        }
        "message" => s("Required non-empty message text"),
        "choose" => s("Array of option labels or numbers to pick (multiple entries for multi-select)"),
        "item" => s("Array of answers for a multi-part question, each formatted as <header or id>=<option or text>"),
        "question_timeout" => s(
            "How long the agent waits for answers to its questions before continuing alone; 0s means nobody will answer, not unlimited waiting",
        ),
        "command" if n == "machine_exec" => {
            s("Required: the command line, run by PowerShell on a Windows machine and by sh on others")
        }
        "workdir" if n == "machine_exec" => s(r#"Where it runs: "~/app" or a full path (default: the home folder)"#),
        "timeout" if n == "machine_exec" => s(
            "How long the command may run before it is ended, a duration such as 30s; omitted or 0s: 60s; at most 10m",
        ),
        "timeout" if n == "message_list" => s(MESSAGE_WAIT_DESCRIPTION),
        "timeout" if n == "session_wait" => s(SESSION_WAIT_TIMEOUT),
        "timeout" => Some(format!(
            "{WAIT_DESCRIPTION} With wait=false, a positive timeout still limits the call; omitted or 0s adds no deadline."
        )),
        "yes" if n == "session_rollback" => {
            s("Must be true: confirms the user agreed that every message and change after the turn is discarded")
        }
        "wait" if n == "message_list" => s("Wait until a message arrives (at most 50s); otherwise return at once"),
        "wait" if n == "message_send" => s(
            "Wait until the agent has handled every message sent so far; otherwise return immediately and poll session_get",
        ),
        "wait" => {
            s("Wait until the turn finishes and return its result; otherwise return immediately and poll session_get")
        }
        _ => None,
    };
    d.unwrap_or_else(|| p.help.clone())
}

/// `inputSchema`: a tool's parameters as JSON Schema, keys sorted as a
/// Go map's are.
fn input_schema(t: &Tool) -> Val {
    let param = |p: &ToolParam| {
        let mut desc = parameter_description(t, p);
        if !p.default.is_empty() && !matches!(p.default.as_str(), "false" | "0" | "[]") {
            desc += &format!(" (default {})", p.default);
        }
        match p.kind.as_str() {
            "duration" => val_obj! {"type" => "string", "description" => desc + "; a duration such as 30s or 5m"},
            "array" => val_obj! {"type" => "array", "items" => val_obj!{"type" => "string"}, "description" => desc},
            k => val_obj! {"type" => k, "description" => desc},
        }
    };
    let mut props = BTreeMap::new();
    let mut required = Vec::new();
    if let Some(a) = &t.arg {
        props.insert(a.name.clone(), param(a));
        required.push(Val::Str(a.name.clone()));
    }
    for p in t.params.iter().flatten() {
        props.insert(p.name.clone(), param(p));
        if p.required {
            required.push(Val::Str(p.name.clone()));
        }
    }
    if attach_tools(&t.name) {
        props.insert(
            "attach".into(),
            val_obj! {"type" => "array", "items" => val_obj!{"type" => "string"},
            "description" => format!("Files to attach: ids file_upload returned, once their bytes were PUT to its url ({UPLOAD_LIMITS})")},
        );
    }
    val_obj! {"type" => "object", "properties" => Val::Obj(props), "required" => Val::Arr(required), "additionalProperties" => false}
}

/// What a tool call runs.
#[derive(Clone)]
pub(crate) enum Handler {
    Status,
    Wake,
    Upload,
    Cli(Arc<Tool>),
}

/// The server's tools, sorted by name as the SDK lists them.
pub(crate) fn tools() -> Vec<McpTool> {
    let mut out = vec![
        McpTool {
            name: "aide_status".into(),
            title: "Aide status".into(),
            description: "Check this app's connection to Aide and what the user should do next, if anything. Use this first when connecting or when project_list is empty. Also includes auth details; use auth_status for focused identity, grant and relay diagnostics.".into(),
            input_schema: val_obj! {"type" => "object", "additionalProperties" => false, "properties" => val_obj!{
                "as" => val_obj!{"type" => "string", "description" => "your own bot's or chat's name, when several share this connection: the status of its doorbell"},
            }},
            annotations: Annotations { read_only: true, ..Default::default() },
            meta: security_meta(),
            handler: Handler::Status,
        },
        McpTool {
            name: "message_wake".into(),
            title: "Be woken when messages arrive".into(),
            description: crate::doorbells::WAKE_DESCRIPTION.into(),
            input_schema: val_obj! {"type" => "object", "additionalProperties" => false, "properties" => val_obj!{
                "as" => val_obj!{"type" => "string", "description" => "your own bot's or chat's name, when several share this connection"},
                "url" => val_obj!{"type" => "string", "description" => "your endpoint's https URL, when it is yours to give (your own server): your owner then only approves it"},
                "authorization" => val_obj!{"type" => "string", "description" => "the Authorization value your endpoint expects, only if you have no Aide CLI there: `aide message wake --authorization-file` reads it from a file and keeps it out of your model"},
                "signing_secret" => val_obj!{"type" => "string", "description" => "the Standard Webhooks signing secret (whsec_…) your endpoint checks rings with, if it refuses unsigned ones; best given with `aide message wake --signing-secret-file`"},
            }},
            annotations: wake_annotations(),
            meta: security_meta(),
            handler: Handler::Wake,
        },
        McpTool {
            name: "file_upload".into(),
            title: "Upload a file to attach".into(),
            description: format!("Get an address to upload one file to, for attach of session_start or message_send (工单 #240). {ATTACH_DESCRIPTION} The address takes one file and lasts 30 minutes."),
            input_schema: val_obj! {"type" => "object", "additionalProperties" => false, "required" => Val::Arr(vec!["name".into()]), "properties" => val_obj!{
                "name" => val_obj!{"type" => "string", "description" => "the file's name, with its extension (screenshot.png, build.log): the agent sees it by this name"},
            }},
            annotations: wake_annotations(),
            meta: security_meta(),
            handler: Handler::Upload,
        },
    ];
    for t in aide_cli::tools() {
        out.push(McpTool {
            name: t.name.clone(),
            title: String::new(),
            description: tool_description(&t),
            input_schema: input_schema(&t),
            annotations: annotations(&t),
            meta: security_meta(),
            handler: Handler::Cli(Arc::new(t)),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// `failure`: a document in the CLI's shape for a call that did not run.
pub(crate) fn failure(code: i64, kind: &str, message: &str, hint: &str, retryable: bool) -> String {
    val_obj! {"ok" => false, "exit_code" => code,
    "error" => val_obj!{"kind" => kind, "message" => message, "hint" => hint, "retryable" => retryable}}
    .indented()
}

fn error_kind_of(doc: &str) -> String {
    Val::parse(doc.as_bytes())
        .and_then(|d| d.get("error").and_then(|e| e.get("kind")).map(|k| k.str().to_string()))
        .unwrap_or_default()
}

fn agent_title(a: &str) -> Option<&'static str> {
    Some(match a {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "gemini" => "Gemini CLI",
        "cursor" => "Cursor Agent",
        "copilot" => "GitHub Copilot",
        "qwen" => "Qwen Code",
        _ => return None,
    })
}

/// `sessionSummary`: where a session stands, in a sentence.
fn session_summary(s: &Val) -> String {
    let str = |k: &str| s.get(k).map(|v| v.str().to_string()).unwrap_or_default();
    let agent = agent_title(&str("agent")).map(String::from).unwrap_or_else(|| str("agent"));
    if agent.is_empty() || str("machine").is_empty() {
        return String::new();
    }
    let place = format!("in project {} on {}", str("project_id"), str("machine"));
    match str("status").as_str() {
        "idle" => {
            if matches!(s.get("last_failure"), Some(Val::Obj(_))) {
                return format!("{agent} stopped {place} without finishing: see session.last_failure.");
            }
            format!("{agent} finished {place}: its reply is session.result.")
        }
        "waiting_input" => format!("{agent} {place} asks a question: see session.question."),
        "crashed" => format!("{agent} stopped {place}: see session.last_failure."),
        _ => format!("{agent} is working {place}. Its result comes to you as a message when it is done."),
    }
}

/// `withSummary`.
fn with_summary(doc: String) -> String {
    let Some(mut d) = Val::parse(doc.as_bytes()) else { return doc };
    let Some(s @ Val::Obj(_)) = d.get("session") else { return doc };
    let sum = session_summary(s);
    if let Some(o) = d.as_obj_mut() {
        if !sum.is_empty() {
            o.insert("summary".into(), Val::Str(sum));
        }
    } else {
        return doc;
    }
    d.indented()
}

/// `withHint`.
fn with_hint(doc: String, hint: &str) -> String {
    let Some(mut d) = Val::parse(doc.as_bytes()) else { return doc };
    if !matches!(d, Val::Obj(_)) {
        return doc;
    }
    if let Some(Val::Obj(e)) = d.get_mut("error") {
        e.insert("hint".into(), Val::Str(hint.into()));
    }
    d.indented()
}

/// `capWait`: --wait stays under maxWait.
fn cap_wait(t: &Tool, values: &mut serde_json::Map<String, serde_json::Value>) {
    let wait = values.get("wait").and_then(|v| v.as_bool()).unwrap_or(false);
    if !wait && t.name != "session_wait" {
        return;
    }
    if !t.params.iter().flatten().any(|p| p.name == "timeout") {
        return;
    }
    let s = values.get("timeout").and_then(|v| v.as_str()).unwrap_or("");
    match aide_cli::godur::parse(s) {
        Ok(d) if d > 0 && d <= MAX_WAIT_NANOS => {}
        _ => {
            values.insert("timeout".into(), MAX_WAIT.into());
        }
    }
}

// ---------------------------------------------------------------------------
// Rate limits per connection: 120 calls a minute, 20 sessions an hour.

#[derive(Default)]
pub(crate) struct Window {
    calls: Vec<i64>,
    start: Vec<i64>,
}

#[derive(Default)]
pub(crate) struct Limits(Mutex<HashMap<String, Window>>);

impl Limits {
    /// `limit`: why the call may not run now, or "".
    pub(crate) fn check(&self, id: &str, start: bool, now: i64) -> &'static str {
        let mut m = self.0.lock().unwrap();
        let w = m.entry(id.to_string()).or_default();
        w.calls.retain(|t| now - t < 60_000);
        w.start.retain(|t| now - t < 3_600_000);
        if w.calls.len() >= 120 {
            return "too many calls: at most 120 a minute per connection";
        }
        if start && w.start.len() >= 20 {
            return "too many sessions started: at most 20 an hour per connection";
        }
        w.calls.push(now);
        if start {
            w.start.push(now);
        }
        ""
    }

    /// An ended connection's window goes.
    pub(crate) fn delete(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }

    /// `sweepLimits`: the windows with nothing left in them go.
    pub(crate) fn sweep(&self, now: i64) {
        self.0.lock().unwrap().retain(|_, w| {
            let idle =
                w.calls.last().is_none_or(|t| now - t >= 60_000) && w.start.last().is_none_or(|t| now - t >= 3_600_000);
            !idle
        });
    }
}

impl Gateway {
    /// Runs a tool for the connection the token named.
    pub(crate) async fn call_tool(self: &Arc<Self>, h: &Handler, conn_id: &str, args: Option<&[u8]>) -> CallResult {
        let c = match self.connection_of(conn_id).await {
            Ok(c) => c,
            Err(e) => return CallResult::doc(failure(1, "internal", &e, "", true)),
        };
        match h {
            Handler::Status => self.status_tool(&c, args).await,
            Handler::Wake => self.wake_tool(&c, args).await,
            Handler::Upload => self.upload_tool(&c, args),
            Handler::Cli(t) => self.cli_tool(t, &c, args).await,
        }
    }

    /// `connectionOf`: the caller's connection, used.
    pub(crate) async fn connection_of(self: &Arc<Self>, id: &str) -> Result<Connection, String> {
        if id.is_empty() {
            return Err("no connection for this token".into());
        }
        let c = self.db.get_connection(id).map_err(|e| e.to_string())?.ok_or("no connection for this token")?;
        self.touch(&c).await;
        Ok(c)
    }

    async fn cli_tool(self: &Arc<Self>, t: &Tool, c: &Connection, args: Option<&[u8]>) -> CallResult {
        if c.state != STATE_ACTIVE {
            return CallResult::doc(failure(3, "revoked", &crate::connections::status_next(c), "", false));
        }
        let why = self.limits.check(&c.id, t.name == "session_start", self.now());
        if !why.is_empty() {
            return CallResult::doc(failure(7, "rate_limit", why, "wait a little, then try again", true));
        }
        let mut values = serde_json::Map::new();
        if let Some(a) = args.filter(|a| !a.is_empty()) {
            match serde_json::from_slice::<serde_json::Value>(a) {
                Ok(serde_json::Value::Object(m)) => values = m,
                Ok(serde_json::Value::Null) => {}
                _ => return CallResult::doc(failure(2, "usage", "the arguments are not a JSON object", "", false)),
            }
        }
        cap_wait(t, &mut values);
        let (files, file_args) = match self.attach_args(&c.id, t, &mut values) {
            Ok(x) => x,
            Err(e) => return CallResult::doc(failure(2, "usage", &e, "", false)),
        };
        let mut argv = match t.args(&values) {
            Ok(a) => a,
            Err(e) => return CallResult::doc(failure(2, "usage", &e, "", false)),
        };
        let at = t.path.len().min(argv.len());
        argv.splice(at..at, file_args);
        let id = match self.identity(c).await {
            Ok(id) => id,
            Err(e) => return CallResult::doc(failure(1, "internal", &e, "", true)),
        };
        let opts = self.exec_options(c, id, true);
        let (mut doc, code) = aide_cli::exec(opts, &argv).await;
        self.sent(&files, code);
        if code == 0 && (t.name == "session_start" || t.name == "session_answer") {
            doc = with_summary(doc);
        }
        if error_kind_of(&doc) == "revoked" {
            // The owner revoked it (or its grant expired): the connection
            // ends, and the app has to connect again to ask anew.
            let _ = self.end_connection(&c.id, crate::store::STATE_REVOKED, "revoked by the owner").await;
            doc = with_hint(
                doc,
                "the owner revoked this connection, or its access expired: connect the app to Aide again, logging in with the account",
            );
        }
        CallResult { text: doc, is_error: code != 0 }
    }

    /// The CLI's options for a call of the connection's.
    pub(crate) fn exec_options(
        self: &Arc<Self>,
        c: &Connection,
        id: aide_cli::Identity,
        with_peer: bool,
    ) -> aide_cli::ExecOptions {
        let (g, conn) = (Arc::downgrade(self), c.id.clone());
        let adopted: aide_cli::Adopted = Arc::new(move |rc, grant| {
            if let Some(g) = g.upgrade() {
                let conn = conn.clone();
                tokio::spawn(async move { g.adopted(&conn, rc, grant).await });
            }
        });
        let inbox_registered = with_peer.then(|| self.inbox_registered(&c.id));
        aide_cli::ExecOptions {
            identity: id,
            connector: self.relay.connector(),
            peer: with_peer.then(|| self.peer(&c.id)),
            adopted: Some(adopted),
            inbox_registered,
        }
    }

    /// `statusTool`: aide_status.
    async fn status_tool(self: &Arc<Self>, c: &Connection, args: Option<&[u8]>) -> CallResult {
        let why = self.limits.check(&c.id, false, self.now());
        if !why.is_empty() {
            return CallResult::doc(failure(7, "rate_limit", why, "wait a little, then try again", true));
        }
        #[derive(serde::Deserialize, Default)]
        struct Args {
            #[serde(default, rename = "as")]
            as_: Option<serde_json::Value>,
        }
        let a: Args = args.and_then(|a| serde_json::from_slice(a).ok()).unwrap_or_default();
        let as_ = a.as_.as_ref().and_then(|v| v.as_str()).unwrap_or("");
        let name = match crate::doorbells::wake_name(as_) {
            Ok(n) => n,
            Err(e) => return CallResult::doc(failure(2, "usage", &e, "", false)),
        };
        let mut out = BTreeMap::new();
        out.insert("ok".to_string(), Val::Bool(true));
        out.insert("exit_code".into(), Val::Num(0.0));
        out.insert("error".into(), Val::Null);
        // Status is a struct: state, then next.
        let mut status = String::from("{\"state\":");
        crate::goval::write_string(&mut status, &c.state);
        status += ",\"next\":";
        crate::goval::write_string(&mut status, &crate::connections::status_next(c));
        status.push('}');
        out.insert("status".into(), Val::Raw(status));
        if !name.is_empty() {
            out.insert("as".into(), Val::Str(name.clone()));
        }
        if c.state == STATE_ACTIVE {
            let mut msgs = self.doorbell_status(c, &name);
            if let Val::Obj(m) = &mut msgs {
                m.insert("push".into(), self.push_status(c, &name));
            }
            out.insert("messages".into(), msgs);
            out.insert("onboarding".into(), val_obj! {
                "keepalive" => "Keep one MCP session open and send a request at least every 5 minutes (an MCP ping or any tool call); each keeps you online for 10 minutes. Your access token lasts 1 hour (expires_in=3600) and refresh tokens rotate (single-retry 60s window; reusing a rotated token revokes the whole token family): once less than 5 minutes are left before expires_at, refresh it and reopen the session (and push subscription) with the new token rather than being cut off every hour; allow only one refresher per token store (if multiple processes share a store, acquire an exclusive lock and re-read the latest stored token before refreshing); reset your reconnect backoff when a connection succeeds.",
                "inbox_watch" => "Wire push watching and state which you use (keepalive alone without listening for pushes does not count as connected), the first your platform can do: (1) first choice, the webhook doorbell via message_wake, for any platform with an HTTPS endpoint reachable from Aide's relay (public, or on the owner's tailnet) (a webhook-woken routine such as a Grok Bot's, or a daemon/gateway with a server of its own): woken within seconds, no empty polling; equally first, an MCP client that keeps its connection open and speaks MCP 2026-07-28 or later: subscribe to messages.push.uri (subscriptions/listen) so incoming inbox messages and session turn completions push notifications/resources/updated within seconds; polling is only a low-frequency fallback (every 5-15 minutes calling message_list); (2) else internal cron on a daemon/gateway calling message_list; (3) last resort, for a session-based platform that can do neither: an external poll hook calling message_list on unseen ids. Acknowledge handled items with message_ack (held=true when kept for the owner). Turning polling off must not turn handling off: a job your doorbell runs stays enabled, with only its schedule off.",
                "acceptance" => "Not done until the owner sends a real message from the Aide app and you are woken within seconds with no other channel reminding you, pick it up, reply and message_ack it (message_status: handled). Showing online, a taken status or a 202 from your endpoint do not count. Check again with a real message after changing any keepalive, wake or schedule setting.",
            });
            if let Ok(id) = self.identity(c).await {
                let opts = self.exec_options(c, id, false);
                let (doc, _) = aide_cli::exec(opts, &["auth".to_string(), "status".to_string()]).await;
                if let Some(Val::Obj(_)) = Val::parse(doc.as_bytes()) {
                    // Go keeps the document's auth as it came (a RawMessage),
                    // null when it had none.
                    let raw = crate::goval::raw_member(doc.as_bytes(), "auth").and_then(crate::goval::compact);
                    out.insert("auth".into(), raw.map(Val::Raw).unwrap_or(Val::Null));
                }
            }
        }
        CallResult::doc(Val::Obj(out).indented())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_call_stays_under_proxies_limits() {
        for t in aide_cli::tools() {
            assert!(TOOL_DESCRIPTIONS.iter().any(|(n, _)| *n == t.name), "{} has no description for MCP", t.name);
            if !matches!(t.name.as_str(), "session_start" | "message_send" | "session_answer") {
                continue;
            }
            for (given, want) in [("", "50s"), ("0s", "50s"), ("30s", "30s"), ("50s", "50s"), ("60s", "50s")] {
                let mut v = serde_json::Map::from_iter([("wait".to_string(), true.into())]);
                if !given.is_empty() {
                    v.insert("timeout".into(), given.into());
                }
                cap_wait(&t, &mut v);
                assert_eq!(v["timeout"], want, "{} {given:?}", t.name);
            }
        }
    }
}
