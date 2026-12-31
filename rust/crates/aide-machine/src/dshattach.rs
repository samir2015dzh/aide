//! The DSH sessions Aide starts put in DSH Desktop's
//! sidebar (工单 #313): each in the workspace of its folder (an Aide
//! worktree: a workspace "<project> · Aide" of its own), through the
//! plugin's attach. Once placed, or once there is nothing to place, its
//! store note dsh-attached/<ref> keeps it from being asked again.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use crate::Machine;
use crate::dshbridge::{Bridge, BridgeErr};
use crate::store::Store;

/// `dshAttachRetry`: how long a session that could not be placed waits.
pub(crate) const DSH_ATTACH_RETRY: Duration = Duration::from_secs(60);

pub(crate) fn dsh_attached_key(r#ref: &str) -> String {
    format!("dsh-attached/{}", r#ref)
}

/// `dshAttacher`: when each session not placed (archived, discarded) yet
/// is tried again, while the plugin answers.
#[derive(Default)]
pub(crate) struct DshAttacher {
    pub(crate) later: HashMap<String, Instant>,
    pub(crate) archive_later: HashMap<String, Instant>,
    pub(crate) discard_later: HashMap<String, Instant>,
    pub(crate) archive_too_old: bool,
    /// When the log of a session whose turn was cut short was last written, as it was read.
    pub(crate) logs_read: HashMap<String, SystemTime>,
}

/// `dshUnplaced`: a DSH session Aide started and DSH Desktop's sidebar does
/// not have yet.
pub(crate) struct Unplaced {
    pub(crate) r#ref: String,
    project_id: String,
    worktree: String,
}

impl Store {
    pub(crate) fn dsh_unplaced(&self) -> crate::Result<Vec<Unplaced>> {
        self.read(|db| {
            let mut s = db.prepare(
                "SELECT provider_ref, project_id, worktree FROM sessions
		WHERE agent=? AND provider_ref!='' AND project_id!=?
		AND NOT EXISTS (SELECT 1 FROM kv WHERE kv.key='dsh-attached/' || sessions.provider_ref)
		ORDER BY created_at",
            )?;
            let rows = s.query_map(
                aide_sqlite::rusqlite::params![crate::defaults::DSH_AGENT, crate::projectname::AIDE_BRIDGE_PROJECT],
                |r| Ok(Unplaced { r#ref: r.get(0)?, project_id: r.get(1)?, worktree: r.get(2)? }),
            )?;
            rows.collect()
        })
    }
}

fn clean(p: &str) -> String {
    aide_base::paths::clean(p)
}

pub(crate) fn later_than(m: &HashMap<String, Instant>, k: &str, now: Instant) -> bool {
    m.get(k).is_some_and(|t| now < *t)
}

impl Machine {
    /// `dshWorkspaceTitle`: the title of the workspace a session working in
    /// folder goes in: "" for the project's own folder (its workspace is the
    /// folder's), "<project> · Aide" for a worktree of it.
    pub(crate) fn dsh_workspace_title(&self, project_id: &str, folder: &str) -> String {
        match self.st.project(project_id) {
            Ok(Some(p)) if clean(folder) != clean(&p.path) => {
                let name = if p.name.is_empty() {
                    Path::new(&p.path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
                } else {
                    p.name.clone()
                };
                format!("{name} · Aide")
            }
            _ => String::new(),
        }
    }

    /// `attachDSHSessions`: puts the DSH sessions Aide started in DSH
    /// Desktop's sidebar, those the plugin can place now.
    pub(crate) async fn attach_dsh_sessions(&self, b: &mut Bridge, a: &mut DshAttacher) {
        if !b.hello.has("attach") {
            return;
        }
        let todo = match self.st.dsh_unplaced() {
            Ok(t) => t,
            Err(e) => {
                self.warn("DSH sessions to put in DSH Desktop's sidebar not read", &[("err", crate::text(&e))]);
                return;
            }
        };
        let now = Instant::now();
        for u in todo {
            if later_than(&a.later, &u.r#ref, now) {
                continue;
            }
            let title = self.dsh_workspace_title(&u.project_id, &u.worktree);
            match b.attach(Duration::from_secs(15), &u.r#ref, &title).await {
                Ok(w) => {
                    let _ = self.st.set(&dsh_attached_key(&u.r#ref), w.workspace_id.as_bytes());
                    a.later.remove(&u.r#ref);
                    if w.added {
                        self.info(
                            "DSH session put in DSH Desktop's sidebar",
                            &[
                                ("session", u.r#ref.clone()),
                                ("workspace", w.path.clone()),
                                ("created", w.created.to_string()),
                            ],
                        );
                    }
                }
                Err(BridgeErr::Refused { code, message }) => match code.as_str() {
                    "gone" | "bad-request" => {
                        self.info(
                            "DSH session not put in DSH Desktop's sidebar",
                            &[("session", u.r#ref.clone()), ("code", code.clone()), ("err", message)],
                        );
                        let _ = self.st.set(&dsh_attached_key(&u.r#ref), code.as_bytes());
                    }
                    "unavailable" => return, // this DSH keeps no workspaces: nothing to place
                    _ => {
                        if !a.later.contains_key(&u.r#ref) && code != "not-found" {
                            self.warn(
                                "DSH session not put in DSH Desktop's sidebar",
                                &[("session", u.r#ref.clone()), ("code", code), ("err", message)],
                            );
                        }
                        a.later.insert(u.r#ref, now + DSH_ATTACH_RETRY);
                    }
                },
                Err(_) => return, // the plugin stopped answering: the next connection goes on
            }
        }
    }
}
