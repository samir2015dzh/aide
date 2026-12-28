//! `todos.go`: follow-up todos agents leave on this machine (工单 #268),
//! kept in the store as one JSON list of encoded AgentTodo messages.

use std::time::SystemTime;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    AgentTodo, AgentTodoEvent, ListAgentTodosRequest, ListAgentTodosResponse, SessionEvent, UpsertAgentTodoRequest,
    UpsertAgentTodoResponse,
};
use buffa::{Message as _, MessageField};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;

use aide_session::sessionlist::ts_key;

use crate::sessions::{Principal, PrincipalKind, Sessions, new_ulid};
use crate::{Result, cerr, plain};

/// `kAgentTodosKey`.
const AGENT_TODOS_KEY: &str = "agent_todos_v1";

/// `todos.mu`: one list changed at a time (one a process; Go's is one a
/// Sessions, of which a process has one).
static TODOS_MU: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn now<P: buffa::message_field::ProtoBox<Timestamp>>() -> MessageField<Timestamp, P> {
    MessageField::some(Timestamp::from(SystemTime::now()))
}

impl Sessions {
    /// `loadAgentTodosLocked`.
    fn load_agent_todos(&self) -> Vec<AgentTodo> {
        let Ok(Some(raw)) = self.st.get(AGENT_TODOS_KEY) else { return Vec::new() };
        #[derive(serde::Deserialize)]
        struct List(#[serde(with = "crate::sessionmeta::bytes_list")] Vec<Vec<u8>>);
        let Ok(List(encoded)) = serde_json::from_slice::<List>(&raw) else { return Vec::new() };
        encoded.iter().filter_map(|b| AgentTodo::decode_from_slice(b).ok()).filter(|t| !t.todo_id.is_empty()).collect()
    }

    /// `saveAgentTodosLocked`.
    fn save_agent_todos(&self, list: &[AgentTodo]) -> Result<()> {
        #[derive(serde::Serialize)]
        struct List(#[serde(with = "crate::sessionmeta::bytes_list")] Vec<Vec<u8>>);
        let raw = serde_json::to_vec(&List(list.iter().map(|t| t.encode_to_vec()).collect())).map_err(plain)?;
        self.st.set(AGENT_TODOS_KEY, &raw)
    }

    /// `ListAgentTodos`: the todos agents left here, maybe of one session
    /// and without the done ones (工单 #268). p None is a session's own
    /// tool asking.
    pub(crate) fn list_agent_todos(
        &self,
        p: Option<&Principal>,
        req: &ListAgentTodosRequest,
    ) -> Result<ListAgentTodosResponse> {
        let all = {
            let _g = TODOS_MU.lock().unwrap();
            self.load_agent_todos()
        };
        let session = req.session_id.trim();
        let mut out = Vec::new();
        for mut t in all {
            if !session.is_empty() && t.session_id != session {
                continue;
            }
            if !req.include_done && t.done {
                continue;
            }
            if !t.session_id.is_empty()
                && let Some(p) = p
                && p.kind == PrincipalKind::Client
                && !matches!(self.st.session(&t.session_id), Ok(Some(r)) if self.can_read(p, &r))
            {
                continue;
            }
            t.machine_id = self.machine_id.clone();
            out.push(t);
        }
        out.sort_by(|a, b| a.done.cmp(&b.done).then_with(|| ts_key(&b.created_at).cmp(&ts_key(&a.created_at))));
        Ok(ListAgentTodosResponse { todos: out, ..Default::default() })
    }

    /// `UpsertAgentTodo`: creates or changes a todo, and records it on its
    /// session so the owner sees it at once (工单 #268).
    pub(crate) fn upsert_agent_todo(
        &self,
        p: Option<&Principal>,
        req: &UpsertAgentTodoRequest,
    ) -> Result<UpsertAgentTodoResponse> {
        let (todo, action) = {
            let _g = TODOS_MU.lock().unwrap();
            let mut all = self.load_agent_todos();
            let id = req.todo_id.trim();
            let at = if id.is_empty() { None } else { all.iter().position(|t| t.todo_id == id) };
            let action;
            let i = match at {
                None => {
                    let title = req.title.trim();
                    if title.is_empty() {
                        return Err(cerr(ErrorCode::InvalidArgument, "todo title is required"));
                    }
                    let mut session_title = String::new();
                    if !req.session_id.is_empty()
                        && let Ok(Some(r)) = self.st.session(&req.session_id)
                    {
                        session_title = r.title;
                    }
                    let mut created_by = req.created_by.trim().to_string();
                    if created_by.is_empty()
                        && let Some(p) = p
                    {
                        created_by = p.id();
                    }
                    let mut t = AgentTodo {
                        todo_id: format!("todo_{}", new_ulid()),
                        session_id: req.session_id.trim().to_string(),
                        machine_id: self.machine_id.clone(),
                        session_title,
                        title: title.to_string(),
                        note: req.note.trim().to_string(),
                        created_by,
                        created_at: now(),
                        ..Default::default()
                    };
                    if req.done == Some(true) {
                        t.done = true;
                        t.done_at = now();
                    }
                    action = "created";
                    all.push(t);
                    all.len() - 1
                }
                Some(i) => {
                    let t = &mut all[i];
                    let title = req.title.trim();
                    if !title.is_empty() {
                        t.title = title.to_string();
                    }
                    if !req.note.is_empty() {
                        t.note = req.note.trim().to_string();
                    }
                    action = match req.done {
                        Some(true) if !t.done => {
                            t.done = true;
                            t.done_at = now();
                            "completed"
                        }
                        Some(false) if t.done => {
                            t.done = false;
                            t.done_at = MessageField::none();
                            "reopened"
                        }
                        _ => "updated",
                    };
                    i
                }
            };
            self.save_agent_todos(&all)?;
            (all.swap_remove(i), action)
        };
        if !todo.session_id.is_empty() {
            self.record(&todo.session_id, todo_event(action, todo.clone()));
        }
        Ok(UpsertAgentTodoResponse { todo: MessageField::some(todo), ..Default::default() })
    }

    /// `DeleteAgentTodo`: removes a todo and records that on its session
    /// (工单 #268).
    pub(crate) fn delete_agent_todo(&self, id: &str) -> Result<()> {
        let id = id.trim();
        if id.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "todo_id is required"));
        }
        let removed = {
            let _g = TODOS_MU.lock().unwrap();
            let mut all = self.load_agent_todos();
            let Some(i) = all.iter().position(|t| t.todo_id == id) else {
                return Err(cerr(ErrorCode::NotFound, format!("todo {id} not found")));
            };
            let removed = all.remove(i);
            self.save_agent_todos(&all)?;
            removed
        };
        if !removed.session_id.is_empty() {
            self.record(&removed.session_id.clone(), todo_event("deleted", removed));
        }
        Ok(())
    }
}

fn todo_event(action: &str, todo: AgentTodo) -> SessionEvent {
    SessionEvent {
        kind: Some(Kind::AgentTodo(Box::new(AgentTodoEvent {
            action: action.into(),
            todo: MessageField::some(todo),
            ..Default::default()
        }))),
        ..Default::default()
    }
}
