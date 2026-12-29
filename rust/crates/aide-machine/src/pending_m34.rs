//! Stand-ins for what M3.4 (workspace) ports of `workspace.go`: checking a
//! project's folder (`ValidateDir`, `ValidateRepo`), with git run plainly
//! (M3.4 brings Go's git helper: its environment, semaphore and timeouts).

use std::path::{Path, PathBuf};

/// `filepath.Abs` then `filepath.EvalSymlinks`.
fn abs_real(path: &str) -> Result<PathBuf, String> {
    let p = Path::new(path);
    let abs =
        if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(p) };
    std::fs::canonicalize(&abs)
        .map_err(|e| format!("path does not exist: lstat {}: {}", abs.display(), aide_base::gofile::errno_text(&e)))
}

/// `ValidateDir`: the real path of the folder at path.
pub(crate) fn validate_dir(path: &str) -> Result<String, String> {
    let abs = abs_real(path)?;
    if !abs.is_dir() {
        return Err(format!("{path} is not a directory"));
    }
    Ok(abs.to_string_lossy().into_owned())
}

/// `ValidateRepo`: path is the top level of a git repository.
pub(crate) fn validate_repo(path: &str) -> Result<String, String> {
    let abs = abs_real(path)?;
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&abs)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let top = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => return Err(format!("{path} is not a git repository")),
    };
    let top = std::fs::canonicalize(&top).map(|t| t.to_string_lossy().into_owned()).unwrap_or(top);
    let abs = abs.to_string_lossy().into_owned();
    if top != abs {
        return Err(format!("{path} is inside repository {top}; register the repository root"));
    }
    Ok(abs)
}

/// `git` run plainly in dir (M3.4 brings Go's helper): its output, or its
/// error, given up after timeout.
pub(crate) fn git_plain(dir: &str, args: &[&str], timeout: std::time::Duration) -> Result<String, String> {
    use std::io::Read as _;
    let mut cmd = std::process::Command::new("git");
    if !dir.is_empty() {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().expect("piped");
    let mut errs = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut o = String::new();
        let mut e = String::new();
        let _ = out.read_to_string(&mut o);
        let _ = errs.read_to_string(&mut e);
        (o, e)
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {}: timed out", args.first().unwrap_or(&"")));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let (o, e) = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("git {}: {}", args.first().unwrap_or(&""), e.trim()));
    }
    Ok(o)
}

