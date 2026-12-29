//! `config.go`: a machine's configuration as one file (`aided config
//! export` and `apply`, docs/machine-ops.md §6): its workspace roots,
//! projects, agent defaults and custom agents, for a version control
//! repository. No secret is in it: a custom agent's secret variable is
//! named, never its value.
//!
//! Apply goes through `apply_local`, as `aided project` and `aided roots`
//! do: the machine's own user changes the projects and the workspace roots.
//! Agent defaults and custom agents are set from the owner's devices only;
//! apply compares them and names what differs, and changes none.
//!
//! The file's JSON form is Go's (field names, null for a section left out);
//! the CLI reads and writes its YAML form (M5) through the same types.

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AddProject, AdminCommand, AgentSpeed, SetWorkspaceRoots, Workspace};
use buffa::EnumValue;
use connectrpc::ErrorCode;
use serde::{Deserialize, Deserializer, Serialize};

use crate::customagents::{CustomAgent, looks_secret};
use crate::machine::Machine;
use crate::projectname::AIDE_BRIDGE_PROJECT;
use crate::roots::{check_roots, expand_home, go_join, in_root, is_outside_roots, real_dir};
use crate::services_m11::{PROJECT_ID_RE, project_agents, project_workspace};
use crate::store::Project;
use crate::{go_text, text};

/// `ConfigVersion`: the file's format.
pub const CONFIG_VERSION: i64 = 1;

/// Go's json: null decodes as a nil slice.
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

/// `ConfigFile`: the file. A section left out (None) is left as it is; a
/// project or agent not in the file is kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigFile {
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub workspace_roots: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub projects: Vec<ConfigProject>,
    #[serde(default, deserialize_with = "nullable")]
    pub agent_defaults: Vec<ConfigAgentDefaults>,
    #[serde(default, deserialize_with = "nullable")]
    pub custom_agents: Vec<ConfigCustomAgent>,
}

/// `ConfigProject`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigProject {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub path: String,
    /// worktree or in_place.
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, deserialize_with = "nullable")]
    pub agents: Vec<String>,
}

/// `ConfigAgentDefaults`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigAgentDefaults {
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    /// standard or fast (Codex).
    #[serde(default)]
    pub speed: String,
    #[serde(default)]
    pub mode: String,
    /// Its default workspace (工单 #230).
    #[serde(default)]
    pub project: String,
}

/// `ConfigCustomAgent`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigCustomAgent {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default, deserialize_with = "nullable")]
    pub args: Vec<String>,
    #[serde(default)]
    pub dir: String,
    #[serde(default, deserialize_with = "nullable")]
    pub env: Vec<ConfigEnv>,
}

/// `ConfigEnv`: a custom agent's variable; a secret one has no value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigEnv {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub secret: bool,
}

/// `ConfigChange`: one thing apply changes, or would.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigChange {
    /// workspace_roots, projects, agent_defaults, custom_agents.
    pub section: String,
    /// The project, agent or "".
    pub name: String,
    /// add or update.
    pub action: String,
    /// Set from the owner's devices only; apply leaves it.
    pub owner_only: bool,
    pub applied: bool,
}

/// `ConfigError`: why apply refused, in the CLI's terms
/// (docs/cli-output.md §2).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigError {
    pub kind: String,
    pub message: String,
    pub hint: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

/// `ConfigResult`: what apply did, or would do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigResult {
    pub dry_run: bool,
    pub changes: Vec<ConfigChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ConfigError>,
}

/// `speedNames`.
fn speed_name(s: EnumValue<AgentSpeed>) -> &'static str {
    if s == AgentSpeed::AGENT_SPEED_STANDARD {
        "standard"
    } else if s == AgentSpeed::AGENT_SPEED_FAST {
        "fast"
    } else {
        ""
    }
}

/// `workspaceName`.
fn workspace_name(w: EnumValue<Workspace>) -> &'static str {
    if w == Workspace::WORKSPACE_IN_PLACE { "in_place" } else { "worktree" }
}

impl Machine {
    /// `ExportConfig`: this machine's configuration. Projects the machine
    /// made for a repository's sessions (session start --repo) are not in
    /// it.
    pub fn export_config(&self) -> crate::Result<ConfigFile> {
        let roots = self.workspace_roots();
        let mut c = ConfigFile { version: CONFIG_VERSION, workspace_roots: Some(roots), ..Default::default() };
        let projects = self.st.projects()?;
        let clones = go_join(&self.cfg.data_dir.to_string_lossy(), "repos");
        for p in projects {
            if in_root(&clones, &p.path) || p.id == AIDE_BRIDGE_PROJECT {
                continue; // Aide's own (工单 #283)
            }
            c.projects.push(ConfigProject {
                id: p.id,
                path: p.path,
                workspace: workspace_name(p.workspace).into(),
                base: p.default_base_ref,
                description: p.description,
                agents: p.agents,
            });
        }
        {
            let core = self.mu.lock().unwrap();
            let mut agents: Vec<&String> = core.defaults.keys().collect();
            agents.sort();
            for a in agents {
                let d = &core.defaults[a];
                if format!("{}{}{}", d.model, d.effort, d.mode).is_empty()
                    && d.speed == AgentSpeed::AGENT_SPEED_UNSPECIFIED
                {
                    continue;
                }
                c.agent_defaults.push(ConfigAgentDefaults {
                    agent: a.clone(),
                    model: d.model.clone(),
                    effort: d.effort.clone(),
                    speed: speed_name(d.speed).into(),
                    mode: d.mode.clone(),
                    project: d.project.clone(),
                });
            }
        }
        for a in &self.customs.read().unwrap().list {
            c.custom_agents.push(export_custom(a));
        }
        c.custom_agents.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(c)
    }

