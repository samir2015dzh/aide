use aide_e2e::*;

/// An MCP client continues the same session after a daemon restart and a
/// lost checkout. The existing branch, conversation, and diff must survive.
pub fn TestMCPResumeMissingWorktree(t: &T) {
    let w = OwnerMac::fake(t);
    w.serve_mcp(&[]);
    // The Mac's machine connects again to the new relay before a task can start on it.
    eventually(t, secs(30), "machine online again", || {
        w.machines().is_some_and(|ms| ms.len() == 1 && ms[0].online && ms[0].status.is_set())
    });
    let client = w.mcp_agent("Resume test");
    git(t, &w.repo, &["branch", "task-base", &w.repo_head]);
    git(t, &w.repo, &["checkout", "-b", "project-default"]);
    write(t, &join(&[&w.repo, "default-only.txt"]), "not in task-base\n");
    git(t, &w.repo, &["add", "default-only.txt"]);
    let commit = ["-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "-m", "project default"];
    git(t, &w.repo, &commit);

    for fallback in [false, true] {
        t.run(&fallback.to_string(), |t| {
            if fallback {
                git(t, &w.repo, &["config", "extensions.worktreeConfig", "true"]);
            }
            let call = |tool: &str, args: Value| {
                let d = client.call(tool, args);
                if d["ok"] != true {
                    fatal!(t, "{tool}: {d}");
                }
                d
            };
            // Explicit base overrides a different project default.
            let d = call(
                "session_start",
                json!({"project": "demo", "agent": "codex", "base": "task-base",
                    "prompt": "write previous.txt preserved\nsay first", "wait": true, "timeout": "30s"}),
            );
            let s = SessionJson::of(&d["session"]);
            if s.status != "idle" {
                fatal!(t, "start: {d}");
            }
            let id = &s.session_id;
            let this = json!({"session_id": id});
            let branch = || git(t, &w.repo, &["rev-parse", &format!("aide/{id}")]);
            let send = |text: &str| {
                call("message_send", json!({"to": id, "message": text, "wait": true, "timeout": "30s"}));
            };
            let diff_kept = |when: &str| {
                let d = call("session_diff", this.clone());
                if !d.to_string().contains("previous.txt") {
                    fatal!(t, "diff lost {when}: {d}");
                }
            };
            let head = branch();
            w.restart_owner(false);
            let worktree = w.worktree(id);
            std::fs::remove_dir_all(&worktree).or_fatal(t, &worktree);
            send("resumed");
            let d = call("session_get", this.clone());
            let (got, of) = (SessionJson::of(&d["session"]), &s.agent_session_id);
            if got.status != "idle" || got.agent_session_id != *of || got.result != format!("resumed: {of}") {
                fatal!(t, "resumed session: {d}");
            }
            let kept = read(t, &join(&[&worktree, "previous.txt"]));
            if !kept.contains("preserved") {
                fatal!(t, "previous work lost: {kept:?}");
            }
            if exists(&join(&[&worktree, "default-only.txt"])) {
                fatal!(t, "resumed from the project default instead of the explicit base");
            }
            let now = branch();
            if now != head {
                fatal!(t, "branch moved: {now}, want {head}");
            }
            diff_kept("on resuming");
            call("session_archive", this.clone());
            call("session_unarchive", this.clone());
            send("say after archive");
            diff_kept("on unarchiving");
        });
    }
}
