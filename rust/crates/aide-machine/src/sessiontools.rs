//! `sessiontools.go`: the sessions' own tools (docs/agent-messages.md
//! §7.4). aided listens on a Unix socket only its user can reach; each
//! session's coding agent starts `aided message-mcp` with a token naming
//! its session, and asks aided through it.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use aide_base::goquote::quote;
use aide_identity::{ContactInfo, normalize_name};
use aide_proto::aide::inbox::v1::{Address, Message};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{ListAgentTodosRequest, MessageSent, SessionEvent, UpsertAgentTodoRequest};
use buffa::MessageField;

use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::defaults::DSH_AGENT;
use crate::news::inbox_address;
use crate::sessionmeta::go_marshal;
use crate::store::{Project, SessionRow};
use crate::{Machine, Result, plain};

/// `sessionTools`: the socket and the sessions' tokens.
#[derive(Default)]
pub(crate) struct SessionTools {
    path: String,
    /// token → session id.
    tokens: HashMap<String, String>,
    /// session id → token.
    by_id: HashMap<String, String>,
}

/// `ToolRequest`: what `aided message-mcp` asks of aided.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ToolRequest {
    pub(crate) token: String,
    pub(crate) to: String,
    pub(crate) text: String,
    pub(crate) subject: String,
    pub(crate) reply_to: String,
    // A managed workspace's request (workspacereq.go).
    pub(crate) kind: String,
    pub(crate) item: String,
    pub(crate) version: String,
    pub(crate) source: String,
    pub(crate) repo: String,
    pub(crate) purpose: String,
    pub(crate) scope: String,
    pub(crate) rollback: String,
    pub(crate) request_id: String,
    pub(crate) tool: String,
    pub(crate) path: String,
    // Agent Todos (#268).
    pub(crate) todo_id: String,
    pub(crate) title: String,
    pub(crate) note: String,
    pub(crate) done: Option<bool>,
}

fn no(b: &bool) -> bool {
    !*b
}

/// `ToolWhoAmI`: the session a token names.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct ToolWhoAmI {
    pub(crate) session: String,
    pub(crate) machine: String,
    pub(crate) requester: String,
    #[serde(rename = "requester_address")]
    pub(crate) requester_id: String,
    /// The session is in a managed workspace whose requests go through
    /// Aide (workspacereq.go).
    #[serde(rename = "workspace_channel", skip_serializing_if = "no")]
    pub(crate) channel: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) agent: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) work_dir: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) project_dir: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) mode: String,
    #[serde(skip_serializing_if = "no")]
    pub(crate) allow_write: bool,
    #[serde(skip_serializing_if = "no")]
    pub(crate) allow_verify: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) spill_dir: String,
}

/// A workspace request as Go's encoding/json writes the message
/// (protoc-gen-go's `json:"name,omitempty"` tags): what the session's
/// tools read.
fn request_json(w: &aide_proto::aide::session::v1::WorkspaceRequest) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    for (k, v) in [
        ("request_id", &w.request_id),
        ("kind", &w.kind),
        ("status", &w.status),
        ("from", &w.from),
        ("from_name", &w.from_name),
        ("item", &w.item),
        ("version", &w.version),
        ("source", &w.source),
        ("repo", &w.repo),
        ("purpose", &w.purpose),
        ("scope", &w.scope),
        ("rollback", &w.rollback),
        ("note", &w.note),
        ("coordinator", &w.coordinator),
        ("provisioner", &w.provisioner),
        ("message_id", &w.message_id),
    ] {
        if !v.is_empty() {
            m.insert(k.into(), v.clone().into());
        }
    }
    m.into()
}

/// `ToolContact`: one of the owner's agents.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct ToolContact {
    pub(crate) name: String,
    pub(crate) address: String,
    pub(crate) kind: String,
    pub(crate) takes_messages: String,
    /// The names under it with a doorbell: <name>/<woken name>.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) woken: Vec<String>,
}

/// `ToolSent`: the message as it went.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct ToolSent {
    pub(crate) message_id: String,
    pub(crate) to: String,
    pub(crate) name: String,
}

