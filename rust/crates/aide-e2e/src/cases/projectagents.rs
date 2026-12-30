use aide_e2e::*;

/// An owner's computer with Gemini and Cursor (scripted) for its agent, and
/// a repository that is no project yet.
#[track_caller]
fn gemini_and_cursor(t: &T) -> (OwnerMac, String) {
    let fake = program(&bin_dir(t), "fakeacp");
    let state = join(&[&t.temp_dir(), "fakeacp"]);
    let env = [("AIDE_GEMINI_BIN", &fake), ("AIDE_CURSOR_BIN", &fake), ("FAKE_ACP_STATE", &state)];
    let how = Setup {
        env: env.map(|(name, v)| format!("{name}={v}")).to_vec(),
        grant: Some(lv1::GrantSpec { agents: strings(&["gemini", "cursor"]), ..Default::default() }),
        ..Setup::default()
    };
    (OwnerMac::with(t, how), git_repo(t, &[("README.md", "# site\n")]))
}

/// The owner adds a project set up for agent; its id.
fn add_for(w: &OwnerMac, id: &str, path: &str, agent: &str) -> Result<String, ConnectError> {
    let req = lv1::AddProjectRequest {
        machine_id: w.machine_id.clone(),
        project_id: id.into(),
        path: path.into(),
        agents: strings(&[agent]),
        ..Default::default()
    };
    w.app().add_project(req).map(|r| r.project_id)
}

/// The projects the agent CLI lists, each with its agents in order.
#[track_caller]
fn listed(w: &OwnerMac) -> Vec<(String, Vec<String>)> {
    let doc = json_doc(&w.t, &w.cli(secs(30), &["project", "list", "-o", "json"]));
    let of = |p: &Value| {
        let mut agents: Vec<String> = list(&p["agents"]).iter().map(|a| text(&a["name"]).into()).collect();
        agents.sort();
        (text(&p["project"]).into(), agents)
    };
    list(&doc["projects"]).iter().map(of).collect()
}

fn start_in_site(w: &OwnerMac, agent: &str, args: &[&str]) -> Out {
    let prompt = format!("say from {agent}");
    let base = ["session", "start", "--project", "site", "--agent", agent, "--prompt", &prompt];
    w.cli(MINUTE, &concat(&base, args))
}

/// The owner sets a project up for some coding agents. The agent CLI lists
/// only those for it, and the machine refuses a session of any other there;
/// a project set up for none takes all.
pub fn TestProjectAgents(t: &T) {
    let (w, repo) = gemini_and_cursor(t);
    add_for(&w, "site", &repo, "gemini").or_fatal(t, "add site");
    if add_for(&w, "bad", &repo, "vim").is_ok() {
        fatal!(t, "a project for an unknown agent was added");
    }

    // The owner sees what each project is for, and where it is.
    let ps = w.app().list_projects(Default::default()).or_fatal(t, "list projects").projects;
    if let Some(p) = ps.iter().find(|p| p.project_id == "site" && (p.agents != ["gemini"] || p.path.is_empty())) {
        fatal!(t, "owner's view of site: {p:?}");
    }

    // The agent CLI: demo is for all (gemini and cursor here), site for gemini.
    let all = listed(&w);
    let agents = |name: &str| all.iter().find(|p| p.0 == name).map(|p| p.1.join(" "));
    if agents("owner-mac/demo").as_deref() != Some("cursor gemini")
        || agents("owner-mac/site").as_deref() != Some("gemini")
    {
        fatal!(t, "agents by project: {all:?}");
    }

    // Cursor is refused in site, and takes demo; Gemini takes site.
    let r = start_in_site(&w, "cursor", &[]);
    if r.code == 0 || !r.both().contains("not set up for agent") {
        fatal!(t, "cursor in site: {r:?}");
    }
    let (s, r) = w.start_session(MINUTE, &["--agent", "cursor", "--wait", "--prompt", "say from cursor"]);
    if r.code != 0 || s.status != "idle" {
        fatal!(t, "cursor in demo: {r:?}");
    }
    start_in_site(&w, "gemini", &["--wait"]).must(t, "gemini in site", 0, &[]);
}

/// 工单 #297: the owner adds one folder for Gemini, then for Cursor, as the
/// desktop's two entries do, each under the id it makes of the folder and
/// written its own way. It is one project, which AddProject names both
/// times; the agent CLI lists it for both agents, and each starts its
/// session there.
pub fn TestOneFolderOneProject(t: &T) {
    let (w, repo) = gemini_and_cursor(t);
    for (id, path, agent) in [("site", repo.clone(), "gemini"), ("site-2", format!("{repo}/"), "cursor")] {
        let got = add_for(&w, id, &path, agent);
        if !got.as_ref().is_ok_and(|id| id == "site") {
            fatal!(t, "adding {path} for {agent}: {got:?}");
        }
    }
    let ps = w.app().list_projects(Default::default()).or_fatal(t, "list projects").projects;
    let site: Vec<_> = ps.iter().filter(|p| !p.path.is_empty() && join(&[&p.path]) == join(&[&repo])).collect();
    let one =
        |p: &lv1::Project| p.project_id == "site" && p.agents == ["gemini", "cursor"] && p.duplicate_of.is_empty();
    if site.len() != 1 || !one(site[0]) {
        fatal!(t, "the folder's projects: {site:?}");
    }

    let mut all = listed(&w);
    all.retain(|p| p.0.starts_with("owner-mac/site"));
    if all != [("owner-mac/site".to_string(), strings(&["cursor", "gemini"]))] {
        fatal!(t, "agents in site: {all:?}");
    }
    for agent in ["gemini", "cursor"] {
        start_in_site(&w, agent, &["--wait"]).must(t, format_args!("{agent} in site"), 0, &[]);
    }
}
