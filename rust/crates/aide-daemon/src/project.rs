//! `aided project` and `aided roots` (project.go, roots.go): through the
//! running machine's control socket, or the machine opened when none runs.

use std::path::Path;
use std::sync::Arc;

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AddProject, AdminCommand, RemoveProject, SetWorkspaceRoots, Workspace};
use aide_machine::{Machine, Roots, control_request};
use aide_proto::aide::machine::v1::ListProjectsResponse;

use crate::{machine_dir, open_machine, rt};
use aide_cli::cobra::{Args, Cmd, Ctx, Fail, Flag};

/// `projectName`: an id from a folder's name.
pub fn project_name(folder: &str) -> String {
    let mut s = String::new();
    let mut dash = false;
    for c in folder.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-' {
            s.push(c);
            dash = false;
        } else if !dash {
            s.push('-');
            dash = true;
        }
    }
    let s = s.trim_matches(|c| c == '-' || c == '.' || c == '_').to_string();
    if s.is_empty() {
        return "project".into();
    }
    s.chars().take(60).collect()
}

/// `applyLocal`: an admin command of the machine's own user, through the
/// running machine, or the machine opened.
pub async fn apply_local(ctx: &Ctx, cmd: Command) -> Result<String, Fail> {
    let cmd = AdminCommand { command: Some(cmd), ..Default::default() };
    let body = serde_json::to_vec(&cmd)?;
    if let Some(out) = control_request(&machine_dir(ctx), "POST", "/settings", body).await.map_err(|e| go(&e))? {
        return Ok(String::from_utf8_lossy(&out).into_owned());
    }
    let n = open_machine(ctx)?;
    if !n.paired() {
        n.close();
        return Err(Fail::Msg("this machine is not logged in yet; run `aided login <server>`".into()));
    }
    let r = n.apply_local(cmd).await;
    n.close();
    r.map_err(|e| go(&e))
}

/// An error of the machine's, as Go's aided prints it.
pub fn go(e: &aide_machine::Error) -> Fail {
    Fail::Msg(aide_machine::go_text(e))
}

fn add(ctx: &mut Ctx) -> Result<(), Fail> {
    let arg = ctx.args[0].clone();
    let mut dir = arg.clone();
    if let Some(rest) = dir.strip_prefix("~/") {
        dir = Path::new(&std::env::var("HOME").unwrap_or_default()).join(rest).to_string_lossy().into_owned();
    }
    let abs = std::path::absolute(&dir).map_err(|e| Fail::Msg(e.to_string()))?;
    let dir = aide_base::paths::clean(&abs.to_string_lossy());
    if !std::fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err(Fail::Msg(format!("{arg} is not a folder")));
    }
    let mut name = ctx.str("name");
    if name.is_empty() {
        name = project_name(&Path::new(&dir).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    }
    let in_place = ctx.bool("in-place");
    let base = ctx.str("base");
    let mut p = AddProject {
        project_id: name.clone(),
        path: dir,
        default_base_ref: base.clone(),
        workspace: Workspace::WORKSPACE_WORKTREE.into(),
        ..Default::default()
    };
    if in_place {
        p.workspace = Workspace::WORKSPACE_IN_PLACE.into();
        p.default_base_ref.clear();
    }
    for a in ctx.str("agents").split(',') {
        let a = a.trim();
        if !a.is_empty() {
            p.agents.push(a.to_string());
        }
    }
    let agents = p.agents.clone();
    rt().block_on(apply_local(ctx, Command::AddProject(Box::new(p))))?;
    let mut how = if in_place { "in place".to_string() } else { "separate worktrees".to_string() };
    if !base.is_empty() {
        how += &format!(", base {base}");
    }
    let who = if agents.is_empty() { "every coding agent".to_string() } else { agents.join(", ") };
    println!("✓ Added project “{name}” ({how}) for {who}");
    Ok(())
}

