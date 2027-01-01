//! The admin commands M1.1's files answer, and what they share with the
//! services (`applyAdmin`, `execAdmin`, `projectAgents`,
//! `projectWorkspace`; `ApplyLocal`): adding and removing a
//! project, setting the workspace roots and an agent's defaults, which the
//! configuration file and the defaults apply, and (M1.5) an agent's
//! kickoff pack.
//!
//! M1.5 ports the other commands with the other services: it moves
//! these into its services file, `exec_admin`'s other arms included, and
//! M1.3 the control socket's `ApplyLocal` caller.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AdminCommand, Workspace};
use buffa::EnumValue;
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::machine::{Machine, agent_names};
use crate::projectname::{FOLDER_IS_PROJECT, folder_name, folder_project, union_agents};
use crate::roots::check_roots;
use crate::store::Project;
use crate::workspace::{validate_dir, validate_repo};
use crate::{Result, cerr, go_text, plain};

/// `projectIDRE`.
pub(crate) static PROJECT_ID_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new("^[a-z0-9][a-z0-9._-]{0,63}$").unwrap());

/// `maxDescription`: the longest project description, in characters.
pub(crate) const MAX_DESCRIPTION: usize = 200;

/// `maxProjectName`: the longest name the owner gives a project, in
/// characters.
pub(crate) const MAX_PROJECT_NAME: usize = 64;

/// `errUnknownAdmin`: a command this version doesn't know: one from a
/// device newer than this machine (docs/version-skew.md §6.3).
pub(crate) fn err_unknown_admin() -> crate::Error {
    cerr(ErrorCode::Unimplemented, "unknown admin command")
}

/// Go's `%T` of a command, as the audit names it.
fn command_type(c: &Option<Command>) -> &'static str {
    match c {
        Some(Command::AddProject(_)) => "*identityv1.AdminCommand_AddProject",
        Some(Command::RemoveProject(_)) => "*identityv1.AdminCommand_RemoveProject",
        Some(Command::SetWorkspaceRoots(_)) => "*identityv1.AdminCommand_SetWorkspaceRoots",
        Some(Command::SetAgentDefaults(_)) => "*identityv1.AdminCommand_SetAgentDefaults",
        Some(Command::MergeProjects(_)) => "*identityv1.AdminCommand_MergeProjects",
        Some(Command::SetName(_)) => "*identityv1.AdminCommand_SetName",
        Some(Command::SetAgentKickoffPack(_)) => "*identityv1.AdminCommand_SetAgentKickoffPack",
        Some(Command::SetPaused(_)) => "*identityv1.AdminCommand_SetPaused",
        Some(Command::SetKeepAwake(_)) => "*identityv1.AdminCommand_SetKeepAwake",
        Some(Command::SetProjectName(_)) => "*identityv1.AdminCommand_SetProjectName",
        Some(Command::SetHer(_)) => "*identityv1.AdminCommand_SetHer",
        Some(Command::SetAgentHidden(_)) => "*identityv1.AdminCommand_SetAgentHidden",
        Some(Command::SetAgentClientName(_)) => "*identityv1.AdminCommand_SetAgentClientName",
        Some(Command::SetAgentCategory(_)) => "*identityv1.AdminCommand_SetAgentCategory",
        Some(Command::SetAgentPaused(_)) => "*identityv1.AdminCommand_SetAgentPaused",
        Some(Command::SetProjectPermission(_)) => "*identityv1.AdminCommand_SetProjectPermission",
        Some(Command::SetProjectAutoAllow(_)) => "*identityv1.AdminCommand_SetProjectAutoAllow",
        Some(_) => "*identityv1.AdminCommand",
        None => "<nil>",
    }
}

impl Machine {
    /// `ApplyLocal`: applies a change from this machine's own user: adding
    /// or removing a project, or setting the workspace roots; nothing else.
    pub async fn apply_local(&self, mut cmd: AdminCommand) -> Result<String> {
        match cmd.command {
            Some(Command::AddProject(_) | Command::RemoveProject(_) | Command::SetWorkspaceRoots(_)) => {}
            _ => return Err(plain("only projects and workspace roots can be changed on the machine itself")),
        }
        cmd.owner_id = self.owner_id();
        cmd.target_machine_id = self.machine_id.clone();
        cmd.command_id = aide_identity::random_code(16);
        let expires = std::time::SystemTime::now() + Duration::from_secs(60);
        let d = expires.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        cmd.expires_at = buffa::MessageField::some(buffa_types::google::protobuf::Timestamp {
            seconds: d.as_secs() as i64,
            nanos: d.subsec_nanos() as i32,
            ..Default::default()
        });
        self.apply_admin(&cmd, "this machine's user").await
    }

