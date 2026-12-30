//! Worktrees, snapshots, base refs, the files a
//! worktree is given, and the git helper.

use std::path::Path;
use std::time::Duration;

use super::*;

/// git args in dir, as a test runs it (its own name and address); its
/// output, or the test fails.
pub(crate) fn git_out(dir: &str, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Whether git args succeed in dir.
fn git_ok(dir: &str, args: &[&str]) -> bool {
    std::process::Command::new("git").args(args).current_dir(dir).output().is_ok_and(|o| o.status.success())
}

/// `testRepo`: a repository at dir (made) with a.txt and sub/b.txt
/// committed, and extra config (name, value pairs) set first.
pub(crate) fn test_repo_at(dir: &Path, extra: &[&str]) -> String {
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let d = dir.to_string_lossy().into_owned();
    git_out(&d, &["init", "-q"]);
    for kv in extra.chunks(2) {
        git_out(&d, &["config", kv[0], kv[1]]);
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(dir.join("sub").join("b.txt"), "b\n").unwrap();
    git_out(&d, &["add", "."]);
    git_out(&d, &["commit", "-q", "-m", "init"]);
    d
}

/// `testRepo` in a new temporary folder (kept with the returned guard).
pub(crate) fn test_repo(extra: &[&str]) -> (tempfile::TempDir, String) {
    let t = tempfile::tempdir().unwrap();
    let r = test_repo_at(&t.path().join("repo"), extra);
    (t, r)
}

fn new_ws() -> (tempfile::TempDir, Workspace) {
    let t = tempfile::tempdir().unwrap();
    let w = Workspace::new(&t.path().join("worktrees").to_string_lossy());
    (t, w)
}

fn ctx() -> Ctx {
    Ctx::none()
}

fn trim(s: String) -> String {
    s.trim().to_string()
}

/// TestWorktreeLifecycle: worktrees laid out by add_worktree are ordinary
/// worktrees to git, in both the direct and the git-worktree-add paths.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn worktree_lifecycle() {
    for (name, cfg) in [("direct", &[][..]), ("fallback", &["core.sparseCheckout", "true"][..])] {
        let (_t, repo) = test_repo(cfg);
        assert_eq!(!plain_git_dir(&repo).is_empty(), name == "direct", "{name}: plain_git_dir");
        let (_tw, w) = new_ws();
        let ids = ["s_1", "s_2", "s_3", "s_4", "s_5", "s_6", "s_7", "s_8"];
        let mut tasks = Vec::new();
        for id in ids {
            let (w, repo) = (w.clone(), repo.clone());
            tasks.push(tokio::spawn(async move { (id, w.create(&Ctx::none(), &repo, "", id).await) }));
        }
        for t in tasks {
            let (id, r) = t.await.unwrap();
            let (base, branch) = r.unwrap_or_else(|e| panic!("{name}: create {id}: {e}"));
            assert!(base.len() == 40 && branch == format!("aide/{id}"), "{name}: create {id}: {base} {branch}");
        }
        let list = git_out(&repo, &["worktree", "list", "--porcelain"]);
        for id in ids {
            assert!(
                list.contains(&format!("branch refs/heads/aide/{id}\n")),
                "{name}: git does not list {id}:\n{list}"
            );
        }
        let wt = w.path("s_1");
        assert_eq!(git_out(&wt, &["status", "--porcelain"]), "", "{name}: fresh worktree not clean");
        assert_eq!(std::fs::read_to_string(Path::new(&wt).join("sub/b.txt")).unwrap().replace('\r', ""), "b\n");
        std::fs::write(Path::new(&wt).join("c.txt"), "c\n").unwrap();
        let (head, stat) = w.snapshot(&ctx(), &repo, "s_1", 1).await.unwrap();
        assert!(stat.files_changed == 1 && !head.is_empty(), "{name}: snapshot {head} {stat:?}");
        assert_eq!(trim(git_out(&repo, &["rev-parse", "aide/s_1"])), head);
        // prune keeps live worktrees
        git_out(&repo, &["worktree", "prune"]);
        assert!(git_out(&repo, &["worktree", "list", "--porcelain"]).contains("branch refs/heads/aide/s_1\n"));
        for id in ids {
            w.remove(&ctx(), &repo, id).await.unwrap();
        }
        let list = git_out(&repo, &["worktree", "list", "--porcelain"]);
        assert!(!list.contains("aide/"), "{name}: removed worktrees still listed:\n{list}");
        assert!(!Path::new(&wt).exists(), "{name}: worktree directory left behind");
        git_out(&repo, &["rev-parse", "--verify", "aide/s_1"]); // branch kept
        // Other bases: a branch name, a commit id, a tag; bad refs fail cleanly.
        let first = trim(git_out(&repo, &["rev-parse", "HEAD"]));
        git_out(&repo, &["tag", "v1"]);
        let def = trim(git_out(&repo, &["symbolic-ref", "--short", "HEAD"]));
        for (i, rf) in [def.as_str(), &first, "v1", &first[..10]].into_iter().enumerate() {
            let (base, _) = w.create(&ctx(), &repo, rf, &format!("s_ref{i}")).await.unwrap();
            assert_eq!(base, first, "{name}: base {rf}");
        }
        for (i, rf) in ["nope", "--output=/tmp/x"].into_iter().enumerate() {
            let id = format!("s_bad{i}");
            assert!(w.create(&ctx(), &repo, rf, &id).await.is_err(), "{name}: base {rf} accepted");
            assert!(!Path::new(&w.path(&id)).exists(), "{name}: failed create left {id} behind");
        }
        git_out(&repo, &["worktree", "prune"]);
        git_out(&repo, &["fsck", "--no-progress"]);
    }
}

/// TestWorktreeBaseValidation: missing refs and refs to non-commits are
/// reported before any worktree state is made; a broken repository is a
/// different kind of failure.
#[tokio::test]
async fn worktree_base_validation() {
    for fallback in [false, true] {
        let (_t, repo) = test_repo(&[]);
        if fallback {
            git_out(&repo, &["config", "extensions.worktreeConfig", "true"]);
        }
        let blob = trim(git_out(&repo, &["rev-parse", "HEAD:a.txt"]));
        git_out(&repo, &["tag", "blob-tag", &blob]);
        for rf in ["missing", "blob-tag"] {
            let (_tw, w) = new_ws();
            match w.create(&ctx(), &repo, rf, "s_bad").await {
                Err(WsErr::BaseRef(b)) => assert_eq!(b.rf, rf),
                r => panic!("base {rf}: {r:?}"),
            }
            assert!(!Path::new(&w.root).exists(), "failed validation made the worktree root");
            assert!(!Path::new(&repo).join(".git/refs/heads/aide/s_bad").exists(), "failed validation left a branch");
        }
        let (_tw, w) = new_ws();
        let broken = tempfile::tempdir().unwrap();
        match w.create(&ctx(), &broken.path().to_string_lossy(), "HEAD", "s_broken").await {
            Err(WsErr::Other(_)) => {}
            r => panic!("a broken repository was reported as a missing base: {r:?}"),
        }
    }
}

/// TestFetchRef: a base ref pushed after the project was cloned is
/// fetched by itself: a tag, a branch, a <remote>/<branch> or a commit id,
/// from the first remote that has it, and nothing else. One that no remote
/// has, or that is no ref name, changes nothing and says which remotes
/// were asked and why one could not be.
#[tokio::test]
async fn fetch_ref() {
    let (_t0, seed) = test_repo(&[]);
    let t = tempfile::tempdir().unwrap();
    let at = |n: &str| t.path().join(n).to_string_lossy().into_owned();
    let upstream = at("upstream.git");
    git_out(&seed, &["clone", "-q", "--bare", &seed, &upstream]);
    git_out(&upstream, &["config", "uploadpack.allowReachableSHA1InWant", "true"]);
    let repo = at("repo");
    git_out(&seed, &["clone", "-q", &upstream, &repo]);
    let head = trim(git_out(&repo, &["rev-parse", "HEAD"]));
    let branch = trim(git_out(&repo, &["symbolic-ref", "--short", "HEAD"]));
    let other = at("other");
    git_out(&seed, &["clone", "-q", &upstream, &other]);
    let commit = |msg: &str| {
        git_out(&other, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", msg]);
        trim(git_out(&other, &["rev-parse", "HEAD"]))
    };
    let (release, feature, hidden, by_id) = (commit("release"), commit("feature"), commit("hidden"), commit("by id"));
    git_out(&other, &["tag", "v1", &release]);
    git_out(&other, &["tag", "unasked", &release]);
    git_out(&other, &["-c", "user.name=t", "-c", "user.email=t@t", "tag", "-a", "-m", "notes", "v1-notes", &release]);
    git_out(
        &other,
        &[
            "push",
            "-q",
            "origin",
            "v1",
            "unasked",
            "v1-notes",
            &format!("{feature}:refs/heads/feature"),
            &format!("{hidden}:refs/heads/hidden"),
            &format!("{by_id}:refs/heads/by-id"),
        ],
    );
    let (_tw, w) = new_ws();
    for (rf, local, c) in [
        (by_id.as_str(), by_id.as_str(), by_id.as_str()),
        ("v1", "refs/tags/v1", &release),
        ("v1-notes", "refs/tags/v1-notes", &release),
        ("feature", "refs/remotes/origin/feature", &feature),
        ("origin/hidden", "refs/remotes/origin/hidden", &hidden),
    ] {
        let (l, r) = w.fetch_ref(&ctx(), &repo, rf).await.unwrap_or_else(|e| panic!("{rf}: {e}"));
        assert!(l == local && r == "origin", "{rf}: {l} from {r}");
        assert_eq!(trim(git_out(&repo, &["rev-parse", &format!("{l}^{{commit}}")])), c, "{rf}");
    }
    assert!(
        !git_ok(&repo, &["rev-parse", "--verify", "--quiet", "refs/tags/unasked"]),
        "a tag nobody asked for was fetched"
    );
    let (l, _) = w.fetch_ref(&ctx(), &repo, "v1").await.unwrap();
    assert_eq!(l, "v1", "a ref fetched meanwhile");

    let missing = async |rf: &str| match w.fetch_ref(&ctx(), &repo, rf).await {
        Err(WsErr::BaseRef(b)) => b,
        r => panic!("{rf}: {r:?}"),
    };
    for rf in
        ["nope".to_string(), format!("x:refs/heads/{branch}"), format!("{branch}~1"), format!("upstream/{branch}")]
    {
        let be = missing(&rf).await;
        assert!(
            be.looked
                && be.fetch.is_none()
                && be.remotes.len() == 1
                && be.to_string().ends_with("or on its remote origin"),
            "{rf}: {be:?} {be}"
        );
    }
    assert_eq!(trim(git_out(&repo, &["rev-parse", &format!("refs/heads/{branch}")])), head);
    assert_eq!(git_out(&repo, &["status", "--porcelain"]), "", "the project's checkout changed");

    // origin is gone: the next remote has it, and when none does the error
    // says what origin's failure was.
    git_out(&repo, &["remote", "set-url", "origin", &at("gone.git")]);
    git_out(&repo, &["remote", "add", "mirror", &upstream]);
    git_out(&other, &["tag", "v2", &release]);
    git_out(&other, &["push", "-q", "origin", "v2"]);
    let (l, r) = w.fetch_ref(&ctx(), &repo, "v2").await.unwrap();
    assert!(l == "refs/tags/v2" && r == "mirror", "v2 through the mirror: {l} from {r}");
    let be = missing("nope").await;
    let s = be.to_string();
    assert!(be.fetch.is_some() && s.contains("fetching it failed: origin: ") && !s.contains("mirror:"), "{s}");

    // Nowhere to fetch from, or here but not a commit: nothing to fetch.
    let (_ta, alone) = test_repo(&[]);
    match w.fetch_ref(&ctx(), &alone, "v1").await {
        Err(e) => assert!(e.to_string().ends_with("which has no remote to fetch it from"), "no remote: {e}"),
        Ok(x) => panic!("no remote: {x:?}"),
    }
    let blob = trim(git_out(&repo, &["rev-parse", "HEAD:a.txt"]));
    git_out(&repo, &["tag", "blob-tag", &blob]);
    assert!(!missing("blob-tag").await.looked, "a local tag of a blob was looked for upstream");
}

/// TestWorktreePinsBaseCommit: the source branch moved right after git
/// resolves it, before the worktree is made: both checkout paths still use
/// that commit.
#[cfg(unix)]
#[tokio::test]
async fn worktree_pins_base_commit() {
    let real = git_bin();
    for fallback in [false, true] {
        let (t, repo) = test_repo(&[]);
        if fallback {
            git_out(&repo, &["config", "extensions.worktreeConfig", "true"]);
        }
        let first = trim(git_out(&repo, &["rev-parse", "HEAD"]));
        git_out(&repo, &["branch", "moving", &first]);
        git_out(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--allow-empty", "-m", "next"]);
        let next = trim(git_out(&repo, &["rev-parse", "HEAD"]));
        // A git of this test's own: it acts only on this test's ref name,
        // so other tests running meanwhile get plain git.
        let wrapper = t.path().join("git");
        let script = format!(
            "#!/bin/sh\n'{real}' \"$@\"\nresult=$?\nfor arg in \"$@\"; do\n  if [ \"$arg\" = 'moving^{{commit}}' ] && [ \"$result\" = 0 ] && [ \"$PWD\" = '{repo}' ]; then\n    '{real}' update-ref refs/heads/moving '{next}' || exit 1\n  fi\ndone\nexit \"$result\"\n"
        );
        aide_provider::conformance::write_program(&wrapper, &script);
        *GIT_BIN_FOR_TEST.lock().unwrap() = Some(wrapper.to_string_lossy().into_owned());
        let (_tw, w) = new_ws();
        let made = w.create(&ctx(), &repo, "moving", "s_pinned").await;
        *GIT_BIN_FOR_TEST.lock().unwrap() = None;
        let (base, _) = made.unwrap();
        assert_eq!(base, first, "checkout did not keep the resolved commit");
        assert_eq!(trim(git_out(&w.path("s_pinned"), &["rev-parse", "HEAD"])), first);
        assert_eq!(trim(git_out(&repo, &["rev-parse", "moving"])), next, "source branch did not move");
    }
}

/// A Ctx that is done after d.
fn stopping(d: Duration) -> Ctx {
    let t = CancellationToken::new();
    let c = t.clone();
    tokio::spawn(async move {
        tokio::time::sleep(d).await;
        c.cancel();
    });
    Ctx::with_token(&t)
}

/// TestStoppedCheckoutLeavesNothing: a checkout stopped halfway (the
/// session's start was stopped) leaves no worktree and no branch behind,
/// so the next start makes them afresh.
#[tokio::test]
async fn stopped_checkout_leaves_nothing() {
    for (name, cfg) in [("direct", &[][..]), ("fallback", &["extensions.worktreeConfig", "true"][..])] {
        let (_t, repo) = test_repo(cfg);
        std::fs::write(Path::new(&repo).join(".gitattributes"), "a.txt filter=slow\n").unwrap();
        git_out(&repo, &["add", ".gitattributes"]);
        git_out(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "attrs"]);
        git_out(&repo, &["config", "filter.slow.smudge", "sleep 30; cat"]);
        let (_tw, w) = new_ws();
        let start = std::time::Instant::now();
        assert!(w.create(&stopping(Duration::from_millis(500)), &repo, "", "s_1").await.is_err(), "{name}: succeeded");
        assert!(start.elapsed() < Duration::from_secs(10), "{name}: stopping took {:?}", start.elapsed());
        assert!(!w.exists("s_1"), "{name}: half checkout left behind");
        let list = git_out(&repo, &["worktree", "list", "--porcelain"]);
        assert!(!list.contains("s_1"), "{name}: git still lists it:\n{list}");
        assert!(!git_ok(&repo, &["rev-parse", "--verify", "-q", "aide/s_1"]), "{name}: branch left behind");
        git_out(&repo, &["config", "filter.slow.smudge", "cat"]);
        w.create(&ctx(), &repo, "", "s_1").await.unwrap_or_else(|e| panic!("{name}: retry: {e}"));
        assert_eq!(git_out(&w.path("s_1"), &["status", "--porcelain"]), "", "{name}: retried worktree not clean");
    }
}

/// TestKilledCheckoutLeavesNoLock: a git killed while it moves the session
/// branch leaves the branch's lock file; the failed start removes it, so
/// the next start gets through.
#[tokio::test]
async fn killed_checkout_leaves_no_lock() {
    let (_t, repo) = test_repo(&[]);
    let (_tw, w) = new_ws();
    let lock = Path::new(&repo).join(".git/refs/heads/aide/s_1.lock");
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();
    match w.create(&ctx(), &repo, "", "s_1").await {
        Err(e) => assert!(e.to_string().contains(".lock"), "create with a stale lock: {e}"),
        Ok(_) => panic!("create with a stale lock succeeded"),
    }
    assert!(!lock.exists(), "lock left behind");
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
}

/// TestStoppedRestoreKeepsBranch.
#[tokio::test]
async fn stopped_restore_keeps_branch() {
    for fallback in [false, true] {
        let (_t, repo) = test_repo(&[]);
        if fallback {
            git_out(&repo, &["config", "extensions.worktreeConfig", "true"]);
        }
        let (_tw, w) = new_ws();
        w.create(&ctx(), &repo, "", "s_1").await.unwrap();
        std::fs::write(Path::new(&w.path("s_1")).join("previous.txt"), "keep me\n").unwrap();
        let (head, _) = w.snapshot(&ctx(), &repo, "s_1", 1).await.unwrap();
        w.remove(&ctx(), &repo, "s_1").await.unwrap();
        std::fs::write(Path::new(&repo).join(".git/info/attributes"), "a.txt filter=slow\n").unwrap();
        git_out(&repo, &["config", "filter.slow.smudge", "sleep 30; cat"]);
        assert!(
            w.restore(&stopping(Duration::from_millis(500)), &repo, "s_1").await.is_err(),
            "a stopped restore succeeded"
        );
        assert!(!w.exists("s_1"), "half checkout left behind");
        assert_eq!(trim(git_out(&repo, &["rev-parse", "aide/s_1"])), head, "restore changed the branch");
        git_out(&repo, &["config", "filter.slow.smudge", "cat"]);
        w.restore(&ctx(), &repo, "s_1").await.unwrap();
        let b = std::fs::read_to_string(Path::new(&w.path("s_1")).join("previous.txt")).unwrap();
        assert_eq!(b.replace("\r\n", "\n"), "keep me\n");
    }
}

/// TestM03RestoringTwiceKeepsTheWorktree: a worktree restored when it is
/// there already, or twice at once, stays whole.
#[tokio::test(flavor = "multi_thread")]
async fn restoring_twice_keeps_the_worktree() {
    for at_once in [false, true] {
        let (_t, repo) = test_repo(&[]);
        let (_tw, w) = new_ws();
        w.create(&ctx(), &repo, "HEAD", "s_twice").await.unwrap();
        w.remove(&ctx(), &repo, "s_twice").await.unwrap(); // archived: the branch stays
        let restore = || {
            let (w, repo) = (w.clone(), repo.clone());
            tokio::spawn(async move { w.restore(&ctx(), &repo, "s_twice").await.map_err(|e| e.to_string()) })
        };
        let got = if at_once {
            let (a, b) = (restore(), restore());
            (a.await.unwrap(), b.await.unwrap())
        } else {
            (restore().await.unwrap(), restore().await.unwrap())
        };
        assert_eq!(got, (Ok(()), Ok(())), "at once: {at_once}");
        let wt = w.path("s_twice");
        assert!(Path::new(&wt).join(".git").exists(), "the worktree is gone");
        assert_eq!(git_out(&wt, &["status", "--porcelain"]), "", "the worktree is not whole");
    }
}

/// TestSnapshotFollowsAgentBranchSwitch: an agent that switches branches
/// (or detaches HEAD) in its worktree does not take its work off the
/// session branch, which is what is delivered.
#[tokio::test]
async fn snapshot_follows_agent_branch_switch() {
    let (_t, repo) = test_repo(&[]);
    let (_tw, w) = new_ws();
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
    let wt = w.path("s_1");
    git_out(&wt, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(Path::new(&wt).join("y.txt"), "two\n").unwrap();
    let (head, stat) = w.snapshot(&ctx(), &repo, "s_1", 1).await.unwrap();
    assert_eq!(stat.files_changed, 1);
    assert_eq!(trim(git_out(&repo, &["rev-parse", "aide/s_1"])), head);
    assert_eq!(trim(git_out(&repo, &["show", &format!("{head}:y.txt")])), "two");
    assert_eq!(git_out(&wt, &["status", "--porcelain"]), "");
    assert_eq!(
        trim(git_out(&wt, &["rev-parse", "--abbrev-ref", "HEAD"])),
        "feature",
        "the agent's checkout was disturbed"
    );
    // Detached HEAD, then nothing new: the branch stays in step.
    git_out(&wt, &["checkout", "-q", "--detach"]);
    std::fs::write(Path::new(&wt).join("z.txt"), "three\n").unwrap();
    let (head2, _) = w.snapshot(&ctx(), &repo, "s_1", 2).await.unwrap();
    assert!(head2 != head && trim(git_out(&repo, &["show", &format!("{head2}:z.txt")])) == "three");
    let (head3, stat3) = w.snapshot(&ctx(), &repo, "s_1", 3).await.unwrap();
    assert!(head3 == head2 && stat3.files_changed == 0, "no-op snapshot: {head3} {stat3:?}");
}

/// What a session asks of git from start to archive: each command costs as
/// much as the daemon's own work for the whole session, and waits for a
/// slot. The answers stay right once the refs are packed.
#[tokio::test]
async fn few_git_commands_a_session() {
    let (t, repo) = test_repo(&[]);
    let (_tw, w) = new_ws();
    let log = t.path().join("trace");
    let traced = ctx().with_env(&[format!("GIT_TRACE2={}", log.display())]);
    let ran = || {
        let all = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        let names = all.lines().filter_map(|l| l.split_once("cmd_name ")?.1.split_whitespace().next());
        names.map(String::from).collect::<Vec<_>>()
    };
    let (base, _) = w.create(&traced, &repo, "", "s_1").await.unwrap();
    assert_eq!(ran(), ["rev-parse", "reset"], "start");
    std::fs::write(Path::new(&w.path("s_1")).join("c.txt"), "c\n").unwrap();
    let (head, _) = w.snapshot(&traced, &repo, "s_1", 1).await.unwrap();
    w.write_checkpoint(&traced, &repo, "s_1", 1, &head).await.unwrap();
    assert_eq!(ran(), ["add", "commit", "hash-object", "update-ref"], "a turn's end");
    assert!(w.unsaved(&traced, &repo, "s_1").await.unwrap().is_empty());
    assert_eq!(ran(), ["status"], "archive");

    git_out(&repo, &["pack-refs", "--all"]);
    assert!(base != head && read_ref(&repo, "refs/heads/aide/s_1").is_empty());
    assert_eq!(w.snapshot(&ctx(), &repo, "s_1", 2).await.unwrap().0, head, "nothing new");
    assert!(w.unsaved(&ctx(), &repo, "s_1").await.unwrap().is_empty());
    w.remove(&ctx(), &repo, "s_1").await.unwrap();
    w.restore(&ctx(), &repo, "s_1").await.unwrap();
    let wt = w.path("s_1");
    assert_eq!(trim(git_out(&wt, &["rev-parse", "HEAD"])), head);
    assert_eq!(git_out(&wt, &["status", "--porcelain"]), "");
}

/// TestProjectBase.
#[tokio::test]
async fn project_base_names_the_branch_or_commit() {
    let (_t, repo) = test_repo(&[]);
    let p = |r: &str| crate::store::Project { path: repo.clone(), default_base_ref: r.into(), ..Default::default() };
    let branch = trim(git_out(&repo, &["symbolic-ref", "--short", "HEAD"]));
    assert_eq!(project_base(&p("HEAD")).await, branch, "HEAD resolves to the branch");
    assert_eq!(project_base(&p("v1.2")).await, "v1.2", "a named ref is kept");
    git_out(&repo, &["checkout", "-q", "--detach"]);
    assert_eq!(project_base(&p("HEAD")).await, trim(git_out(&repo, &["rev-parse", "--short", "HEAD"])));
    let in_place = crate::store::Project {
        path: repo.clone(),
        workspace: aide_identity::pb::Workspace::WORKSPACE_IN_PLACE.into(),
        ..Default::default()
    };
    assert_eq!(project_base(&in_place).await, "", "an in-place project has no base");
}

/// TestCopyIncluded: a new or restored worktree gets the ignored files
/// .worktreeinclude names, and only those.
#[tokio::test]
async fn copy_included_files() {
    for (name, include) in [
        ("anywhere", "# local settings\nlocal.cfg\n.env\nsecrets/*\nnotignored.txt\n!secrets/skip\nlink\n"),
        ("paths", "/local.cfg\n/.env\nsub/.env\nsecrets/*\n/notignored.txt\n!secrets/skip\n/link\n"),
    ] {
        let (_t, repo) = test_repo(&[]);
        let write = |rel: &str, s: &str, mode: u32| {
            let p = Path::new(&repo).join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            aide_base::gofile::write_file(&p, s.as_bytes(), mode).unwrap();
        };
        write(".gitignore", "*.cfg\n.env\nsecrets/\nbuild/\nlink\n", 0o644);
        git_out(&repo, &["add", ".gitignore"]);
        git_out(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "ignore"]);
        write(".worktreeinclude", include, 0o644);
        write("local.cfg", "team = X\n", 0o600);
        write(".env", "A=1\n", 0o644);
        write("sub/.env", "B=2\n", 0o644);
        write("secrets/key", "k\n", 0o644);
        write("secrets/nested/key2", "k2\n", 0o644);
        write("secrets/skip", "s\n", 0o644);
        write("build/out", "o\n", 0o644); // ignored, not named
        write("notignored.txt", "n\n", 0o644); // named, not ignored
        #[cfg(unix)]
        std::os::unix::fs::symlink("local.cfg", Path::new(&repo).join("link")).unwrap();

        let (_tw, w) = new_ws();
        w.create(&ctx(), &repo, "", "s_1").await.unwrap();
        w.copy_included(&ctx(), &repo, "s_1").await.unwrap();
        let wt = w.path("s_1");
        let check = || {
            for (rel, want) in [
                ("local.cfg", "team = X\n"),
                (".env", "A=1\n"),
                ("sub/.env", "B=2\n"),
                ("secrets/key", "k\n"),
                ("secrets/nested/key2", "k2\n"),
            ] {
                assert_eq!(
                    std::fs::read_to_string(Path::new(&wt).join(rel)).ok().as_deref(),
                    Some(want),
                    "{name}: {rel}"
                );
            }
            for rel in ["build/out", "notignored.txt", "secrets/skip", ".worktreeinclude"] {
                assert!(std::fs::symlink_metadata(Path::new(&wt).join(rel)).is_err(), "{name}: {rel} copied");
            }
            #[cfg(unix)]
            assert_eq!(std::fs::read_link(Path::new(&wt).join("link")).unwrap().to_string_lossy(), "local.cfg");
        };
        check();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let m = std::fs::metadata(Path::new(&wt).join("local.cfg")).unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o600, "{name}: mode");
        }
        // Ignored, so the turn's snapshot leaves them out.
        assert_eq!(git_out(&wt, &["status", "--porcelain"]), "", "{name}: copied files show in status");
        // The session's own edits stay.
        std::fs::write(Path::new(&wt).join("local.cfg"), "mine\n").unwrap();
        w.copy_included(&ctx(), &repo, "s_1").await.unwrap();
        assert_eq!(std::fs::read_to_string(Path::new(&wt).join("local.cfg")).unwrap(), "mine\n", "{name}: overwritten");
        // Restored after archiving.
        w.remove(&ctx(), &repo, "s_1").await.unwrap();
        w.restore(&ctx(), &repo, "s_1").await.unwrap();
        w.copy_included(&ctx(), &repo, "s_1").await.unwrap();
        check();
    }
    // No .worktreeinclude: nothing to do.
    let (_t, repo) = test_repo(&[]);
    std::fs::write(Path::new(&repo).join(".env"), "A=1\n").unwrap();
    let (_tw, w) = new_ws();
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
    w.copy_included(&ctx(), &repo, "s_1").await.unwrap();
    assert!(!Path::new(&w.path("s_1")).join(".env").exists(), "copied without .worktreeinclude");
}