/// The agent of list a session's message to `to` is for, and the name
/// under it ("" for none). An agent goes by its address or its name, maybe
/// with a name under it: "Grok Bot/tech-demos", "c_…/tech-demos"
/// (docs/agent-names.md §5); "@name" is a woken name, under one agent.
fn agent_for(to: &str, list: &[ContactInfo], woken: &HashMap<String, Vec<String>>) -> Result<(ContactInfo, String)> {
    let mut to = to.to_string();
    let bad_name = |to: &str, e| plain(format!("{}: {e}", quote(to)));
    if let Some(handle) = to.strip_prefix('@') {
        let name = normalize_name(handle).map_err(|e| bad_name(&to, e))?;
        let hits: Vec<_> = woken.iter().filter(|(_, names)| names.contains(&name)).collect();
        let [(inbox, _)] = hits[..] else {
            return Err(plain(format!(
                "@{name} is a woken name of {} agents: write <agent>/{name} (see message_contacts)",
                hits.len()
            )));
        };
        to = format!("{inbox}/{name}");
    }
    let (mut agent, mut conv) = (to.as_str(), String::new());
    if let Some((a, c)) = to.rsplit_once('/')
        && !list.iter().any(|c| c.name == to)
    {
        agent = a;
        conv = normalize_name(c).map_err(|e| bad_name(&to, e))?;
    }
    let found: Vec<_> =
        list.iter().filter(|c| c.inbox == agent || !agent.starts_with("c_") && c.name == agent).collect();
    match found[..] {
        [c] => Ok((c.clone(), conv)),
        [] => Err(plain(format!("no agent {} among the owner's: see message_contacts", quote(agent)))),
        _ => Err(plain(format!(
            "{} agents are called {}: give an address from message_contacts",
            found.len(),
            quote(agent)
        ))),
    }
}

/// `ToolTodo`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct ToolTodo {
    pub(crate) todo_id: String,
    pub(crate) title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) note: String,
    pub(crate) done: bool,
}

/// What a tool answers: JSON, or the error it says.
type ToolResult = Result<serde_json::Value>;

fn json(v: impl Serialize) -> ToolResult {
    serde_json::to_value(v).map_err(plain)
}

/// `sessionWritePolicy`: whether the session's agent may write its files,
/// and run what verifies them.
pub(crate) fn session_write_policy(r: &SessionRow, proj: Option<&Project>, info: &aide_provider::Info) -> (bool, bool) {
    use aide_provider::{PRESET_FULL_ACCESS as FULL, PRESET_WORKSPACE_WRITE as WRITE};
    let of = |m: &str| (m == WRITE || m == FULL, m == FULL);
    match r.agent.as_str() {
        "claude" => {
            let mode = if r.mode.is_empty() { aide_provider::claude::DEFAULT_MODE } else { &r.mode };
            let mut tier = aide_provider::claude::tier(mode).to_string();
            let c = crate::defaults::claude_ceiling(&r.agent, proj);
            if !c.is_empty() && !aide_provider::claude::within(&tier, &c) {
                tier = c;
            }
            of(&tier)
        }
        "codex" => {
            if r.mode.is_empty() {
                return (true, true);
            }
            of(&r.mode)
        }
        "antigravity" => of(if r.mode.is_empty() { WRITE } else { &r.mode }),
        a if a == DSH_AGENT => {
            let mut m = r.mode.clone();
            if m.is_empty()
                && let Some(p) = proj
            {
                m = p.dsh_preset.clone();
            }
            if m.is_empty() {
                m = info.own.mode.clone();
            }
            of(&m)
        }
        _ => {
            let m = if r.mode.is_empty() { info.own.mode.clone() } else { r.mode.clone() };
            if m.is_empty() && info.modes.is_empty() {
                return (true, false);
            }
            of(&m)
        }
    }
}

fn token() -> String {
    use rand_core::RngCore as _;
    let mut b = [0u8; 24];
    rand_core::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Go's `json.NewEncoder(w).Encode(v)`: JSON, HTML escaped, and a newline.
fn encoded(v: &impl Serialize) -> Bytes {
    let mut b = go_marshal(v);
    b.push(b'\n');
    Bytes::from(b)
}

fn respond(status: StatusCode, content_type: &str, body: Bytes) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(body));
    *r.status_mut() = status;
    r.headers_mut().insert(http::header::CONTENT_TYPE, http::HeaderValue::from_str(content_type).unwrap());
    r
}

/// Go's `http.Error`.
fn http_error(status: StatusCode, msg: &str) -> Response<Full<Bytes>> {
    let mut r = respond(status, "text/plain; charset=utf-8", Bytes::from(format!("{msg}\n")));
    r.headers_mut().insert("x-content-type-options", http::HeaderValue::from_static("nosniff"));
    r
}

