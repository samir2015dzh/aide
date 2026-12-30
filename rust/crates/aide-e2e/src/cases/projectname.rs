use aide_e2e::*;

/// 工单 #50: the owner gives a project with a default folder name
/// ("project") a name of their own, from the app; every device lists it by
/// that name at once, its id, folder and sessions as they were; a name too
/// long is refused, and an empty one shows it by its id again. A new project
/// is named by its folder (工单 #88): one in a folder named in Chinese, under
/// the placeholder id the app makes of it, is listed by the folder's name;
/// one whose id was chosen is shown by its id. The coding agents a machine
/// reports say when each was checked (工单 #49).
pub fn TestProjectName(t: &T) {
    let w = OwnerMac::fake(t);
    let app = w.app();
    let repo = git_repo(t, &[("README.md", "# a\n")]);
    w.add_project(&w.machine_id, "project", &repo);
    let project = |id: &str| {
        let ps = app.list_projects(Default::default()).or_fatal(t, "list projects").projects;
        ps.into_iter().find(|p| p.project_id == id).or_fatal(t, format_args!("no project {id}"))
    };
    let name = || project("project").name;
    // Its id was not made of its folder: the owner chose it, and it is shown by it.
    let n = name();
    if !n.is_empty() {
        fatal!(t, "a new project with an id of its own has a name: {n:?}");
    }
    let biz = join(&[&t.temp_dir(), "报表"]);
    std::fs::create_dir(&biz).or_fatal(t, &biz);
    let add = |id: &str, path: &str, description: &str, workspace: iv1::Workspace| {
        let req = lv1::AddProjectRequest {
            machine_id: w.machine_id.clone(),
            project_id: id.into(),
            path: path.into(),
            description: description.into(),
            workspace: workspace.into(),
            ..Default::default()
        };
        app.add_project(req).or_fatal(t, format_args!("add {id}"));
    };
    add("project-2", &biz, "", iv1::Workspace::WORKSPACE_IN_PLACE);
    let n = project("project-2").name;
    if n != "报表" {
        fatal!(t, "a project in 报表: {n:?}");
    }
    let rename = |id: &str, name: &str| {
        let req = lv1::RenameProjectRequest {
            machine_id: w.machine_id.clone(),
            project_id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        app.rename_project(req)
    };
    rename("project", "  支付后端  ").or_fatal(t, "rename");
    eventually(t, secs(10), "listed by its new name, its folder the same", || {
        let p = project("project");
        p.name == "支付后端" && !p.path.is_empty()
    });

    // Adding it again (changing what it is for) keeps the name.
    add("project", &repo, "payments", iv1::Workspace::WORKSPACE_UNSPECIFIED);
    let n = name();
    if n != "支付后端" {
        fatal!(t, "name lost when the project was added again: {n:?}");
    }
    if rename("project", &"长".repeat(65)).is_ok() {
        fatal!(t, "a name of 65 characters was taken");
    }
    if rename("nope", "x").is_ok() {
        fatal!(t, "a project that isn't there was named");
    }
    rename("project", "").or_fatal(t, "take the name away");
    eventually(t, secs(10), "shown by its id again", || name().is_empty());

    // When each agent was checked is said with what was found.
    app.check_agents(Default::default()).or_fatal(t, "check the agents");
    eventually(t, secs(30), "agents with when they were checked", || {
        let ms = w.machines().unwrap_or_default();
        let agents = ms.first().map(|m| m.status.agents.clone()).unwrap_or_default();
        !agents.is_empty() && agents.iter().all(|a| !a.available || a.checked_at.is_set())
    });
}