/// `project list`.
pub async fn list(ctx: &Ctx) -> Result<(), Fail> {
    let mut projects: Vec<(String, String)> = Vec::new();
    if let Some(out) = control_request(&machine_dir(ctx), "GET", "/projects", Vec::new()).await.map_err(|e| go(&e))? {
        let res: ListProjectsResponse = serde_json::from_slice(&out)?;
        projects = res.projects.into_iter().map(|p| (p.project_id, p.path)).collect();
    } else {
        let n = open_machine(ctx)?;
        let ps = n.store().projects();
        n.close();
        for p in ps.map_err(|e| go(&e))? {
            projects.push((p.id, p.path));
        }
    }
    if projects.is_empty() {
        println!("No projects yet: aided project add <folder>");
    }
    for (id, path) in projects {
        println!("{id:<20} {path}");
    }
    Ok(())
}

pub fn project_command() -> Cmd {
    Cmd::new("project", "This machine's projects: the folders agents may work in")
        .child(
            Cmd::new("add <folder>", "Add a folder as a project (a separate worktree per session, or --in-place)")
                .example("  aided project add ~/code/app\n  aided project add ~/notes --in-place --agents claude")
                .args(Args::Exact(1))
                .flag(Flag::str("name", "", "the project's name (default: from the folder)"))
                .flag(Flag::bool("in-place", "agents change this folder directly, with no worktree"))
                .flag(Flag::str("base", "", "the branch new sessions start from (default: the current one)"))
                .flag(Flag::str("agents", "", "the coding agents that may use it, comma-separated (default: all)"))
                .run(add),
        )
        .child(Cmd::new("remove <name>", "Stop using a project (the folder stays)").args(Args::Exact(1)).run(|ctx| {
            let id = ctx.args[0].clone();
            let cmd = Command::RemoveProject(Box::new(RemoveProject { project_id: id.clone(), ..Default::default() }));
            rt().block_on(apply_local(ctx, cmd))?;
            println!("✓ Removed project “{id}”; its folder stays");
            Ok(())
        }))
        .child(Cmd::new("list", "List this machine's projects").run(|ctx| rt().block_on(list(ctx))))
}

fn set_roots(ctx: &Ctx, roots: Vec<String>) -> Result<(), Fail> {
    let cmd = Command::SetWorkspaceRoots(Box::new(SetWorkspaceRoots { roots, ..Default::default() }));
    let msg = rt().block_on(apply_local(ctx, cmd))?;
    println!("✓ {msg}");
    Ok(())
}

fn show_roots(ctx: &mut Ctx) -> Result<(), Fail> {
    let r: Roots = rt().block_on(async {
        match control_request(&machine_dir(ctx), "GET", "/roots", Vec::new()).await.map_err(|e| go(&e))? {
            Some(out) => Ok::<Roots, Fail>(serde_json::from_slice(&out)?),
            None => {
                let n: Arc<Machine> = open_machine(ctx)?;
                let r = n.roots();
                n.close();
                Ok(r)
            }
        }
    })?;
    let roots = r.roots.unwrap_or_default();
    if roots.is_empty() {
        println!("No workspace roots: any folder. Set some: aided roots set <folder>…");
    }
    for root in roots {
        println!("{root}");
    }
    for p in r.outside.unwrap_or_default() {
        println!("! project {p} is outside the roots: it stays usable (aided project remove <name> to stop using it)");
    }
    Ok(())
}

pub fn roots_command() -> Cmd {
    Cmd::new(
        "roots",
        "This machine's workspace roots: the only folders devices may browse, make projects of and run commands in",
    )
    .long(
        "Show this machine's workspace roots. With roots set, the owner's devices
browse folders and add projects only inside them, and agents' commands
(aide machine exec --workdir) start only inside them. With none, any folder
is, as before roots. Projects added before stay usable; they are named here.",
    )
    .args(Args::None)
    .run(show_roots)
    .child(
        Cmd::new("set <folder>…", "Set the workspace roots (replacing those set before)")
            .example("  aided roots set ~/code /srv/deploy")
            .args(Args::Min(1))
            .run(|ctx| set_roots(ctx, ctx.args.clone())),
    )
    .child(
        Cmd::new("clear", "Remove the workspace roots: any folder again")
            .args(Args::None)
            .run(|ctx| set_roots(ctx, Vec::new())),
    )
}

#[cfg(test)]
mod tests {
    use super::project_name;

    #[test]
    fn project_names_from_folders() {
        assert_eq!(project_name("My App"), "my-app");
        assert_eq!(project_name("..x__"), "x");
        assert_eq!(project_name("—"), "project");
        assert_eq!(project_name(&"a".repeat(80)).len(), 60);
    }
}