impl Machine {
    fn tools(&self) -> std::sync::MutexGuard<'_, SessionTools> {
        self.m3_7.tools.lock().unwrap()
    }

    /// `serveSessionTools`: listens until ctx is cancelled.
    pub(crate) async fn serve_session_tools(self: Arc<Self>, ctx: CancellationToken) {
        let path = aide_base::paths::tools(&self.cfg.data_dir.to_string_lossy(), &self.machine_id);
        let ln = match aide_local::listen(&path) {
            Ok(ln) => ln,
            Err(e) => {
                self.warn("sessions' tools socket", &[("err", e.to_string())]);
                return;
            }
        };
        self.tools().path = path.clone();
        let conns = tokio_util::task::TaskTracker::new();
        loop {
            let c = tokio::select! {
                _ = ctx.cancelled() => break,
                c = ln.accept() => c,
            };
            let Ok(c) = c else { continue };
            let (n, ctx) = (self.clone(), ctx.clone());
            conns.spawn(async move {
                let service = hyper::service::service_fn(move |req| {
                    let n = n.clone();
                    async move { Ok::<_, Infallible>(n.tool_call(req).await) }
                });
                let conn = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(c), service);
                tokio::select! {
                    _ = ctx.cancelled() => {}
                    _ = conn => {}
                }
            });
        }
        drop(ln);
        let _ = std::fs::remove_file(&path);
        conns.close();
        conns.wait().await;
    }

    /// `toolHandler`: one call: its token names the session it is of.
    async fn tool_call<B>(self: &Arc<Self>, req: Request<B>) -> Response<Full<Bytes>>
    where
        B: http_body::Body<Data = Bytes> + Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let (parts, body) = req.into_parts();
        if parts.method != Method::POST {
            return http_error(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
        }
        let path = parts.uri.path().to_string();
        const PATHS: [&str; 9] = [
            "/whoami",
            "/contacts",
            "/send",
            "/ignore/trace",
            "/workspace/request",
            "/workspace/list",
            "/workspace/confirm",
            "/todos/list",
            "/todos/upsert",
        ];
        if !PATHS.contains(&path.as_str()) {
            return http_error(StatusCode::NOT_FOUND, "404 page not found");
        }
        let body = match Limited::new(body, 1 << 20).collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return http_error(StatusCode::BAD_REQUEST, "bad request"),
        };
        let Ok(req) = serde_json::from_slice::<ToolRequest>(&body) else {
            return http_error(StatusCode::BAD_REQUEST, "bad request");
        };
        let session = self.tools().tokens.get(&req.token).cloned().unwrap_or_default();
        if session.is_empty() {
            return http_error(StatusCode::FORBIDDEN, "unknown token");
        }
        let out = match path.as_str() {
            "/whoami" => self.tool_who_am_i(&session).await,
            "/contacts" => self.tool_contacts().await,
            "/send" => self.tool_send(&session, &req).await,
            "/ignore/trace" => self.tool_ignore_trace(&session, &req),
            "/workspace/request" => self.tool_workspace_request(&session, &req).await,
            "/workspace/list" => self.workspace_list(&session).map(|l| l.iter().map(request_json).collect()),
            "/workspace/confirm" => self.tool_workspace_confirm(&session, &req).await,
            "/todos/list" => self.tool_todos_list(&session),
            _ => self.tool_todos_upsert(&session, &req),
        };
        match out {
            Ok(v) => respond(StatusCode::OK, "application/json", encoded(&v)),
            Err(e) => {
                let m: BTreeMap<&str, String> = [("error", crate::go_text(&e))].into();
                respond(StatusCode::UNPROCESSABLE_ENTITY, "application/json", encoded(&m))
            }
        }
    }

    /// `forgetSession`: drops what the machine keeps per session, once the
    /// session is archived or deleted (work order #40): its tools token
    /// (unarchived, it gets a new one), the chain it last took and the
    /// messages its turn took, its usage tokens, a managed workspace's
    /// requests as read, and its rooms' links.
    pub(crate) fn forget_session(&self, id: &str) {
        {
            let mut t = self.tools();
            if let Some(tok) = t.by_id.remove(id) {
                t.tokens.remove(&tok);
            }
        }
        self.chains.forget(id);
        self.acc().session_usage_tokens.remove(id);
        self.m4_2.burn_live.lock().unwrap().remove(id);
        self.forget_requests(id);
        self.forget_room_links(id);
    }

    /// `mcpServers`: the tools a session's coding agent gets.
    pub(crate) fn mcp_servers(&self, session: &str) -> Vec<aide_provider::McpServer> {
        let mut t = self.tools();
        if t.path.is_empty() {
            return Vec::new();
        }
        let Ok(exe) = std::env::current_exe() else { return Vec::new() };
        let tok = match t.by_id.get(session) {
            Some(tok) => tok.clone(),
            None => {
                let tok = token();
                t.tokens.insert(tok.clone(), session.to_string());
                t.by_id.insert(session.to_string(), tok.clone());
                tok
            }
        };
        vec![aide_provider::McpServer {
            name: "aide".into(),
            command: exe.to_string_lossy().into_owned(),
            args: vec!["message-mcp".into()],
            env: [("AIDE_TOOLS_SOCKET".to_string(), t.path.clone()), ("AIDE_TOOLS_TOKEN".to_string(), tok)].into(),
        }]
    }

    /// `toolWhoAmI`.
    async fn tool_who_am_i(&self, session: &str) -> ToolResult {
        let r = match self.sessions.live(session) {
            Some(l) => crate::writer::clone_row(&l.mu.lock().unwrap().row),
            None => match self.st.session(session) {
                Ok(Some(r)) => r,
                _ => return Err(plain("no such session")),
            },
        };
        let proj = self.st.project(&r.project_id).ok().flatten();
        let proj_dir = proj.as_ref().map(|p| p.path.clone()).unwrap_or_default();
        let mut work_dir = r.worktree.clone();
        if work_dir.is_empty() && r.workspace.to_i32() == 2 {
            // WORKSPACE_IN_PLACE
            work_dir = proj_dir.clone();
        }
        let info = self.mu.lock().unwrap().infos.get(&r.agent).cloned().unwrap_or_default();
        let (allow_write, allow_verify) = session_write_policy(&r, proj.as_ref(), &info);
        let spill = self.cfg.data_dir.join("sessions").join(session).join("tmp").join("spill");
        json(ToolWhoAmI {
            session: session.into(),
            machine: self.name(),
            requester_id: r.created_by.clone(),
            requester: self.known_clients().get(&r.created_by).map(|c| c.label.clone()).unwrap_or_default(),
            // A managed workspace whose requests go through Aide: one with
            // a coordinator to write to.
            channel: self.session_workspace(session).is_ok_and(|w| !w.coordinator().is_empty()),
            agent: r.agent.clone(),
            work_dir,
            project_dir: proj_dir,
            mode: r.mode.clone(),
            allow_write,
            allow_verify,
            spill_dir: spill.to_string_lossy().into_owned(),
        })
    }

    /// `toolContacts`.
    async fn tool_contacts(&self) -> ToolResult {
        let (list, mut woken) = self.agent_contacts().await?;
        json(
            list.into_iter()
                .map(|c| ToolContact {
                    woken: woken.remove(&c.inbox).unwrap_or_default(),
                    name: c.name,
                    address: c.inbox,
                    kind: c.kind,
                    takes_messages: c.takes_messages,
                })
                .collect::<Vec<_>>(),
        )
    }

    /// `toolSend`: writes one of the owner's agents a message from the
    /// session.
    async fn tool_send(&self, session: &str, req: &ToolRequest) -> ToolResult {
        if req.text.trim().is_empty() {
            return Err(plain("the message is empty"));
        }
        let row = self.st.session(session).ok().flatten();
        let mut to = req.to.trim().to_string();
        if to.is_empty() {
            // The agent that started the session, in its conversation.
            let Some(r) = &row else { return Err(plain("no such session")) };
            to = r.created_by.clone();
            if !r.conversation.is_empty() {
                to += &format!("/{}", r.conversation);
            }
        }
        if to.starts_with("m_") || to.starts_with("s_") {
            return Err(plain("sessions write to agents, not to other sessions"));
        }
        let (list, woken) = self.agent_contacts().await?;
        let (c, conv) = agent_for(&to, &list, &woken)?;
        let under = |s: &str| if conv.is_empty() { s.to_string() } else { format!("{s}/{conv}") };
        let who = under(&c.name);
        let mut m = Message {
            message_id: format!("msg_{}", crate::sessions::new_ulid()),
            from: MessageField::some(Address {
                inbox: self.machine_id.clone(),
                session: session.into(),
                ..Default::default()
            }),
            to: MessageField::some(Address { inbox: c.inbox.clone(), session: conv.clone(), ..Default::default() }),
            sent_at: MessageField::some(timestamp(SystemTime::now())),
            in_reply_to: req.reply_to.clone(),
            subject: req.subject.clone(),
            text: req.text.clone(),
            ..Default::default()
        };
        if let Some(r) = &row {
            let from_key = format!("m:{}/{}", self.machine_id, r.agent);
            let to_key = under(&format!("c:{}", c.inbox));
            if !self.bot_direction_allowed(&from_key, &to_key) {
                return Err(plain(format!(
                    "direction_disabled: messaging from {from_key} to {to_key} is turned off by the owner"
                )));
            }
        }
        self.send_message(&mut m).await.map_err(|e| plain(e.to_string()))?;
        let to = inbox_address(m.to.as_option());
        let sent = MessageSent {
            message_id: m.message_id.clone(),
            to: to.clone(),
            to_name: who.clone(),
            text: m.text.clone(),
            in_reply_to: m.in_reply_to.clone(),
            ..Default::default()
        };
        self.sessions
            .record(session, SessionEvent { kind: Some(Kind::MessageSent(Box::new(sent))), ..Default::default() });
        json(ToolSent { message_id: m.message_id, to, name: who })
    }

    /// `workspaceRequest`, sent as `sendMessage` sends: the request is kept
    /// once it reached the post office.
    async fn tool_workspace_request(&self, session: &str, req: &ToolRequest) -> ToolResult {
        let n = self;
        let ask = crate::workspacereq::ToolRequest {
            kind: req.kind.clone(),
            item: req.item.clone(),
            version: req.version.clone(),
            source: req.source.clone(),
            repo: req.repo.clone(),
            purpose: req.purpose.clone(),
            scope: req.scope.clone(),
            rollback: req.rollback.clone(),
        };
        let (w, mut m) = n.workspace_request_made(session, &ask)?;
        if let Err(e) = n.send_message(&mut m).await {
            return Err(crate::workspacereq::not_reached(&e.to_string()));
        }
        Ok(request_json(&n.workspace_request_sent(session, w)))
    }

    /// `workspaceConfirm`: confirmed whether or not the coordinator is
    /// told now.
    async fn tool_workspace_confirm(&self, session: &str, req: &ToolRequest) -> ToolResult {
        let n = self;
        let (w, mut m) = n.workspace_confirm_made(session, &req.request_id, &req.text)?;
        if let Err(e) = n.send_message(&mut m).await {
            n.confirm_not_told(&req.request_id, &e.to_string());
        }
        Ok(request_json(&n.workspace_request_sent(session, w)))
    }

    /// `toolIgnoreTrace`: an agent read a path its .antigravityignore
    /// hides, on purpose: kept in the audit.
    fn tool_ignore_trace(&self, session: &str, req: &ToolRequest) -> ToolResult {
        let tool = req.tool.trim();
        let p = req.path.trim();
        self.info(
            "explicit access to .antigravityignore path",
            &[("session", session.into()), ("tool", tool.into()), ("path", p.into())],
        );
        self.audit_log(AuditRecord {
            kind: "session.ignore_override".into(),
            session: session.into(),
            action: tool.into(),
            decision: "allow".into(),
            detail: p.into(),
            ..Default::default()
        });
        json(BTreeMap::from([("ok", true)]))
    }

    /// `toolTodosList`.
    fn tool_todos_list(&self, session: &str) -> ToolResult {
        let res = self.sessions.list_agent_todos(
            None,
            &ListAgentTodosRequest { session_id: session.into(), include_done: true, ..Default::default() },
        )?;
        json(
            res.todos
                .into_iter()
                .map(|t| ToolTodo { todo_id: t.todo_id, title: t.title, note: t.note, done: t.done })
                .collect::<Vec<_>>(),
        )
    }

    /// `toolTodosUpsert`.
    fn tool_todos_upsert(&self, session: &str, req: &ToolRequest) -> ToolResult {
        let created_by = match self.st.session(session) {
            Ok(Some(r)) if !r.agent.is_empty() => r.agent,
            _ => "agent".into(),
        };
        let res = self.sessions.upsert_agent_todo(
            None,
            &UpsertAgentTodoRequest {
                todo_id: req.todo_id.clone(),
                session_id: session.into(),
                title: req.title.clone(),
                note: req.note.clone(),
                done: req.done,
                created_by,
                ..Default::default()
            },
        )?;
        let t = res.todo.into_option().unwrap_or_default();
        json(ToolTodo { todo_id: t.todo_id, title: t.title, note: t.note, done: t.done })
    }
}

/// The tools' state, in batch M3.7's slot.
pub(crate) type ToolsState = Mutex<SessionTools>;

#[cfg(test)]
#[path = "sessiontools_tests.rs"]
mod tests;