    /// `applyAdmin`: a command applied once, audited.
    pub(crate) async fn apply_admin(&self, cmd: &AdminCommand, subject: &str) -> Result<String> {
        {
            let mut c = self.mu.lock().unwrap();
            c.admin_seen.retain(|_, t| t.elapsed() <= Duration::from_secs(600));
            if c.admin_seen.contains_key(&cmd.command_id) {
                return Err(cerr(ErrorCode::AlreadyExists, "command already applied"));
            }
            c.admin_seen.insert(cmd.command_id.clone(), Instant::now());
        }
        let res = self.exec_admin(cmd).await;
        let (decision, reason, detail) = match &res {
            Ok(msg) => ("allow", String::new(), msg.clone()),
            Err(e) => ("error", go_text(e), String::new()),
        };
        self.audit_log(AuditRecord {
            kind: "admin".into(),
            subject: subject.into(),
            action: command_type(&cmd.command).into(),
            decision: decision.into(),
            reason,
            detail,
            ..Default::default()
        });
        res
    }

    /// `execAdmin`, for the commands M1.1 has.
    pub(crate) async fn exec_admin(&self, cmd: &AdminCommand) -> Result<String> {
        match &cmd.command {
            Some(Command::AddProject(p)) => {
                if !PROJECT_ID_RE.is_match(&p.project_id) {
                    return Err(cerr(
                        ErrorCode::InvalidArgument,
                        "project id must be lowercase letters, digits, '.', '_' or '-'",
                    ));
                }
                if p.description.chars().count() > MAX_DESCRIPTION {
                    return Err(cerr(
                        ErrorCode::InvalidArgument,
                        format!("the description is longer than {MAX_DESCRIPTION} characters"),
                    ));
                }
                let agents = project_agents(&p.agents, |a| self.known_agent(a))
                    .map_err(|e| cerr(ErrorCode::InvalidArgument, e))?;
                let (mode, path) =
                    project_workspace(p.workspace, &p.path).map_err(|e| cerr(ErrorCode::InvalidArgument, e))?;
                check_roots(&self.workspace_roots(), &path)?;
                let mut base = p.default_base_ref.clone();
                if mode == Workspace::WORKSPACE_IN_PLACE {
                    if !base.is_empty() {
                        return Err(cerr(
                            ErrorCode::InvalidArgument,
                            "an in-place project has no base ref (sessions work in the directory as it is)",
                        ));
                    }
                } else if base.is_empty() {
                    base = "HEAD".into();
                }
                // A new one is named by its folder (工单 #88); one added again keeps its name.
                let projects = self.st.projects()?;
                let mut name = String::new();
                if !projects.iter().any(|x| x.id == p.project_id) {
                    // One folder is one project (工单 #297): a folder that is a project
                    // already takes these agents too, kept as it is otherwise.
                    if let Some(mut ex) = folder_project(&projects, &path) {
                        ex.agents = union_agents(&ex.agents, &agents);
                        self.st.put_project(&ex)?;
                        self.adopt_default_project(&ex.id, &ex.agents);
                        self.changes().project(&ex.id);
                        let all = if ex.agents.is_empty() { "all".to_string() } else { ex.agents.join(", ") };
                        return Ok(format!("{FOLDER_IS_PROJECT}{} already: its agents are {all}", ex.id));
                    }
                    name = folder_name(&p.project_id, &path, &projects);
                }
                let res = self.st.put_project(&Project {
                    id: p.project_id.clone(),
                    path,
                    default_base_ref: base,
                    workspace: EnumValue::from(mode),
                    description: p.description.trim().to_string(),
                    agents: agents.clone(),
                    name,
                    ..Default::default()
                });
                self.changes().project(&p.project_id);
                res?;
                // An agent with no default workspace takes the first it is given (工单 #230): set, shown and changed as
                // any default; one with a default keeps it.
                self.adopt_default_project(&p.project_id, &agents);
                self.prune_default_project(&p.project_id, &agents);
                if mode == Workspace::WORKSPACE_IN_PLACE {
                    return Ok(format!("project {} added (sessions work in place)", p.project_id));
                }
                Ok(format!("project {} added (a worktree per session)", p.project_id))
            }
            Some(Command::RemoveProject(r)) => {
                let res = self.st.delete_project(&r.project_id);
                self.changes().project(&r.project_id);
                res?;
                // An agent whose default workspace it was has none now (工单 #230): said so at its next session, never another.
                self.forget_default_project(&r.project_id);
                Ok("project removed".into())
            }
            Some(Command::SetAgentDefaults(d)) => {
                self.set_agent_defaults(d).map_err(|e| cerr(ErrorCode::InvalidArgument, crate::text(&e)))?;
                Ok(format!("defaults set for {}", d.agent))
            }
            Some(Command::SetWorkspaceRoots(r)) => self.set_workspace_roots(&r.roots),
            Some(Command::SetAgentKickoffPack(c)) => {
                self.set_agent_kickoff_pack(Some(c)).map_err(|e| cerr(ErrorCode::InvalidArgument, crate::text(&e)))?;
                let state = if c.enabled { "enabled" } else { "disabled" };
                Ok(format!("{} kickoff pack {state}", c.agent))
            }
            // M4.1
            Some(Command::SetAgentQuotaWarmup(c)) => {
                self.set_quota_warmup(c).map_err(|e| cerr(ErrorCode::InvalidArgument, e))?;
                let state = if c.enabled { "on" } else { "off" };
                Ok(format!("{} quota warm-up {state}", c.agent))
            }
            // M3.7
            Some(Command::MergeProjects(c)) => self.merge_projects(c).await,
            Some(Command::SetHer(c)) => self.set_her(c.enabled, c.erase),
            // The owner seam: the machine's name, pausing it, a project's name.
            Some(Command::SetName(c)) => {
                self.set_name(&c.name)?;
                self.kick_status();
                Ok(format!("renamed to {}", self.name()))
            }
            Some(Command::SetPaused(c)) => {
                self.mu.lock().unwrap().paused = c.paused;
                let v = if c.paused { "1" } else { "0" };
                let _ = self.st.set(crate::open::K_PAUSED, v.as_bytes());
                if !c.paused {
                    self.wake_inbox();
                }
                Ok(format!("paused={v}"))
            }
            Some(Command::SetKeepAwake(c)) => {
                self.set_keep_awake(c.enabled)?;
                Ok(format!("keep_awake={}", if c.enabled { "1" } else { "0" }))
            }
            Some(Command::SetProjectPermission(c2)) => {
                let i = self.mu.lock().unwrap().infos.get(crate::defaults::DSH_AGENT).cloned().unwrap_or_default();
                crate::defaults::check_mode(crate::defaults::DSH_AGENT, &i, &c2.dsh_preset)?;
                if !self.st.set_project_dsh_preset(&c2.project_id, &c2.dsh_preset)? {
                    return Err(cerr(
                        ErrorCode::NotFound,
                        format!("no project {} here", aide_base::goquote::quote(&c2.project_id)),
                    ));
                }
                self.changes().project(&c2.project_id);
                if c2.dsh_preset.is_empty() {
                    return Ok(format!(
                        "project {}: DSH sessions start with DSH's own permission preset",
                        c2.project_id
                    ));
                }
                // Claude Code's sessions are held to it too (工单 #200): said, as a change to them.
                let held = if aide_provider::claude::tier(&c2.dsh_preset) == c2.dsh_preset {
                    "; Claude Code sessions start with it when none is chosen, and none goes past it"
                } else {
                    ""
                };
                let agy = self.mu.lock().unwrap().infos.get("antigravity").cloned().unwrap_or_default();
                if crate::defaults::has_mode(&agy, &c2.dsh_preset) {
                    return Ok(format!(
                        "project {}: DSH and Antigravity sessions start with {}{held}",
                        c2.project_id, c2.dsh_preset
                    ));
                }
                Ok(format!("project {}: DSH sessions start with {}{held}", c2.project_id, c2.dsh_preset))
            }
            Some(Command::SetProjectAutoAllow(c2)) => {
                let scope = crate::sessionmeta::normalize_auto_allow_scope(&c2.acp_auto_allow)?;
                if self.st.project(&c2.project_id)?.is_none() {
                    return Err(cerr(
                        ErrorCode::NotFound,
                        format!("no project {} here", aide_base::goquote::quote(&c2.project_id)),
                    ));
                }
                let key = crate::store::project_auto_allow_key(&c2.project_id);
                if scope.is_empty() {
                    self.st.delete(&key)?;
                } else {
                    self.st.set(&key, scope.as_bytes())?;
                }
                self.changes().project(&c2.project_id);
                let s = if scope.is_empty() { "off" } else { &scope };
                Ok(format!("project {}: ACP auto-allow={s}", c2.project_id))
            }
            // M2.6, the machine's side.
            Some(Command::SetAgentHidden(c)) => {
                self.set_agent_hidden(c).map_err(|e| cerr(ErrorCode::InvalidArgument, crate::text(&e)))?;
                let state = if c.hidden { "hidden" } else { "shown" };
                Ok(format!("{} {state}", c.agent))
            }
            Some(Command::SetAgentClientName(c)) => {
                self.set_agent_client_name(c).map_err(|e| cerr(ErrorCode::InvalidArgument, crate::text(&e)))?;
                let name = if c.client_name.is_empty() { "aide" } else { &c.client_name };
                Ok(format!("{} is told Aide is {name}", c.agent))
            }
            Some(Command::SetAgentCategory(c)) => {
                self.set_agent_category(c).map_err(|e| cerr(ErrorCode::InvalidArgument, crate::text(&e)))?;
                let kind = if c.category.is_empty() { "told from what it is" } else { &c.category };
                Ok(format!("{} filed as {kind}", c.agent))
            }
            Some(Command::SetAgentPaused(c)) => {
                self.set_agent_paused(c).map_err(|e| cerr(ErrorCode::InvalidArgument, crate::text(&e)))?;
                let state = if c.paused { "paused" } else { "resumed" };
                Ok(format!("{} {state}", c.agent))
            }
            Some(Command::SetProjectName(c)) => {
                let name = c.name.trim();
                if name.chars().count() > MAX_PROJECT_NAME {
                    return Err(cerr(
                        ErrorCode::InvalidArgument,
                        format!("the name is longer than {MAX_PROJECT_NAME} characters"),
                    ));
                }
                if !self.st.set_project_name(&c.project_id, name)? {
                    return Err(cerr(
                        ErrorCode::NotFound,
                        format!("no project {} here", aide_base::goquote::quote(&c.project_id)),
                    ));
                }
                self.changes().project(&c.project_id);
                if name.is_empty() {
                    return Ok(format!("project {} shown by its id", c.project_id));
                }
                Ok(format!("project {} named {name}", c.project_id))
            }
            _ => Err(err_unknown_admin()),
        }
    }
}