/// TestIncludePathspecs.
#[test]
fn include_pathspecs_of_patterns() {
    for (inp, want) in [
        ("apps/a/Signing.local.xcconfig\n", ":(literal)apps/a/Signing.local.xcconfig"),
        ("/config/\n# note\n!config/x\n", ":(literal)config"),
        ("apps/*/local.json\nsecrets/**/key\n", ":(literal)apps :(literal)secrets"),
        (".env\napps/a/x\n", ""),
        ("config/\n", ""),
        ("**/local.json\n", ""),
        ("\n", ""),
    ] {
        assert_eq!(include_pathspecs(inp).unwrap_or_default().join(" "), want, "{inp:?}");
    }
}

/// TestMoveWorktree: a worktree whose metadata
/// is not where git keeps it is removed by git worktree remove; one under
/// the repository's own goes directly, and so does its metadata.
#[tokio::test]
async fn remove_takes_metadata_with_it() {
    let (_t, repo) = test_repo(&[]);
    let (_tw, w) = new_ws();
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
    let admin = Path::new(&repo).join(".git/worktrees/s_1");
    assert!(admin.exists());
    w.remove(&ctx(), &repo, "s_1").await.unwrap();
    assert!(!admin.exists() && !w.exists("s_1"));
    // The fallback path's worktree (git's own add) goes the same way.
    git_out(&repo, &["config", "extensions.worktreeConfig", "true"]);
    w.create(&ctx(), &repo, "", "s_2").await.unwrap();
    w.remove(&ctx(), &repo, "s_2").await.unwrap();
    assert!(!w.exists("s_2"));
    assert!(!git_out(&repo, &["worktree", "list", "--porcelain"]).contains("s_2"));
}

