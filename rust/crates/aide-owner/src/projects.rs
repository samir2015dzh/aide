//! `owner.go`'s projects (2585–2816): adding one, or the agents to the
//! project its folder is already (工单 #297), merging projects that are one
//! folder, their names, permissions, auto-allow and .antigravityignore,
//! removing one, and listing them over every machine that answers.
//!
//! The followed machines' projects are the replica's; the others are
//! asked.

use std::sync::{Arc, Mutex};

use aide_identity::pb::{
    AddProject, MergeProjects, RemoveProject, SetProjectAutoAllow, SetProjectName, SetProjectPermission,
};
use aide_proto::aide::local::v1::{
    AddProjectRequest, GetProjectIgnoreRequest, ListProjectsResponse, Machine as LocalMachineView,
    MergeProjectsRequest, Project, RenameProjectRequest, SetProjectAutoAllowRequest, SetProjectIgnoreRequest,
    SetProjectPermissionRequest,
};
use aide_proto::aide::machine::v1 as machinev1;

use crate::Result;
use crate::localmachine::LocalMachine;
use crate::owner::Owner;
use crate::projectmerge::folder_is_project;

/// A machine's project, as this device lists it.
pub(crate) fn project_of(machine_id: &str, p: &machinev1::Project) -> Project {
    Project {
        machine_id: machine_id.to_string(),
        project_id: p.project_id.clone(),
        default_base_ref: p.default_base_ref.clone(),
        workspace: p.workspace,
        description: p.description.clone(),
        agents: p.agents.clone(),
        path: p.path.clone(),
        name: p.name.clone(),
        dsh_preset: p.dsh_preset.clone(),
        acp_auto_allow: p.acp_auto_allow.clone(),
        has_antigravity_ignore: p.has_antigravity_ignore,
        duplicate_of: p.duplicate_of.clone(),
        merged_project_ids: p.merged_project_ids.clone(),
        ..Default::default()
    }
}

/// `addedProject` is the project a folder added as id is now (工单 #297):
/// id when it is listed as its own, the one it duplicates when it is one,
/// else (added to a folder that was a project already) the one kept of
/// its folder.
pub(crate) fn added_project(res: &machinev1::ListProjectsResponse, id: &str, path: &str) -> String {
    let mut found = "";
    for p in &res.projects {
        if p.project_id == id {
            return if p.duplicate_of.is_empty() { id.to_string() } else { p.duplicate_of.clone() };
        }
        if found.is_empty() && p.duplicate_of.is_empty() && aide_base::paths::same_folder(&p.path, path) {
            found = &p.project_id;
        }
    }
    if found.is_empty() { id.to_string() } else { found.to_string() }
}

/// `onMachine` for a machine's projects: this device's own in process,
/// any other end to end.
async fn on_machine<T>(
    o: &Arc<Owner>,
    machine_id: &str,
    local: impl FnOnce(Arc<dyn LocalMachine>) -> crate::localmachine::BoxFuture<'static, Result<T>>,
    remote: impl AsyncFnOnce(aide_peer::Machine) -> Result<T>,
) -> Result<T> {
    let m = o.find_machine(machine_id).await?;
    if m.local
        && let Some(l) = o.local()
    {
        return local(l).await;
    }
    let n = o.machine_client(&m.machine_id).await?;
    remote(n).await
}

impl Owner {
    /// `AddProject` adds a project, or the agents to the project that is
    /// its folder already (工单 #297): the project it is, as the machine
    /// lists it now.
    pub async fn add_project(self: &Arc<Self>, req: &AddProjectRequest) -> Result<String> {
        let cmd = AddProject {
            project_id: req.project_id.clone(),
            path: req.path.clone(),
            default_base_ref: req.default_base_ref.clone(),
            workspace: req.workspace,
            description: req.description.clone(),
            agents: req.agents.clone(),
            ..Default::default()
        };
        let msg = self.admin(&req.machine_id, cmd.into()).await?;
        if let Some(id) = folder_is_project(&msg) {
            return Ok(id.to_string());
        }
        let res = on_machine(
            self,
            &req.machine_id,
            |l| Box::pin(async move { l.list_projects().await }),
            async |n| Ok(n.info().list_projects(machinev1::ListProjectsRequest::default()).await?.into_owned()),
        )
        .await;
        match res {
            Ok(res) => Ok(added_project(&res, &req.project_id, &req.path)),
            Err(_) => Ok(req.project_id.clone()), // added; which project it is, the next list says
        }
    }

    /// `MergeProjects` folds projects that are one folder into one
    /// (工单 #297).
    pub async fn merge_projects(self: &Arc<Self>, req: &MergeProjectsRequest) -> Result<()> {
        let cmd = MergeProjects {
            keep_project_id: req.keep_project_id.clone(),
            drop_project_ids: req.drop_project_ids.clone(),
            ..Default::default()
        };
        self.admin(&req.machine_id, cmd.into()).await?;
        // the merge is done; what still names the old ids follows it (工单 #298)
        self.repoint_merged(&req.machine_id, &req.keep_project_id, &req.drop_project_ids, true).await;
        Ok(())
    }

    /// `RenameProject` names a project as the owner knows it.
    pub async fn rename_project(self: &Arc<Self>, req: &RenameProjectRequest) -> Result<()> {
        let cmd = SetProjectName { project_id: req.project_id.clone(), name: req.name.clone(), ..Default::default() };
        self.admin(&req.machine_id, cmd.into()).await.map(|_| ())
    }

