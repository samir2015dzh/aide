use aide_e2e::*;

/// A coding agent starts a session in a GitHub repository the owner never
/// cloned or added: the machine clones it with its own git login (here git
/// itself serves github.com from local repositories, as url.insteadOf does
/// for anyone), the session runs as in any project, the owner's app shows
/// where it came from, and nothing is pushed until the agent or the owner
/// asks. A repository the machine can't reach fails with why, and starts
/// nothing.
pub fn TestRepoSessions(t: &T) {
    let gh = t.temp_dir();
    let w = OwnerMac::new(t, &concat(&["AIDE_FAKE_PROVIDERS=1"], &github_env(&gh)));

    // On GitHub: acme/widget, with main and a feature branch.
    let bare = join(&[&gh, "acme", "widget.git"]);
    git(t, &w.repo, &["init", "-q", "--bare", "-b", "main", &bare]);
    let work = join(&[&t.temp_dir(), "work"]);
    git(t, &w.repo, &["clone", "-q", &bare, &work]);
    let commit = |name: &str, text: &str| {
        write(t, &join(&[&work, name]), text);
        git(t, &work, &["add", name]);
        git(t, &work, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", name]);
    };
    git(t, &work, &["checkout", "-q", "-b", "main"]);
    commit("README.md", "# widget\n");
    git(t, &work, &["push", "-q", "origin", "main"]);
    git(t, &work, &["checkout", "-q", "-b", "feature"]);
    commit("feature.txt", "feature\n");
    git(t, &work, &["push", "-q", "origin", "feature"]);

    let start = |args: &[&str]| {
        let r = w.cli(MINUTE, &concat(&["session", "start", "-o", "json", "--wait"], args));
        (SessionJson::first(&r.stdout), r)
    };

    let (s, r) = start(&["--repo", "acme/widget", "--prompt", "write made.txt by the session\nsay done in the repo"]);
    if r.code != 0 || s.status != "idle" || s.result != "done in the repo" {
        fatal!(t, "start in acme/widget: {s:?}\n{}", r.both());
    }
    let branch = format!("aide/{}", s.session_id);
    if s.all["repo"] != "acme/widget"
        || s.all["repo_branch"] != "main"
        || s.all["project_id"] != "github.acme.widget"
        || s.all["branch"] != *branch
    {
        fatal!(t, "where it works: {s:?}");
    }
    if !r.stderr.contains("(GitHub acme/widget, branch main)") {
        fatal!(t, "stderr: {}", r.stderr);
    }
    // Git on Windows checks text out with CRLF (core.autocrlf).
    let readme = read(t, &join(&[&w.worktree(&s.session_id), "README.md"]));
    if readme.replace("\r\n", "\n") != "# widget\n" {
        fatal!(t, "the worktree is not GitHub's main: {readme:?}");
    }
    if !git(t, &bare, &["branch", "--list", "aide/*"]).is_empty() {
        fatal!(t, "pushed unasked");
    }
    // The owner's app sees the session, and where it came from.
    let all = w.app().list_sessions(Default::default()).or_fatal(t, "list sessions").sessions;
    let seen = all.iter().find(|x| x.session_id == s.session_id);
    if !seen.is_some_and(|x| x.repo == "acme/widget" && x.repo_branch == "main" && x.project_id == "github.acme.widget")
    {
        fatal!(t, "the owner's view: {seen:?}");
    }
    // The clone is kept as a project, which later sessions find.
    let projects = w.app().list_projects(Default::default()).or_fatal(t, "list projects").projects;
    let clone = projects.iter().find(|p| p.project_id == "github.acme.widget").map(|p| p.path.clone());
    let clone = clone.unwrap_or_default();
    if !clone.replace('\\', "/").contains("/repos/github.com/acme/widget") {
        fatal!(t, "projects: {projects:?}");
    }

    // GitHub moves on; a session on the feature branch fetches it again.
    git(t, &work, &["checkout", "-q", "main"]);
    commit("later.txt", "later\n");
    git(t, &work, &["push", "-q", "origin", "main"]);
    let (s2, r) =
        start(&["--repo", "https://github.com/acme/widget", "--branch", "feature", "--prompt", "say on feature"]);
    if r.code != 0
        || s2.status != "idle"
        || s2.all["repo_branch"] != "feature"
        || s2.all["project_id"] != s.all["project_id"]
    {
        fatal!(t, "start on feature: {s2:?}\n{}", r.both());
    }
    if !exists(&join(&[&w.worktree(&s2.session_id), "feature.txt"])) {
        fatal!(t, "the worktree is not on feature");
    }
    if git(t, &clone, &["rev-parse", "refs/remotes/origin/main"]) != git(t, &work, &["rev-parse", "main"]) {
        fatal!(t, "the clone was not fetched");
    }

    // Pushed when asked: by the agent that started it, with the page to
    // open its pull request...
    let r = w.cli(MINUTE, &["session", "push", &s.session_id, "-o", "json"]);
    let push = &r.json()["push"];
    if r.code != 0
        || push["branch"] != *branch
        || push["pull_request_url"] != *format!("https://github.com/acme/widget/compare/main...{branch}?expand=1")
    {
        fatal!(t, "session push: {}", r.both());
    }
    let made = git(t, &bare, &["show", &format!("{branch}:made.txt")]);
    if made != "by the session" {
        fatal!(t, "the pushed branch: {made:?}");
    }
    // ...and by the owner, from the app.
    let branch2 = s2.all["branch"].as_str().unwrap_or_default();
    let p = w.app().push_session(lv1::PushSessionRequest { session_id: s2.session_id.clone(), ..Default::default() });
    if !p.as_ref().is_ok_and(|p| p.branch == branch2) {
        fatal!(t, "the owner's push: {p:?}");
    }
    git(t, &bare, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch2}")]);

    // A repository the machine can't reach, or a branch it lacks: no session.
    let count = || {
        let r = w.cli(secs(30), &["session", "list", "-o", "json"]);
        r.json()["sessions"].as_array().map_or(0, Vec::len)
    };
    let before = count();
    for (args, say) in [
        (&["--repo", "acme/private"][..], "this machine cannot reach GitHub repository acme/private"),
        (&["--repo", "acme/widget", "--branch", "gone"], "GitHub repository acme/widget has no branch"),
        (&["--repo", "acme/widget", "--project", "demo"], "not both"),
    ] {
        let (_, r) = start(&[args, &["--prompt", "say never"]].concat());
        if r.code != 2 || !r.stdout.contains(say) {
            error!(t, "{args:?}: exit {}\n{}", r.code, r.both());
        }
    }
    let after = count();
    if before != 2 || after != before {
        fatal!(t, "a failed start made a session: {before}, then {after}");
    }
    // A project the owner added works as before.
    let (ps, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say in the project"]);
    if r.code != 0 || ps.result != "in the project" {
        fatal!(t, "project session: {ps:?}\n{}", r.both());
    }
}

/// Has git serve github.com from dir, as url.insteadOf does for anyone:
/// owner/name is dir/owner/name.git.
pub fn github_env(dir: &str) -> Vec<String> {
    let dir = dir.replace('\\', "/");
    let slash = if dir.starts_with('/') { "" } else { "/" }; // C:/...
    strings(&[
        "GIT_CONFIG_COUNT=1",
        &format!("GIT_CONFIG_KEY_0=url.file://{slash}{dir}/.insteadOf"),
        "GIT_CONFIG_VALUE_0=https://github.com/",
    ])
}