    /// `ApplyConfig`: makes this machine's projects and workspace roots
    /// what c says, through apply_local; dry_run changes nothing. It checks
    /// everything first: a file with a wrong value or a project in conflict
    /// changes nothing. Agent defaults and custom agents that differ are
    /// named (owner_only) and refused with kind denied, after the rest is
    /// applied.
    pub async fn apply_config(&self, c: &ConfigFile, dry_run: bool) -> ConfigResult {
        let mut res = ConfigResult { dry_run, ..Default::default() };
        let mut steps: Vec<(usize, Command)> = Vec::new();
        let fail = |mut res: ConfigResult, kind: &str, hint: &str, message: String| {
            res.error = Some(ConfigError { kind: kind.into(), message, hint: hint.into() });
            res
        };
        if c.version != CONFIG_VERSION {
            return fail(
                res,
                "usage",
                "Export one from this version: aided config export",
                format!("the file's version is {}; this aided reads version {CONFIG_VERSION}", c.version),
            );
        }

        let mut roots = self.workspace_roots();
        if let Some(file_roots) = &c.workspace_roots {
            let mut want: Vec<String> = Vec::new();
            for r in file_roots {
                let p = match real_dir(&expand_home(r.trim())) {
                    Ok(p) => p,
                    Err(e) => {
                        return fail(
                            res,
                            "not_found",
                            "Make the folder on this machine, or change workspace_roots in the file",
                            format!("workspace root {}: {e}", aide_base::goquote::quote(r)),
                        );
                    }
                };
                if !want.contains(&p) {
                    want.push(p);
                }
            }
            if want != roots {
                res.changes.push(ConfigChange {
                    section: "workspace_roots".into(),
                    action: "update".into(),
                    ..Default::default()
                });
                steps.push((
                    res.changes.len() - 1,
                    Command::SetWorkspaceRoots(Box::new(SetWorkspaceRoots {
                        roots: want.clone(),
                        ..Default::default()
                    })),
                ));
            }
            roots = want;
        }

        let mut seen = std::collections::HashSet::new();
        for p in &c.projects {
            if !seen.insert(p.id.clone()) {
                return fail(
                    res,
                    "usage",
                    "Keep one entry per project id in the file",
                    format!("project {} is in the file twice", p.id),
                );
            }
            if !PROJECT_ID_RE.is_match(&p.id) {
                return fail(
                    res,
                    "usage",
                    "Use lowercase letters, digits, '.', '_' or '-'",
                    format!("project id {} is not a project id", aide_base::goquote::quote(&p.id)),
                );
            }
            let mode = match p.workspace.as_str() {
                "worktree" => EnumValue::from(Workspace::WORKSPACE_WORKTREE),
                "in_place" => EnumValue::from(Workspace::WORKSPACE_IN_PLACE),
                "" => EnumValue::from(Workspace::WORKSPACE_UNSPECIFIED),
                w => {
                    return fail(
                        res,
                        "usage",
                        "workspace is worktree or in_place",
                        format!("project {}: unknown workspace {}", p.id, aide_base::goquote::quote(w)),
                    );
                }
            };
            let agents = match project_agents(&p.agents, |a| self.known_agent(a)) {
                Ok(a) => a,
                Err(e) => {
                    return fail(
                        res,
                        "usage",
                        "List coding agents this machine has (aided doctor)",
                        format!("project {}: {e}", p.id),
                    );
                }
            };
            let (mode, path) = match project_workspace(mode, &p.path) {
                Ok(v) => v,
                Err(e) => {
                    return fail(
                        res,
                        "not_found",
                        "Make the folder on this machine (git clone it for a worktree project), or change its path in the file",
                        format!("project {}: {e}", p.id),
                    );
                }
            };
            if let Err(e) = check_roots(&roots, &path) {
                return fail(
                    res,
                    "outside_roots",
                    "Add a workspace root that holds it to workspace_roots, or move the project",
                    format!("project {}: {}", p.id, go_text(&e)),
                );
            }
            let base = if mode == Workspace::WORKSPACE_IN_PLACE {
                String::new()
            } else if p.base.is_empty() {
                "HEAD".into()
            } else {
                p.base.clone()
            };
            let want = Project {
                id: p.id.clone(),
                path: path.clone(),
                default_base_ref: base.clone(),
                workspace: EnumValue::from(mode),
                description: p.description.trim().to_string(),
                agents: agents.clone(),
                ..Default::default()
            };
            let have = match self.st.project(&p.id) {
                Ok(h) => h,
                Err(e) => return fail(res, "internal", "", format!("reading project {}: {}", p.id, text(&e))),
            };
            let mut action = "add";
            if let Some(have) = have {
                if have.path != want.path {
                    return fail(
                        res,
                        "invalid_state",
                        &format!("Remove it first (aided project remove {}), or give it another id in the file", p.id),
                        format!("project {} is at {} on this machine, not {}", p.id, have.path, want.path),
                    );
                }
                if have.default_base_ref == want.default_base_ref
                    && have.workspace == want.workspace
                    && have.description == want.description
                    && have.agents == want.agents
                {
                    continue;
                }
                action = "update";
            }
            res.changes.push(ConfigChange {
                section: "projects".into(),
                name: p.id.clone(),
                action: action.into(),
                ..Default::default()
            });
            steps.push((
                res.changes.len() - 1,
                Command::AddProject(Box::new(AddProject {
                    project_id: p.id.clone(),
                    path,
                    workspace: EnumValue::from(mode),
                    default_base_ref: base,
                    description: p.description.clone(),
                    agents,
                    ..Default::default()
                })),
            ));
        }

        // Set from the owner's devices only: compared, not changed.
        {
            let core = self.mu.lock().unwrap();
            for d in &c.agent_defaults {
                let have = core.defaults.get(&d.agent);
                let h = have.cloned().unwrap_or_default();
                if h.model == d.model
                    && h.effort == d.effort
                    && speed_name(h.speed) == d.speed
                    && h.mode == d.mode
                    && h.project == d.project
                {
                    continue;
                }
                res.changes.push(ConfigChange {
                    section: "agent_defaults".into(),
                    name: d.agent.clone(),
                    action: add_or_update(have.is_some()).into(),
                    owner_only: true,
                    ..Default::default()
                });
            }
        }
        {
            let customs = self.customs.read().unwrap();
            for a in &c.custom_agents {
                let k = customs.list.iter().position(|h| h.name == a.name);
                if let Some(k) = k
                    && same_custom(&export_custom(&customs.list[k]), &without_secrets(a.clone()))
                {
                    continue;
                }
                res.changes.push(ConfigChange {
                    section: "custom_agents".into(),
                    name: a.name.clone(),
                    action: add_or_update(k.is_some()).into(),
                    owner_only: true,
                    ..Default::default()
                });
            }
        }

        if !dry_run {
            for (i, cmd) in steps {
                if let Err(e) = self.apply_local(AdminCommand { command: Some(cmd), ..Default::default() }).await {
                    let kind = if is_outside_roots(&e) {
                        "outside_roots"
                    } else if e.code == ErrorCode::InvalidArgument {
                        "usage"
                    } else {
                        "internal"
                    };
                    let msg = format!("{} {}: {}", res.changes[i].section, res.changes[i].name, go_text(&e));
                    return fail(res, kind, "Fix the file and apply it again: what was applied stays", msg);
                }
                res.changes[i].applied = true;
            }
        }
        let owner: Vec<String> =
            res.changes.iter().filter(|ch| ch.owner_only).map(|ch| format!("{} {}", ch.section, ch.name)).collect();
        if !owner.is_empty() {
            let verb = if dry_run { "would not be changed" } else { "were not changed" };
            return fail(
                res,
                "denied",
                "Set them in the Aide app (Machines › this machine), or leave them out of the file; this machine's shell changes projects and workspace roots only",
                format!(
                    "{} {verb}: agent defaults and custom agents are set from the owner's devices",
                    owner.join(", ")
                ),
            );
        }
        res
    }
}

