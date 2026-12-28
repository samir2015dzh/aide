//! `todos_and_commands.go`: the agents' follow-up todos across the
//! machines, the mini assistant (Explain, Translate), and chat commands,
//! the composer's named prompts, kept on this device (工单 #268).

use std::sync::Arc;

use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use buffa::{Message as _, MessageField};
use connectrpc::ErrorCode;

use crate::features::call;
use crate::owner::{K_CHAT_COMMANDS, Owner};
use crate::{Error, Result, go_text, plain};

/// `maxPinnedCmds`: how many chat commands can be pinned above the
/// composer.
const MAX_PINNED_CMDS: usize = 3;

impl Owner {
    /// `ListAgentTodos` gathers the follow-up todos on the machines online
    /// (or one machine, or one session's), for the session's view and the
    /// Overview board (工单 #268): those not done first, newest first.
    pub async fn list_agent_todos(
        self: &Arc<Self>,
        req: &lv1::ListAgentTodosRequest,
    ) -> Result<lv1::ListAgentTodosResponse> {
        let ask = sv1::ListAgentTodosRequest {
            session_id: req.session_id.clone(),
            include_done: req.include_done,
            ..Default::default()
        };
        let mid = req.machine_id.trim();
        if !mid.is_empty() {
            return Ok(match self.machine_agent_todos(mid, ask).await {
                Err(e) => lv1::ListAgentTodosResponse {
                    unreachable: vec![lv1::Unreachable {
                        machine_id: mid.to_string(),
                        error: go_text(&e),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                Ok(res) => lv1::ListAgentTodosResponse { todos: res.todos, ..Default::default() },
            });
        }
        let machines = self.list_machines().await?;
        let mut tasks = tokio::task::JoinSet::new();
        for m in machines.into_iter().filter(|m| m.online) {
            let (o, ask) = (self.clone(), ask.clone());
            tasks.spawn(async move {
                let r = o.machine_agent_todos(&m.machine_id, ask).await;
                (m, r)
            });
        }
        let mut out = lv1::ListAgentTodosResponse::default();
        while let Some(r) = tasks.join_next().await {
            let Ok((m, r)) = r else { continue };
            match r {
                Err(e) => out.unreachable.push(crate::features::unreachable(&m, go_text(&e))),
                Ok(res) => out.todos.extend(res.todos),
            }
        }
        out.todos.sort_by(|a, b| {
            a.done
                .cmp(&b.done)
                .then_with(|| crate::features::at(&b.created_at).cmp(&crate::features::at(&a.created_at)))
        });
        Ok(out)
    }

    async fn machine_agent_todos(
        self: &Arc<Self>,
        machine_id: &str,
        ask: sv1::ListAgentTodosRequest,
    ) -> Result<sv1::ListAgentTodosResponse> {
        let t = self.direct(machine_id).await?;
        call!(t, session, list_agent_todos, ask)
    }

    /// The machine a todo call is for: the one asked, else the session's,
    /// else this device's own.
    async fn todo_machine(self: &Arc<Self>, asked: &str, session_id: &str) -> String {
        let mut mid = asked.trim().to_string();
        if mid.is_empty()
            && !session_id.is_empty()
            && let Ok(s) = self.get_session(session_id).await
        {
            mid = s.machine_id;
        }
        if mid.is_empty()
            && let Some(l) = self.local()
        {
            mid = l.machine_id();
        }
        mid
    }

    /// `UpsertAgentTodo` adds or changes a todo on its machine.
    pub async fn upsert_agent_todo(
        self: &Arc<Self>,
        req: &lv1::UpsertAgentTodoRequest,
    ) -> Result<sv1::UpsertAgentTodoResponse> {
        let Some(todo) = req.todo.as_option() else {
            return Err(Error::new(ErrorCode::InvalidArgument, "todo is required"));
        };
        let mid = self.todo_machine(&req.machine_id, &todo.session_id).await;
        if mid.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "machine_id is required"));
        }
        let t = self.direct(&mid).await?;
        call!(t, session, upsert_agent_todo, todo.clone())
    }