/// `projectAgents`: checks the coding agents a project is for: known names
/// (built in, or custom ones known), each once, in the order given (none:
/// all).
pub(crate) fn project_agents(
    names: &[String],
    known: impl Fn(&str) -> bool,
) -> std::result::Result<Vec<String>, String> {
    let all = agent_names();
    let mut out: Vec<String> = Vec::new();
    for a in names {
        if !all.contains(a) && !known(a) {
            return Err(format!("unknown agent {} (one of: {})", aide_base::goquote::quote(a), all.join(", ")));
        }
        if !out.contains(a) {
            out.push(a.clone());
        }
    }
    Ok(out)
}

/// `projectWorkspace`: checks a project directory for a workspace mode; an
/// unspecified mode is a worktree for a git repository root and in place
/// for any other directory.
pub(crate) fn project_workspace(
    mode: EnumValue<Workspace>,
    path: &str,
) -> std::result::Result<(Workspace, String), String> {
    // "~/app", as a device types it or the repositories found are shown
    // (on Windows also "~\app").
    let path = crate::roots::expand_home(path);
    if mode == Workspace::WORKSPACE_WORKTREE {
        return validate_repo(&path)
            .map(|p| (Workspace::WORKSPACE_WORKTREE, p))
            .map_err(|e| format!("{e} (a project without git works in place)"));
    }
    if mode == Workspace::WORKSPACE_IN_PLACE {
        return validate_dir(&path).map(|p| (Workspace::WORKSPACE_IN_PLACE, p));
    }
    if let Ok(p) = validate_repo(&path) {
        return Ok((Workspace::WORKSPACE_WORKTREE, p));
    }
    validate_dir(&path).map(|p| (Workspace::WORKSPACE_IN_PLACE, p))
}