/// `exportCustom`: a custom agent without its secrets' values (agents.json
/// has none either; a secret is named, never valued).
fn export_custom(a: &CustomAgent) -> ConfigCustomAgent {
    without_secrets(ConfigCustomAgent {
        name: a.name.clone(),
        command: a.command.clone(),
        args: a.args.clone(),
        dir: a.dir.clone(),
        env: a
            .env
            .iter()
            .map(|e| ConfigEnv { name: e.name.clone(), value: e.value.clone(), secret: e.secret })
            .collect(),
    })
}

/// `withoutSecrets`: drops the value of each secret variable.
fn without_secrets(mut a: ConfigCustomAgent) -> ConfigCustomAgent {
    a.env = a
        .env
        .into_iter()
        .map(|e| {
            if e.secret || looks_secret(&e.name) {
                ConfigEnv { name: e.name, value: String::new(), secret: true }
            } else {
                e
            }
        })
        .collect();
    a
}

fn same_custom(a: &ConfigCustomAgent, b: &ConfigCustomAgent) -> bool {
    a.command == b.command && a.args == b.args && a.dir == b.dir && a.env == b.env
}

fn add_or_update(exists: bool) -> &'static str {
    if exists { "update" } else { "add" }
}

#[cfg(test)]
mod tests;