/// Unsaved: what a snapshot would take now, and what moving HEAD off the
/// session branch changed.
#[tokio::test]
async fn unsaved_lists_what_no_snapshot_has() {
    let (_t, repo) = test_repo(&[]);
    let (_tw, w) = new_ws();
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
    assert!(w.unsaved(&ctx(), &repo, "s_1").await.unwrap().is_empty());
    let wt = w.path("s_1");
    std::fs::write(Path::new(&wt).join("new.txt"), "n\n").unwrap();
    std::fs::write(Path::new(&wt).join("a.txt"), "changed\n").unwrap();
    let mut u = w.unsaved(&ctx(), &repo, "s_1").await.unwrap();
    u.sort();
    assert_eq!(u, ["a.txt", "new.txt"]);
    w.snapshot(&ctx(), &repo, "s_1", 1).await.unwrap();
    assert!(w.unsaved(&ctx(), &repo, "s_1").await.unwrap().is_empty());
    // HEAD moved to a branch with other files.
    git_out(&wt, &["checkout", "-q", "-b", "elsewhere"]);
    std::fs::write(Path::new(&wt).join("there.txt"), "t\n").unwrap();
    git_out(&wt, &["add", "there.txt"]);
    git_out(&wt, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "there"]);
    assert_eq!(w.unsaved(&ctx(), &repo, "s_1").await.unwrap(), ["there.txt"]);
}