    /// `SetProjectPermission` sets the DSH permission preset a project's
    /// DSH sessions start with.
    pub async fn set_project_permission(self: &Arc<Self>, req: &SetProjectPermissionRequest) -> Result<()> {
        let cmd = SetProjectPermission {
            project_id: req.project_id.clone(),
            dsh_preset: req.dsh_preset.clone(),
            ..Default::default()
        };
        self.admin(&req.machine_id, cmd.into()).await.map(|_| ())
    }

    /// `SetProjectAutoAllow` sets scoped read-only auto-allow for ACP
    /// sessions on a project (工单 #210).
    pub async fn set_project_auto_allow(self: &Arc<Self>, req: &SetProjectAutoAllowRequest) -> Result<()> {
        let cmd = SetProjectAutoAllow {
            project_id: req.project_id.clone(),
            acp_auto_allow: req.acp_auto_allow.clone(),
            ..Default::default()
        };
        self.admin(&req.machine_id, cmd.into()).await.map(|_| ())
    }

    /// `GetProjectIgnore` reads a project's .antigravityignore file on its
    /// machine (工单 #216).
    pub async fn get_project_ignore(
        self: &Arc<Self>,
        req: &GetProjectIgnoreRequest,
    ) -> Result<machinev1::GetProjectIgnoreResponse> {
        let id = req.project_id.clone();
        let id2 = id.clone();
        on_machine(
            self,
            &req.machine_id,
            move |l| Box::pin(async move { l.get_project_ignore(&id) }),
            async move |n| {
                let r = machinev1::GetProjectIgnoreRequest { project_id: id2, ..Default::default() };
                Ok(n.admin().get_project_ignore(r).await?.into_owned())
            },
        )
        .await
    }

    /// `SetProjectIgnore` updates a project's .antigravityignore file on
    /// its machine (工单 #216).
    pub async fn set_project_ignore(
        self: &Arc<Self>,
        req: &SetProjectIgnoreRequest,
    ) -> Result<machinev1::SetProjectIgnoreResponse> {
        let (id, content) = (req.project_id.clone(), req.content.clone());
        let (id2, content2) = (id.clone(), content.clone());
        on_machine(
            self,
            &req.machine_id,
            move |l| Box::pin(async move { l.set_project_ignore(&id, &content) }),
            async move |n| {
                let r = machinev1::SetProjectIgnoreRequest { project_id: id2, content: content2, ..Default::default() };
                Ok(n.admin().set_project_ignore(r).await?.into_owned())
            },
        )
        .await
    }

    /// `RemoveProject`.
    pub async fn remove_project(self: &Arc<Self>, machine_id: &str, project_id: &str) -> Result<()> {
        let cmd = RemoveProject { project_id: project_id.to_string(), ..Default::default() };
        self.admin(machine_id, cmd.into()).await.map(|_| ())
    }

    /// `ListProjects`: the projects of every machine that answers (or of
    /// one), and those that did not, unreachable.
    pub async fn list_projects(self: &Arc<Self>, machine_id: &str) -> Result<ListProjectsResponse> {
        let (on, off) = self.online_machines(machine_id).await?;
        let mut out = ListProjectsResponse { unreachable: off, ..Default::default() };
        let held = crate::replica::held();
        let mut ask = Vec::new();
        self.rep.with_feeds(|feeds| {
            for n in on {
                match feeds.and_then(|f| f.get(&n.machine_id)) {
                    Some(f) if !n.local && (f.ready || held) => {
                        out.projects.extend(f.projects.iter().cloned()) // as last known, when not followed now
                    }
                    _ if n.local || !held => ask.push(n),
                    _ => {}
                }
            }
        });
        let got: Arc<Mutex<Vec<Project>>> = Arc::default();
        let add = |res: &machinev1::ListProjectsResponse, meta: &LocalMachineView, got: &Mutex<Vec<Project>>| {
            got.lock().unwrap().extend(res.projects.iter().map(|p| project_of(&meta.machine_id, p)));
        };
        let (g1, g2) = (got.clone(), got.clone());
        let (bad, err) = self
            .fan_out(
                &ask,
                move |l, meta| {
                    let g = g1.clone();
                    async move {
                        let res = l.list_projects().await?;
                        add(&res, &meta, &g);
                        Ok(())
                    }
                },
                move |n, meta| {
                    let g = g2.clone();
                    async move {
                        let res = n.info().list_projects(machinev1::ListProjectsRequest::default()).await?.into_owned();
                        add(&res, &meta, &g);
                        Ok(())
                    }
                },
            )
            .await;
        out.projects.extend(std::mem::take(&mut *got.lock().unwrap()));
        out.unreachable.extend(bad);
        // A merge another device made, or whose grants and contacts were
        // left behind: set them to the kept project now (工单 #298).
        for p in &out.projects {
            if !p.merged_project_ids.is_empty() {
                tokio::spawn(self.repoint_merged(&p.machine_id, &p.project_id, &p.merged_project_ids, false));
            }
        }
        match err {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// addedProject: the id when it is its own project, the one it
    /// duplicates, or the one kept of its folder.
    #[test]
    fn added_project_says_which() {
        let p = |id: &str, path: &str, dup: &str| machinev1::Project {
            project_id: id.into(),
            path: path.into(),
            duplicate_of: dup.into(),
            ..Default::default()
        };
        let res = machinev1::ListProjectsResponse {
            projects: vec![p("acme", "/w/acme", ""), p("other", "/w/acme", "acme"), p("tools", "/w/tools", "")],
            ..Default::default()
        };
        assert_eq!(added_project(&res, "acme", "/w/acme"), "acme");
        assert_eq!(added_project(&res, "other", "/w/acme"), "acme");
        assert_eq!(added_project(&res, "acme-2", "/w/acme/"), "acme");
        assert_eq!(added_project(&res, "new", "/w/new"), "new");
    }
}
