use aide_base::paths::real;
use aide_e2e::*;

/// What a trusted device does to set up a machine it is not on
/// (docs/onboarding.md §5.5, §6.7). Check Again has the machine look at its
/// coding agents now; Add a Project lists the git repositories under the
/// machine's home folder (not those in dependency folders, not those deeper
/// than three levels); Test runs one turn of a coding agent and shows its
/// answer, keeping no session; and a project added in the machine's own
/// shell, while it runs, shows up on the device; one added from the device as
/// "~/…" is in the machine's home.
pub fn TestRemoteMachineSetup(t: &T) {
    let w = OwnerMac::fake(t);

    // vps-1, with a home of its own.
    let home = t.temp_dir();
    let (app_dir, api_dir) = (join(&[&home, "app"]), join(&[&home, "code", "api"]));
    git_repo_at(t, &app_dir, &[("README.md", "# app\n")]);
    git_repo_at(t, &api_dir, &[("README.md", "# api\n")]);
    git_repo_at(t, &join(&[&home, "code", "node_modules", "dep"]), &[("x", "y")]);
    git_repo_at(t, &join(&[&home, "a", "b", "c", "deep"]), &[("x", "y")]);
    let env = concat(&program::home_env(&home), &["AIDE_FAKE_PROVIDERS=1"]);
    let data = join(&[&w.tmp, "vps-1"]);
    let aided = |within, args: &[&str]| {
        run(t, &concat(&env, &login_env()), within, &w.program("aided"), &concat(args, &["--data-dir", &data]))
    };
    // It ends with the coding agents and the next step.
    let next = ["Coding agents", "aided project add"];
    let r = aided(secs(30), &["login", &w.addr, "--name", "vps-1", "--no-service"]).must(t, "log in", 0, &next);
    let id = world::logged_in_machine(&r.stdout).or_fatal(t, "aided login said no machine id");
    w.run_machine("vps-1", &data, &env);
    let vps = || w.app().machine(&id).filter(|m| m.machine_name == "vps-1" && m.online);
    eventually(t, secs(30), "vps-1 online", || vps().is_some());

    // doctor and status in its shell ask the running machine (it holds its
    // data directory).
    let doctor = aided(MINUTE, &["doctor"]);
    for x in [r#"logged in    yes, as "vps-1""#, "relay        connected", "claude"] {
        if !doctor.stdout.contains(x) {
            fatal!(t, "doctor while it runs: {doctor:?}");
        }
    }
    aided(MINUTE, &["status"]).must(t, "status while it runs", 0, &[r#"logged in as "vps-1""#, "connected"]);

    // Check Again reaches the machine and waits for it.
    let req = lv1::CheckAgentsRequest { machine_id: id.clone(), ..Default::default() };
    w.app().check_agents(req).or_fatal(t, "check again");

    // The repositories it finds, in the machine's own form (~\code\api on
    // Windows).
    let req = lv1::ListMachineReposRequest { machine_id: id.clone(), ..Default::default() };
    let repos = w.app().list_machine_repos(req).or_fatal(t, "its repositories").repos;
    let mut paths: Vec<&str> = repos.iter().map(|r| r.path.as_str()).collect();
    paths.sort();
    if paths != [join(&["~", "app"]), join(&["~", "code", "api"])] {
        fatal!(t, "repositories: {paths:?}");
    }
    if !repos.iter().any(|r| r.path.ends_with("app") && r.branch == "main" && r.last_commit.is_set()) {
        fatal!(t, "repositories: {repos:?}");
    }

    // Test: one turn, no session kept.
    let test = |agent: &str| {
        let req = lv1::TestMachineAgentRequest { machine_id: id.clone(), agent: agent.into(), ..Default::default() };
        w.app().test_machine_agent(req)
    };
    let r = test("claude").or_fatal(t, "test");
    if !r.ok || r.reply.is_empty() {
        fatal!(t, "test: {r:?}");
    }
    let all = w.app().list_sessions(Default::default()).or_fatal(t, "sessions").sessions;
    if !all.is_empty() {
        fatal!(t, "a test turn left a session: {all:?}");
    }
    if test("nope").is_ok() {
        t.fatal("a test of a coding agent the machine doesn't have");
    }

    // A project added in the machine's own shell, while it runs.
    let added = ["✓ Added project “app” (separate worktrees) for every coding agent"];
    aided(secs(30), &["project", "add", "~/app"]).must(t, "project add", 0, &added);
    let projects = || {
        let req = lv1::ListProjectsRequest { machine_id: id.clone(), ..Default::default() };
        w.app().list_projects(req).unwrap_or_default().projects
    };
    let at = |p: &lv1::Project, id: &str, dir: &str| p.project_id == id && real(&p.path).ok() == real(dir).ok();
    eventually(t, secs(30), "the project on the device", || {
        let ps = projects();
        ps.len() == 1 && at(&ps[0], "app", &app_dir)
    });
    let r = aided(secs(30), &["project", "list"]);
    if !r.stdout.contains("app") {
        fatal!(t, "project list: {r:?}");
    }
    let r = aided(secs(30), &["project", "add", &join(&[&home, "missing"])]);
    if r.code == 0 {
        fatal!(t, "a missing folder added: {r:?}");
    }
    if !exists(&app_dir) {
        t.fatal("the project's folder is gone");
    }

    // A repository found is added from the device as it was shown:
    // ~/code/api.
    let req = lv1::AddProjectRequest {
        machine_id: id.clone(),
        project_id: "api".into(),
        path: "~/code/api".into(),
        agents: strings(&["claude"]),
        ..Default::default()
    };
    w.app().add_project(req).or_fatal(t, "a project in the machine's home");
    eventually(t, secs(30), "~/code/api in the machine's home", || projects().iter().any(|p| at(p, "api", &api_dir)));
}