/// CleanupStale: what an interrupted create left goes, and a session's
/// next create gets through.
#[tokio::test]
async fn cleanup_stale_removes_leftovers() {
    let (_t, repo) = test_repo(&[]);
    let (_tw, w) = new_ws();
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
    w.cleanup_stale(&ctx(), &repo, "s_1").await;
    assert!(!w.exists("s_1"));
    assert!(!git_ok(&repo, &["rev-parse", "--verify", "-q", "aide/s_1"]));
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
}

/// git_pages: a page from an offset, the cut at a character, whether there
/// is more.
#[tokio::test]
async fn git_pages_read_a_page() {
    let (_t, repo) = test_repo(&[]);
    let cmds = vec![vec!["log".to_string(), "--format=%H".to_string()]];
    let (all, more) = git_pages(&repo, 0, 1 << 20, &cmds).await.unwrap();
    assert!(!more && all.trim().len() == 40);
    let (p, more) = git_pages(&repo, 10, 5, &cmds).await.unwrap();
    assert!(more && p == all[10..15], "{p:?}");
    std::fs::write(Path::new(&repo).join("u.txt"), "ééé\n").unwrap();
    let cmds = vec![vec!["show".to_string(), ":/init".to_string()], vec!["diff".to_string(), "--no-index".to_string()]];
    assert!(git_pages(&repo, 0, 1 << 20, &cmds).await.is_err(), "a failing command fails the page");
    // The page writer keeps one byte past the page, to tell there is more.
    let w = &mut PageWriter { skip: 0, max: 2, buf: Vec::new(), full: false };
    assert!(!w.write("éé".as_bytes()));
    assert_eq!(w.buf, "é".as_bytes()[..].iter().chain(&"é".as_bytes()[..1]).copied().collect::<Vec<_>>());
}

