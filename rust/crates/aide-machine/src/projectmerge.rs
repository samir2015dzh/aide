//! `projectmerge.go`: one folder is one project (工单 #297); MergeProjects
//! folds duplicates, made before AddProject merged them, into the oldest.
//! What the store and the counts keep of merges (`project_merges`,
//! `recordMerge`, `MergedInto`, `MoveProjectSessions`) and the folders'
//! keys (`folderKeeps`, `folderProject`, `unionAgents`) are M1.1's, in
//! store.rs and projectname.rs.

use aide_base::paths::same_folder;
use aide_identity::pb::MergeProjects;
use aide_proto::aide::machine::v1::ListAutomationsResponse;
use connectrpc::ErrorCode;

use crate::projectname::{AIDE_BRIDGE_PROJECT, union_agents};
use crate::sessions::Sessions;
use crate::store::{Project, ProjectMerge};
use crate::writer::WriteOp;
use crate::{Machine, Result, cerr};

/// `kAutomations` (automations.go, M3.5): the automations, one
/// ListAutomationsResponse.
const K_AUTOMATIONS: &str = "automations";

impl Machine {
    /// `mergeProjects`: folds the projects c drops into the one it keeps:
    /// the kept one takes their agents, their sessions (and those deleted),
    /// the automations and agent defaults that name them; then they are
    /// removed. Their own settings (name, permission preset, auto-allow) go
    /// with them.
    pub(crate) async fn merge_projects(&self, c: &MergeProjects) -> Result<String> {
        let projects = self.st.projects()?;
        let find = |id: &str| projects.iter().find(|p| p.id == id).cloned();
        let Some(mut keep) = find(&c.keep_project_id) else {
            return Err(cerr(ErrorCode::NotFound, format!("no project {:?} here", c.keep_project_id)));
        };
        if c.drop_project_ids.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, format!("which projects to merge into {:?}?", keep.id)));
        }
        let mut drop: Vec<String> = Vec::new();
        let mut agents = keep.agents.clone();
        for id in &c.drop_project_ids {
            let Some(d) = find(id) else {
                return Err(cerr(ErrorCode::NotFound, format!("no project {id:?} here")));
            };
            if *id == keep.id
                || id == AIDE_BRIDGE_PROJECT
                || keep.id == AIDE_BRIDGE_PROJECT
                || !same_folder(&d.path, &keep.path)
            {
                return Err(cerr(
                    ErrorCode::InvalidArgument,
                    format!("project {id:?} is not the folder of project {:?} ({})", keep.id, keep.path),
                ));
            }
            if !drop.contains(id) {
                drop.push(id.clone());
                agents = union_agents(&agents, &d.agents);
            }
        }
        keep.agents = agents;
        self.st.put_project(&keep)?;
        let res = self.merge_into(&drop, &keep).await;
        self.changes().project(&keep.id);
        res?;
        Ok(format!("projects {} merged into {}", drop.join(", "), keep.id))
    }

    /// mergeProjects once the kept project took the agents.
    async fn merge_into(&self, drop: &[String], keep: &Project) -> Result<()> {
        // What merged into what is kept (工单 #298), with the work counts of
        // the projects dropped folded into the kept one's, in the writer's
        // order with the turns being counted: a session started with a
        // dropped id from now on is started in the kept one.
        let op =
            WriteOp { merge: Some(ProjectMerge { from: drop.to_vec(), to: keep.id.clone() }), ..Default::default() };
        self.sessions.sync(op).await?;
        for id in drop {
            self.st.delete_project(id)?;
            self.changes().project(id);
        }
        self.sessions.move_project(drop, &keep.id)?;
        self.move_automations(drop, &keep.id)?;
        for id in drop {
            self.move_default_project(id, &keep.id);
        }
        Ok(())
    }

    /// `moveAutomations`: the automations of projects from start their
    /// sessions in project to. (Go holds the automations' lock, M3.5's,
    /// while it does.)
    fn move_automations(&self, from: &[String], to: &str) -> Result<()> {
        let mut l = ListAutomationsResponse::default();
        self.st.get_proto(K_AUTOMATIONS, &mut l)?;
        let mut moved = false;
        for a in &mut l.automations {
            if from.contains(&a.project_id) {
                a.project_id = to.to_string();
                moved = true;
            }
        }
        if !moved {
            return Ok(());
        }
        self.st.set_proto(K_AUTOMATIONS, &ListAutomationsResponse { automations: l.automations, ..Default::default() })
    }
}

impl Sessions {
    /// `moveProject`: the sessions of projects from (stored, live and
    /// deleted) are of project to.
    pub(crate) fn move_project(&self, from: &[String], to: &str) -> Result<()> {
        self.st.move_project_sessions(from, to)?;
        for l in self.all_live() {
            let moved = {
                let mut st = l.mu.lock().unwrap();
                let moved = from.contains(&st.row.project_id);
                if moved {
                    st.row.project_id = to.to_string();
                }
                moved
            };
            if moved {
                self.changed(&l.id);
            }
        }
        Ok(())
    }
}