/// `remoteBranch` (repo.go): the branch of GitHub repository r a session
/// starts from: branch, which r must have, or r's default one.
pub(crate) async fn remote_branch(r: &crate::repo::GithubRepo, branch: &str) -> crate::Result<String> {
    use connectrpc::ErrorCode;
    let unreachable = |e: String| {
        crate::cerr(
            ErrorCode::FailedPrecondition,
            format!(
                "this machine cannot reach GitHub repository {r} with its own git login: {e}; sign in on the machine (gh auth login, or git's credentials or ssh key) or check the repository's name"
            ),
        )
    };
    let url = r.url.clone();
    let run = |args: Vec<String>| async move {
        tokio::task::spawn_blocking(move || {
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            git_plain("", &a, std::time::Duration::from_secs(60))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    };
    if branch.is_empty() {
        let out = run(vec!["ls-remote".into(), "--symref".into(), url, "HEAD".into()]).await.map_err(unreachable)?;
        for line in out.lines() {
            if let Some(b) = line.strip_prefix("ref: refs/heads/").and_then(|r| r.strip_suffix("\tHEAD")) {
                return Ok(b.to_string());
            }
        }
        return Err(crate::cerr(
            ErrorCode::FailedPrecondition,
            format!("GitHub repository {r} has no default branch (is it empty?)"),
        ));
    }
    let valid =
        !branch.starts_with('-') && run(vec!["check-ref-format".into(), format!("refs/heads/{branch}")]).await.is_ok();
    if !valid {
        return Err(crate::cerr(
            ErrorCode::InvalidArgument,
            format!("{} is not a branch name", aide_base::goquote::quote(branch)),
        ));
    }
    let out = run(vec!["ls-remote".into(), "--heads".into(), url, format!("refs/heads/{branch}")])
        .await
        .map_err(unreachable)?;
    if out.trim().is_empty() {
        return Err(crate::cerr(
            ErrorCode::NotFound,
            format!("GitHub repository {r} has no branch {}", aide_base::goquote::quote(branch)),
        ));
    }
    Ok(branch.to_string())
}

// M1.5: the workspace as archive, unarchive, delete, rollback and the diff
// use it. Before M3.4 no worktree is made (prepare makes it), so these say
// so where one would be read or changed, and leave it as it is.

/// `ws.Create` (M3.4): session id's worktree, made from base_ref: the
/// commit it starts at and its branch. Before M3.4 it is a plain folder,
/// as with WorkspaceMode "none": no commit, no branch, and no snapshots
/// (SNAPSHOTS).
pub(crate) async fn ws_create(
    s: &crate::sessions::Sessions,
    _repo: &str,
    _base_ref: &str,
    id: &str,
) -> crate::Result<(String, String)> {
    std::fs::create_dir_all(s.ws_path(id)).map_err(crate::plain)?;
    Ok((String::new(), String::new()))
}

/// `ws.CleanupStale` (M3.4): what an earlier start of session id that was
/// interrupted before its branch was stored left behind.
pub(crate) async fn ws_cleanup_stale(_repo: &str, _id: &str) {}

/// `fetchRepo` and `syncClone` (M3.4, 工单 #208): a project of a GitHub
/// repository fetched before a worktree is made from it.
pub(crate) async fn fetch_repo(
    _s: &crate::sessions::Sessions,
    _l: &std::sync::Arc<crate::sessions::Live>,
    _repo: &str,
) -> crate::Result<()> {
    Ok(())
}

/// `workspacePrompt` (workspacereq.go, M3.4): what the agent is told of
/// the project's workspace (its requirements file); "" before M3.4.
pub(crate) fn workspace_prompt(_repo: &str) -> String {
    String::new()
}

/// Whether a turn's end takes a snapshot of its worktree (ws.Snapshot):
/// not before M3.4, whose worktrees are folders without git.
pub(crate) const SNAPSHOTS: bool = false;

/// `ws.Snapshot` (M3.4): the worktree of session id committed at the end
/// of turn: its commit, and the turn's diff stat.
pub(crate) async fn ws_snapshot(_repo: &str, _id: &str, _turn: u32) -> crate::Result<(String, sv1::DiffStat)> {
    Err(unported("a worktree's snapshot"))
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

impl crate::sessions::Sessions {
    /// `ws.Path`: the worktree of session id.
    pub(crate) fn ws_path(&self, id: &str) -> String {
        aide_base::paths::join(&[&self.data_dir, "worktrees", id])
    }

    /// `ws.Exists`.
    pub(crate) fn ws_exists(&self, id: &str) -> bool {
        std::fs::metadata(self.ws_path(id)).is_ok()
    }

    /// `ws.none`: git worktrees are off (WorkspaceMode "none").
    pub(crate) fn ws_none(&self) -> bool {
        self.machine().is_some_and(|n| n.cfg.workspace_mode == "none")
    }
}

/// What the stand-ins answer for what M3.4 does to a worktree.
fn unported(what: &str) -> crate::Error {
    crate::cerr(connectrpc::ErrorCode::Unimplemented, format!("{what} is not on this machine yet (M3.4)"))
}

/// `ws.Unsaved` (M3.4): the paths in the worktree its last turn's snapshot
/// lacks. Before M3.4 they are not read: archive keeps the worktree.
pub(crate) async fn ws_unsaved(_repo: &str, _id: &str) -> crate::Result<Vec<String>> {
    Err(unported("reading a worktree's changes"))
}

/// `ws.Remove` (M3.4): the worktree goes, its branch stays.
pub(crate) async fn ws_remove(_repo: &str, _id: &str) -> crate::Result<()> {
    Err(unported("removing a worktree"))
}

/// `ws.Restore` (M3.4): the session's branch checked out again in its
/// worktree. Before M3.4 no session was given a worktree (prepare makes
/// it), so there is none to restore: the session goes on as it was.
pub(crate) async fn ws_restore(_repo: &str, _id: &str) -> crate::Result<()> {
    Ok(())
}

/// `ws.CopyIncluded` and `ws.CopyAntigravityIgnore` (M3.4, M5.1): the
/// files a new worktree is given.
pub(crate) async fn ws_copy_included(_repo: &str, _id: &str) -> crate::Result<()> {
    Ok(())
}

/// `ws.Reset` (M3.4): the worktree and branch put at the plan's commit.
pub(crate) async fn ws_reset(
    _repo: &str,
    _id: &str,
    _plan: &crate::pending_m33::RollbackPlan,
    _delete_fresh: bool,
) -> crate::Result<()> {
    Err(unported("resetting a worktree"))
}

/// `diffStat` (M3.4): the diff's numbers from revs[0] to revs[1].
pub(crate) async fn diff_stat(_dir: &str, _from: &str, _to: &str) -> crate::Result<sv1::DiffStat> {
    Err(unported("a diff's numbers"))
}

/// `gitPages` (M3.4): the output of cmds from skip, at most max bytes
/// (diff_page's cut), and whether there is more.
pub(crate) async fn git_pages(
    _dir: &str,
    _skip: u64,
    _max: usize,
    _cmds: &[Vec<String>],
) -> crate::Result<(String, bool)> {
    Err(unported("a diff"))
}

/// `projectBase`: what a new session's worktree in p starts from, as
/// ListProjects shows it: its default base ref, or the branch (else the
/// commit) its HEAD is ("" in place).
pub(crate) async fn project_base(p: &crate::store::Project) -> String {
    if p.workspace == aide_identity::pb::Workspace::WORKSPACE_IN_PLACE {
        return String::new();
    }
    if p.default_base_ref != "HEAD" {
        return p.default_base_ref.clone();
    }
    let path = p.path.clone();
    let task = tokio::task::spawn_blocking(move || {
        let t = std::time::Duration::from_secs(5);
        if let Ok(b) = git_plain(&path, &["symbolic-ref", "--short", "-q", "HEAD"], t)
            && !b.trim().is_empty()
        {
            return b.trim().to_string();
        }
        match git_plain(&path, &["rev-parse", "--short", "HEAD"], t) {
            Ok(c) => c.trim().to_string(),
            Err(_) => "HEAD".into(),
        }
    });
    task.await.unwrap_or_else(|_| "HEAD".into())
}

// The calls of M3.4's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M3.4";
    unary rpc_rescue_session(sv1::RescueSessionRequest) -> sv1::Session;
    unary rpc_restart_session(sv1::RestartSessionRequest) -> sv1::RestartSessionResponse;
    unary rpc_handoff_session(sv1::HandoffSessionRequest) -> sv1::HandoffSessionResponse;
}