/// The remote helper's errors: git's last line, and how long it waited.
#[tokio::test]
async fn git_remote_says_what_the_remote_said() {
    let (_t, repo) = test_repo(&[]);
    let e = git_remote(&ctx(), &repo, &["fetch", "-q", "/no/such/remote"]).await.unwrap_err();
    assert!(!e.text.contains('\n') && !e.text.is_empty(), "{e}");
    assert_eq!(go_duration(REMOTE_TIMEOUT), "2m0s");
    // A local command's error names git's command.
    let e = git(&ctx(), &repo, &["rev-parse", "--verify", "nope"]).await.unwrap_err();
    assert!(e.text.starts_with("git rev-parse --verify nope: exit status 128: "), "{e}");
    assert_eq!(e.code, Some(128));
}

/// ValidateDir, ValidateRepo.
#[test]
fn validate_dir_and_repo() {
    let (_t, repo) = test_repo(&[]);
    assert!(validate_repo(&repo).is_ok());
    let sub = format!("{repo}/sub");
    let e = validate_repo(&sub).unwrap_err();
    assert!(e.contains("is inside repository") && e.ends_with("register the repository root"), "{e}");
    assert!(validate_dir(&sub).is_ok());
    let e = validate_dir(&format!("{repo}/a.txt")).unwrap_err();
    assert!(e.ends_with("is not a directory"), "{e}");
    let e = validate_dir(&format!("{repo}/nope")).unwrap_err();
    assert!(e.starts_with("path does not exist: lstat "), "{e}");
    let plain_dir = tempfile::tempdir().unwrap();
    let e = validate_repo(&plain_dir.path().to_string_lossy()).unwrap_err();
    assert!(e.ends_with("is not a git repository"), "{e}");
}