    /// `DeleteAgentTodo` takes a todo off its machine.
    pub async fn delete_agent_todo(
        self: &Arc<Self>,
        req: &lv1::DeleteAgentTodoRequest,
    ) -> Result<sv1::DeleteAgentTodoResponse> {
        let mid = self.todo_machine(&req.machine_id, "").await;
        if mid.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "machine_id is required"));
        }
        let t = self.direct(&mid).await?;
        call!(
            t,
            session,
            delete_agent_todo,
            sv1::DeleteAgentTodoRequest { todo_id: req.todo_id.clone(), ..Default::default() }
        )
    }

    /// `RunMiniAssistant` runs a light Explain or Translate turn on the
    /// machine, beside the session, which it leaves as it is (工单 #268).
    pub async fn run_mini_assistant(
        self: &Arc<Self>,
        req: &lv1::RunMiniAssistantRequest,
    ) -> Result<mv1::RunMiniAssistantResponse> {
        let mut mid = self.todo_machine(&req.machine_id, &req.session_id).await;
        if mid.is_empty()
            && let Ok(machines) = self.room_machines().await
            && let Some(m) = machines.first()
        {
            mid = m.machine_id.clone();
        }
        if mid.is_empty() {
            return Err(aide_peer::reason::new(
                ErrorCode::Unavailable,
                "no_machine_online",
                "no online machine available for mini assistant",
                &[],
            ));
        }
        let ask = mv1::RunMiniAssistantRequest {
            session_id: req.session_id.clone(),
            action: req.action.clone(),
            selected_text: req.selected_text.clone(),
            target_language: req.target_language.clone(),
            context_excerpt: req.context_excerpt.clone(),
            ..Default::default()
        };
        let t = self.on_machine(&mid).await?;
        call!(t, admin, run_mini_assistant, ask)
    }

    /// `loadChatCommandsLocked`: the chat commands kept (a JSON list of
    /// each one's protobuf bytes, base64 as Go's encoding/json writes
    /// []byte); none when what is kept does not read.
    fn load_chat_commands(&self) -> Vec<lv1::ChatCommand> {
        let raw = self.st.get_or_empty(K_CHAT_COMMANDS);
        if raw.is_empty() {
            return Vec::new();
        }
        let Ok(encoded) = serde_json::from_slice::<Option<Vec<Option<String>>>>(&raw) else {
            return Vec::new();
        };
        let mut bytes = Vec::new();
        for b in encoded.unwrap_or_default() {
            match b.map(|b| STANDARD.decode(b)) {
                Some(Ok(b)) => bytes.push(b),
                Some(Err(_)) => return Vec::new(), // Go's Unmarshal fails whole
                None => bytes.push(Vec::new()),
            }
        }
        bytes
            .iter()
            .filter_map(|b| lv1::ChatCommand::decode_from_slice(b).ok())
            .filter(|c| !c.command_id.is_empty())
            .collect()
    }

    /// `saveChatCommandsLocked`.
    fn save_chat_commands(&self, list: &[lv1::ChatCommand]) -> Result<()> {
        let encoded: Vec<String> = list.iter().map(|c| STANDARD.encode(c.encode_to_vec())).collect();
        let raw = serde_json::to_vec(&encoded).map_err(plain)?;
        self.st.set(K_CHAT_COMMANDS, &raw)
    }

    /// `ListChatCommands`: the chat commands for a project (all, with
    /// none named), the pinned first in their order, then by name.
    pub async fn list_chat_commands(
        &self,
        req: &lv1::ListChatCommandsRequest,
    ) -> Result<lv1::ListChatCommandsResponse> {
        let all = {
            let _g = self.cmd_mu.lock().await;
            self.load_chat_commands()
        };
        let project_id = req.project_id.trim();
        let mut out: Vec<lv1::ChatCommand> = all
            .into_iter()
            .filter(|c| project_id.is_empty() || c.project_id.is_empty() || c.project_id == project_id)
            .collect();
        out.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| if a.pinned { a.pin_order.cmp(&b.pin_order) } else { std::cmp::Ordering::Equal })
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(lv1::ListChatCommandsResponse { commands: out, ..Default::default() })
    }

    /// `SaveChatCommand` adds or changes a chat command; at most three are
    /// pinned (工单 #268).
    pub async fn save_chat_command(&self, req: &lv1::SaveChatCommandRequest) -> Result<lv1::ChatCommand> {
        let Some(cmd) = req.command.as_option() else {
            return Err(Error::new(ErrorCode::InvalidArgument, "command is required"));
        };
        let mut cmd = cmd.clone();
        cmd.name = cmd.name.strip_prefix('/').unwrap_or(&cmd.name).trim().to_string();
        cmd.prompt = cmd.prompt.trim().to_string();
        if cmd.name.is_empty() || cmd.prompt.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "command name and prompt are required"));
        }
        cmd.updated_at = MessageField::some(crate::login::now_ts());

        let _g = self.cmd_mu.lock().await;
        let mut all = self.load_chat_commands();
        if cmd.command_id.is_empty() {
            cmd.command_id = format!("cmd_{}", crate::ulid::make().to_lowercase());
        }
        if cmd.pinned {
            let pinned = all.iter().filter(|c| c.command_id != cmd.command_id && c.pinned).count();
            if pinned >= MAX_PINNED_CMDS {
                return Err(aide_peer::reason::new(
                    ErrorCode::FailedPrecondition,
                    "chat_command_pin_limit",
                    format!(
                        "at most {MAX_PINNED_CMDS} chat commands can be pinned above the composer; unpin one first"
                    ),
                    &[],
                ));
            }
            if cmd.pin_order == 0 {
                cmd.pin_order = pinned as u32 + 1;
            }
        }
        match all.iter_mut().find(|c| c.command_id == cmd.command_id) {
            Some(c) => *c = cmd.clone(),
            None => all.push(cmd.clone()),
        }
        self.save_chat_commands(&all)?;
        Ok(cmd)
    }

    /// `DeleteChatCommand`.
    pub async fn delete_chat_command(&self, id: &str) -> Result<()> {
        let id = id.trim();
        if id.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "command_id is required"));
        }
        let _g = self.cmd_mu.lock().await;
        let mut all = self.load_chat_commands();
        all.retain(|c| c.command_id != id);
        self.save_chat_commands(&all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(dir: &std::path::Path) -> Arc<Owner> {
        Owner::open_profile(crate::owner::Config::new(dir)).unwrap()
    }

    fn command(name: &str, prompt: &str, pinned: bool, send_directly: bool) -> lv1::SaveChatCommandRequest {
        lv1::SaveChatCommandRequest {
            command: MessageField::some(lv1::ChatCommand {
                name: name.into(),
                prompt: prompt.into(),
                pinned,
                send_directly,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// TestOwnerChatCommands (#268c): chat commands enforce at most 3
    /// pinned.
    #[tokio::test]
    async fn owner_chat_commands() {
        let dir = tempfile::tempdir().unwrap();
        let o = owner(dir.path());
        for (i, name) in ["review", "tests", "changelog"].iter().enumerate() {
            o.save_chat_command(&command(name, &format!("Run {name}"), true, i % 2 == 0))
                .await
                .unwrap_or_else(|e| panic!("SaveChatCommand {name} failed: {e:?}"));
        }
        // A 4th pinned command fails with chat_command_pin_limit.
        let e = o.save_chat_command(&command("fourth", "Fourth pinned", true, false)).await.unwrap_err();
        assert_eq!(aide_peer::reason::of(&e), "chat_command_pin_limit", "{e:?}");
        assert_eq!(
            go_text(&e),
            "failed_precondition: at most 3 chat commands can be pinned above the composer; unpin one first"
        );
        // Unpinned, it is saved.
        let c4 = o.save_chat_command(&command("fourth", "Fourth unpinned", false, false)).await.unwrap();
        assert!(!c4.command_id.is_empty());
        let listed = o.list_chat_commands(&lv1::ListChatCommandsRequest::default()).await.unwrap();
        assert_eq!(listed.commands.len(), 4);
        let names: Vec<&str> = listed.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["review", "tests", "changelog", "fourth"]);
        let orders: Vec<u32> = listed.commands.iter().map(|c| c.pin_order).collect();
        assert_eq!(orders, [1, 2, 3, 0]);
        o.close();
    }

    /// The commands' words and ids as Go checks them, and a deletion.
    #[tokio::test]
    async fn chat_command_checks() {
        let dir = tempfile::tempdir().unwrap();
        let o = owner(dir.path());
        let e = o.save_chat_command(&lv1::SaveChatCommandRequest::default()).await.unwrap_err();
        assert_eq!(go_text(&e), "invalid_argument: command is required");
        let e = o.save_chat_command(&command("/", "x", false, false)).await.unwrap_err();
        assert_eq!(go_text(&e), "invalid_argument: command name and prompt are required");
        let c = o.save_chat_command(&command("/ship ", "  Ship it  ", false, false)).await.unwrap();
        assert_eq!((c.name.as_str(), c.prompt.as_str()), ("ship", "Ship it"));
        assert!(c.command_id.starts_with("cmd_") && c.updated_at.is_set());
        let mut p = command("other", "Other", false, false);
        p.command.as_option_mut().unwrap().project_id = "p1".into();
        o.save_chat_command(&p).await.unwrap();
        let for_p2 = o
            .list_chat_commands(&lv1::ListChatCommandsRequest { project_id: "p2".into(), ..Default::default() })
            .await
            .unwrap();
        assert_eq!(for_p2.commands.len(), 1);
        let e = o.delete_chat_command(" ").await.unwrap_err();
        assert_eq!(go_text(&e), "invalid_argument: command_id is required");
        o.delete_chat_command(&c.command_id).await.unwrap();
        assert_eq!(o.list_chat_commands(&lv1::ListChatCommandsRequest::default()).await.unwrap().commands.len(), 1);
        o.close();
    }
}
