//! `projectname.go`: a project's default name (工单 #88): its folder's.
//! The owner's apps make a project's id of its folder's name in lowercase
//! ASCII (signin.ts projectIdFromFolder), so a folder named in Chinese
//! ("D:\报表") got a placeholder id, "project" or "project-2", which said
//! nothing of the folder. A new project whose id was made so is named by
//! its folder now (one given an id of its own keeps being shown by it), and
//! one still under such a placeholder is named so as the machine opens its
//! store.
//!
//! With the folder helpers of projectmerge.go that adding a project uses
//! (工单 #297: one folder is one project).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::Result;
use crate::services_m11::MAX_PROJECT_NAME;
use crate::store::{Project, Store};

/// `aideBridgeProject` (dshinstall.go): Aide's own DSH plugin project,
/// which is no one's folder.
pub(crate) const AIDE_BRIDGE_PROJECT: &str = "aide-dsh-bridge";

/// `folderOf`: a path's last folder, with either separator ("D:\报表" →
/// "报表", "/home/me/app/" → "app"); "" for a drive or the root alone.
pub(crate) fn folder_of(path: &str) -> String {
    let Some(last) = path.split(['/', '\\']).rfind(|p| !p.is_empty()) else {
        return String::new();
    };
    let f = last.trim();
    if f.ends_with(':') {
        return String::new(); // "D:"
    }
    f.to_string()
}

/// `folderID`: what the apps make of folder f before making it unique: its
/// name in lowercase ASCII ("project" when nothing of it is).
pub(crate) fn folder_id(f: &str) -> String {
    let mapped: String = f
        .to_lowercase()
        .chars()
        .map(|r| if r.is_ascii_lowercase() || r.is_ascii_digit() || r == '.' || r == '_' || r == '-' { r } else { '-' })
        .collect();
    let mut s = mapped.trim_start_matches(['-', '.', '_']).to_string();
    if s.is_empty() {
        s = "project".into();
    }
    let r: Vec<char> = s.chars().collect();
    if r.len() > 60 {
        s = r[..60].iter().collect();
    }
    s
}

/// `autoID`: id is what the apps make of folder f — folderID, with "-2",
/// "-3", … when taken.
pub(crate) fn auto_id(id: &str, f: &str) -> bool {
    let s = folder_id(f);
    if id == s {
        return true;
    }
    match id.strip_prefix(&format!("{s}-")) {
        Some(n) => !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// `projectIDFromFolder`: the id the apps give a new project in folder f
/// (signin.ts projectIdFromFolder), unique among projects.
pub(crate) fn project_id_from_folder(f: &str, projects: &[Project]) -> String {
    let s = folder_id(f);
    let taken = |id: &str| projects.iter().any(|p| p.id == id);
    let mut id = s.clone();
    let mut n = 2;
    while taken(&id) {
        id = format!("{s}-{n}");
        n += 1;
    }
    id
}

/// `folderName`: the name a new project in path is shown by: its folder's,
/// with "-2", "-3", … when another project is shown by that already; ""
/// when it is shown so by its id already, its id is not one made of its
/// folder (the owner chose it), or its folder has no name.
pub(crate) fn folder_name(id: &str, path: &str, others: &[Project]) -> String {
    let mut f = folder_of(path);
    if f.is_empty() || f == id || !auto_id(id, &f) {
        return String::new();
    }
    let r: Vec<char> = f.chars().collect();
    if r.len() > MAX_PROJECT_NAME - 4 {
        f = r[..MAX_PROJECT_NAME - 4].iter().collect();
    }
    let mut taken: HashSet<&str> = HashSet::new();
    for o in others {
        if o.id != id {
            taken.insert(&o.id);
            if !o.name.is_empty() {
                taken.insert(&o.name);
            }
        }
    }
    let mut name = f.clone();
    let mut n = 2;
    while taken.contains(name.as_str()) {
        name = format!("{f}-{n}");
        n += 1;
    }
    name
}

static PLACEHOLDER_ID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("^project(-[0-9]+)?$").unwrap());

/// `placeheld`: the project is still shown by the placeholder id the apps
/// made for its folder. All three hold: the owner never named it; its id is
/// "project" or "project-N"; and that id is what the apps' rule makes of
/// its folder's name.
pub(crate) fn placeheld(p: &Project) -> bool {
    let f = folder_of(&p.path);
    p.name.is_empty() && PLACEHOLDER_ID.is_match(&p.id) && !f.is_empty() && auto_id(&p.id, &f)
}

impl Store {
    /// `nameByFolder`: names the projects still shown by a placeholder id
    /// by their folders (once: a named one is no longer placeheld).
    pub(crate) fn name_by_folder(&self) -> Result<()> {
        let mut projects = self.projects()?;
        for i in 0..projects.len() {
            if !placeheld(&projects[i]) {
                continue;
            }
            let name = folder_name(&projects[i].id, &projects[i].path, &projects);
            if name.is_empty() || name.chars().count() > MAX_PROJECT_NAME {
                continue;
            }
            self.set_project_name(&projects[i].id, &name)?;
            projects[i].name = name;
        }
        Ok(())
    }
}

/// `folderIsProject` (projectmerge.go): opens what adding a folder that is a
/// project already says; the owner reads the project from it
/// (FolderIsProject).
pub(crate) const FOLDER_IS_PROJECT: &str = "the folder is project ";

/// `FolderIsProject`: the project an AddProject's result says the folder
/// is already, if it says so.
pub fn folder_is_project(result: &str) -> Option<String> {
    let rest = result.strip_prefix(FOLDER_IS_PROJECT)?;
    let (id, _) = rest.split_once(' ')?;
    (!id.is_empty()).then(|| id.to_string())
}

/// `folderKeeps` (projectmerge.go): each project that is a duplicate, to the
/// one kept of its folder: the oldest, by id when added together. Aide's own
/// DSH plugin project is no one's.
pub(crate) fn folder_keeps(projects: &[Project]) -> HashMap<String, String> {
    let mut by_folder: HashMap<String, Vec<&Project>> = HashMap::new();
    for p in projects {
        if p.id != AIDE_BRIDGE_PROJECT {
            by_folder.entry(aide_base::paths::folder_key(&p.path)).or_default().push(p);
        }
    }
    let mut out = HashMap::new();
    for g in by_folder.values() {
        let keep = g.iter().min_by(|a, b| a.created.cmp(&b.created).then_with(|| a.id.cmp(&b.id))).unwrap();
        for p in g {
            if p.id != keep.id {
                out.insert(p.id.clone(), keep.id.clone());
            }
        }
    }
    out
}

/// `folderProject` (projectmerge.go): the project kept of path's folder, if
/// there is one.
pub(crate) fn folder_project(projects: &[Project], path: &str) -> Option<Project> {
    let keeps = folder_keeps(projects);
    projects
        .iter()
        .find(|p| {
            p.id != AIDE_BRIDGE_PROJECT && !keeps.contains_key(&p.id) && aide_base::paths::same_folder(&p.path, path)
        })
        .cloned()
}

/// `unionAgents` (projectmerge.go): the agents that may work in either of
/// two projects (none: all, in either).
pub(crate) fn union_agents(a: &[String], b: &[String]) -> Vec<String> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = a.to_vec();
    for x in b {
        if !out.contains(x) {
            out.push(x.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests;
