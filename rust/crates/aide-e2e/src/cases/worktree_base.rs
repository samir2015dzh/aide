use std::process::Command;

use aide_e2e::*;

/// A release tag pushed after the project was cloned: the session fetches
/// that tag alone from the project's remote and starts from it. A base that
/// is on no remote yet fails without running the agent, and once it is
/// pushed the same session executes its original task along with the retry
/// message.
pub fn TestMissingBaseRefRetry(t: &T) {
    let w = OwnerMac::fake(t);
    let remote = join(&[&t.temp_dir(), "upstream.git"]);
    git(t, &w.repo, &["clone", "--bare", &w.repo, &remote]);
    git(t, &w.repo, &["remote", "add", "upstream", &remote]);
    // Another computer pushes a commit the project does not have, and tags.
    let other = join(&[&t.temp_dir(), "other"]);
    git(t, &w.repo, &["clone", &remote, &other]);
    write(t, &join(&[&other, "release.txt"]), "released\n");
    git(t, &other, &["add", "release.txt"]);
    git(t, &other, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-m", "release"]);
    let push = |tag: &str| {
        git(t, &other, &["tag", tag]);
        git(t, &other, &["push", "origin", &format!("refs/tags/{tag}")]);
    };
    let has_ref = |name: &str| {
        let git = Command::new("git").args(["-C", &w.repo, "show-ref", "--verify", "--quiet", name]).status();
        git.or_fatal(t, "git").success()
    };
    let has_tag = |tag: &str| has_ref(&format!("refs/tags/{tag}"));
    for fallback in [false, true] {
        t.run(&fallback.to_string(), |t| {
            if fallback {
                git(t, &w.repo, &["config", "extensions.worktreeConfig", "true"]);
            }
            let [pushed, unasked, next] = ["ios-release", "unasked", "ios-next"].map(|n| format!("{n}-{fallback}"));
            push(&pushed);
            push(&unasked);
            let (s, r) =
                w.start_session(MINUTE, &["--base", &pushed, "--wait", "--prompt", "say started from the release"]);
            if r.code != 0 || s.status != "idle" || s.result != "started from the release" {
                fatal!(t, "base on the remote only: {s:?}\n{}", r.both());
            }
            // As git checks it out: Windows' git (core.autocrlf) writes CRLF.
            let file = read(t, &join(&[&w.worktree(&s.session_id), "release.txt"]));
            if file.replace("\r\n", "\n") != "released\n" {
                fatal!(t, "the worktree is not at the pushed commit: {file:?}");
            }
            let fetched = (has_tag(&pushed), has_tag(&unasked));
            if fetched != (true, false) {
                fatal!(t, "fetched {pushed} and {unasked}: {fetched:?}");
            }

            let task = "write original.txt original task\nsay original executed";
            let (s, r) = w.start_session(MINUTE, &["--base", &next, "--wait", "--prompt", task]);
            let failure = s.last_failure.clone().unwrap_or_default();
            if r.code != 5 || s.status != "crashed" || failure.kind != "base_ref_unavailable" {
                fatal!(t, "missing base: {s:?}\n{}", r.both());
            }
            for x in [r#""demo""#, "local repository", &next, "or on its remote upstream"] {
                if !failure.message.contains(x) {
                    fatal!(t, "failure missing {x:?}: {failure:?}");
                }
            }
            if !s.agent_session_id.is_empty()
                || !failure.hint.contains("project's remote")
                || !failure.hint.contains("same session")
            {
                fatal!(t, "agent started or recovery advice missing: {s:?}");
            }
            let (id, worktree) = (&s.session_id, w.worktree(&s.session_id));
            let nothing_left = || {
                if exists(&worktree) {
                    fatal!(t, "failed start left a worktree");
                }
                if has_ref(&format!("refs/heads/aide/{id}")) {
                    fatal!(t, "failed start left a branch");
                }
                let all = git(t, &w.repo, &["worktree", "list", "--porcelain"]);
                if all.contains(id) {
                    fatal!(t, "failed start left worktree metadata: {all}");
                }
            };
            nothing_left();
            let (again, r) = w.send(MINUTE, id, "say retry before the push");
            if r.code != 5 || !again.last_failure.is_some_and(|f| f.kind == "base_ref_unavailable") {
                fatal!(t, "retry before the push: {}", r.both());
            }
            nothing_left();
            let (_, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say other session works"]);
            r.must(t, "another session", 0, &[]);
            push(&next);
            let (got, r) = w.send(MINUTE, id, "write retry.txt retry message\nsay retry executed");
            if r.code != 0 || got.session_id != *id || got.status != "idle" || got.result != "retry executed" {
                fatal!(t, "retry after the push: {got:?}\n{}", r.both());
            }
            for (file, want) in
                [("original.txt", "original task"), ("retry.txt", "retry message"), ("release.txt", "released")]
            {
                let got = read(t, &join(&[&worktree, file]));
                if got.trim() != want {
                    fatal!(t, "{file}: {got:?}");
                }
            }
            if git(t, &w.repo, &["rev-parse", "HEAD"]) != w.repo_head
                || !git(t, &w.repo, &["status", "--porcelain"]).is_empty()
            {
                fatal!(t, "the project's checkout changed");
            }
            if !w.owner().output().contains(r#"msg="fetched the base ref""#) {
                fatal!(t, "the fetch is not in the machine's log");
            }
            git(t, &w.repo, &["fsck", "--no-progress"]);
        });
    }
}