/// The Go helper's options: no hooks, no signing, whatever the repository
/// says.
#[tokio::test]
async fn snapshots_run_no_hooks_and_sign_nothing() {
    let (_t, repo) = test_repo(&[]);
    git_out(&repo, &["config", "commit.gpgsign", "true"]);
    git_out(&repo, &["config", "gpg.program", "/no/such/gpg"]);
    let hooks = Path::new(&repo).join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    aide_base::gofile::write_file(&hooks.join("pre-commit"), b"#!/bin/sh\nexit 1\n", 0o755).unwrap();
    let (_tw, w) = new_ws();
    w.create(&ctx(), &repo, "", "s_1").await.unwrap();
    std::fs::write(Path::new(&w.path("s_1")).join("x.txt"), "x\n").unwrap();
    let (head, st) = w.snapshot(&ctx(), &repo, "s_1", 1).await.unwrap();
    assert!(head.len() == 40 && st.files_changed == 1);
}

/// TestBigDiffReadAPageAtATime: a diff far bigger than a page (16 MiB) is
/// read a page at a time: the pages are the whole diff, each valid UTF-8
/// and no longer than a page. (Go's check of the bytes a page allocates
/// has no counterpart here: a page is read into a buffer of its size.)
#[tokio::test]
async fn big_diff_read_a_page_at_a_time() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().to_string_lossy().into_owned();
    git_out(&dir, &["init", "-q"]);
    git_out(&dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
    let from = trim(git_out(&dir, &["rev-parse", "HEAD"]));
    let line = "改动 diff ".repeat(20) + "\n";
    std::fs::write(t.path().join("big.txt"), line.repeat((16 << 20) / line.len())).unwrap();
    git_out(&dir, &["add", "big.txt"]);
    git_out(&dir, &["commit", "-q", "-m", "big"]);
    let to = trim(git_out(&dir, &["rev-parse", "HEAD"]));
    let whole = git_out(&dir, &["diff", "--binary", &from, &to]);
    const PAGE: usize = 256 << 10;
    let cmds = vec![vec!["diff".to_string(), "--binary".to_string(), from.clone(), to.clone()]];
    let mut got = String::new();
    let mut off = 0u64;
    loop {
        let (d, more) = git_pages(&dir, off, PAGE, &cmds).await.unwrap();
        assert!(d.len() <= PAGE, "a page of {} bytes", d.len());
        got.push_str(&d);
        off += d.len() as u64;
        if !more {
            break;
        }
    }
    assert!(got == whole, "the pages are {} bytes, the diff {}", got.len(), whole.len());
    let (d, more) = git_pages(&dir, whole.len() as u64 + 5, PAGE, &cmds).await.unwrap();
    assert!(d.is_empty() && !more, "past the end: {} {more}", d.len());
}
