//! `inplacediff.go` (M3.3): the changes of a session that works in place
//! (工单 #314). Aide snapshots nothing there, so they are read from the git
//! repository it works in: what differs, in its folder as it stands now,
//! from its last commit before the session began. That is the project's
//! repository or, when the project's folder is only a container of others,
//! the one the session's own tool calls name. Nothing is written in it,
//! not even its index.

use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use aide_proto::aide::session::v1::{GetDiffRequest, GetDiffResponse, SessionEvent, ToolCall, session_event::Kind};
use buffa::MessageField;
use connectrpc::ErrorCode;
use sha2::Digest as _;

use crate::diffbinary::diff_commands;
use crate::sessions::MAX_DIFF;
use crate::sessions::{Sessions, reason};
use crate::store::{Project, SessionRow};
use crate::workspace::{Ctx, TempDir, copy_index, diff_stat_revs, git, git_pages_in, index_file};
use crate::writer::WriteOp;
use crate::{Error, Result, cerr, plain};

impl Sessions {
    /// `inPlaceDiff`: Diff for a session that works in place, for the
    /// owner: the repository may be outside the project, and hold others'
    /// changes too.
    pub(crate) async fn in_place_diff(
        &self,
        r: &SessionRow,
        proj: &Project,
        req: &GetDiffRequest,
    ) -> Result<GetDiffResponse> {
        if req.turn > 0 {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!(
                    "session {} works in place: Aide takes no per-turn snapshots there, so only its changes as a whole can be read",
                    r.id
                ),
            ));
        }
        let dir = if r.worktree.is_empty() { proj.path.clone() } else { r.worktree.clone() };
        self.sync(WriteOp::default()).await?; // the events read below are stored
        let events = self.all_events(&r.id)?;
        let (repo, others) = worked_in_repos(&dir, &events);
        if repo.is_empty() {
            return Err(review_err(&dir, None));
        }
        let mut began = r.created_at;
        if let Some(t) = events.first().and_then(|e| e.ts.as_option()) {
            // An imported session began before its row.
            let t = UNIX_EPOCH + std::time::Duration::new(t.seconds.max(0) as u64, t.nanos.max(0) as u32);
            if t < began {
                began = t;
            }
        }
        let mut resp = match working_tree_diff(&Ctx::none(), &repo, began, req).await {
            Ok(r) => r,
            Err(e) => return Err(review_err(&repo, Some(e))),
        };
        resp.repository = repo;
        resp.other_repositories = others;
        Ok(resp)
    }
}

/// `reviewErr`: why a session's changes can't be read in dir, err being
/// what git answered there (None: no repository was found): what no retry
/// mends is FAILED_PRECONDITION. An error that has its reason stays as it
/// is.
pub(crate) fn review_err(dir: &str, err: Option<Error>) -> Error {
    if let Some(e) = err.as_ref().filter(|e| !aide_peer::reason::of(e).is_empty()) {
        return e.clone();
    }
    if !crate::rescue::dir_exists(dir) {
        return reason(
            ErrorCode::FailedPrecondition,
            "review_folder_gone",
            format!("the folder {dir} is not there any more: there are no changes to review"),
            &[("dir", dir)],
        );
    }
    if repo_of(dir).is_empty() {
        return reason(
            ErrorCode::FailedPrecondition,
            "review_not_git",
            format!(
                "{dir} is not a git repository, and the session worked in no other: there are no changes to review"
            ),
            &[("dir", dir)],
        );
    }
    let detail = err.map(|e| crate::go_text(&e)).unwrap_or_default().trim().to_string();
    let last = detail.rsplit('\n').next().unwrap_or("").to_string();
    reason(
        ErrorCode::Internal,
        "review_git_failed",
        format!("git could not read the changes in {dir}: {detail}"),
        &[("dir", dir), ("detail", &last)],
    )
}

/// `workingTreeDiff`: what differs in repo's folder, untracked files
/// included, from its last commit before since.
pub(crate) async fn working_tree_diff(
    ctx: &Ctx,
    repo: &str,
    since: SystemTime,
    req: &GetDiffRequest,
) -> Result<GetDiffResponse> {
    let tmp = TempDir::new(&std::env::temp_dir(), "aide-review-").map_err(plain)?;
    // A shadow index, a copy of the real one: the untracked files are
    // marked in it (add -N), for git diff to show them.
    let shadow = aide_base::paths::join(&[&tmp.path(), "index"]);
    let idx = index_file(ctx, repo).await?;
    copy_index(&idx, &shadow).map_err(plain)?;
    let ctx = ctx.with_env(&[format!("GIT_INDEX_FILE={shadow}")]);
    // The files it can't mark (a nested repository without a commit, a file
    // locked) are skipped, and git says so by its exit code.
    if git(&ctx, repo, &["add", "-N", "--ignore-errors", "--", "."]).await.is_err()
        && let Some(why) = ctx.err()
    {
        return Err(plain(why));
    }
    let mut base = String::new();
    let head = git(&ctx, repo, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).await;
    let head = head.map(|h| h.trim().to_string()).unwrap_or_default();
    if !head.is_empty() {
        let secs = since.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let before = format!("--before=@{secs}");
        base = git(&ctx, repo, &["rev-list", "-1", "--first-parent", &before, &head]).await?.trim().to_string();
    }
    if base.is_empty() {
        // No commit is that old: all of it is new.
        let empty = ctx.with_env(&[format!("GIT_INDEX_FILE={shadow}.empty")]);
        git(&empty, repo, &["read-tree", "--empty"]).await?;
        base = git(&empty, repo, &["write-tree"]).await?.trim().to_string();
    }
    let state = working_tree_state(&ctx, repo, &head, &base).await?;
    let stat = diff_stat_revs(&ctx, repo, &[&base]).await?;
    let mut resp = GetDiffResponse {
        stat: MessageField::some(stat),
        base_commit: base.clone(),
        head_commit: state,
        ..Default::default()
    };
    if req.stat_only {
        return Ok(resp);
    }
    let cmds = diff_commands(&ctx, repo, &[&base]).await?;
    let (d, more) = git_pages_in(&ctx, repo, req.offset, MAX_DIFF, &cmds).await?;
    if more {
        resp.truncated = true;
        resp.next_offset = req.offset + d.len() as u64;
    }
    resp.diff = d;
    Ok(resp)
}

/// `workingTreeState`: identifies the files as they stand: the size and
/// time of each that differs from base. A page of a diff read from other
/// files than the page before is not its next one.
async fn working_tree_state(ctx: &Ctx, repo: &str, head: &str, base: &str) -> Result<String> {
    let out = git(ctx, repo, &["diff", "--no-renames", "--name-only", "-z", base]).await?;
    let mut h = sha2::Sha256::new();
    h.update(format!("{head} {base}\n"));
    for p in out.split('\0').filter(|p| !p.is_empty()) {
        h.update(p.as_bytes());
        h.update(b"\0");
        if let Ok(st) = std::fs::symlink_metadata(std::path::Path::new(repo).join(p)) {
            let ns =
                st.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i64);
            h.update(format!("{} {ns}", st.len()));
        }
        h.update(b"\0");
    }
    Ok(crate::checkpoints::hex(&h.finalize()[..20]))
}

/// `repoOf`: the top folder of the git repository that path, or where it
/// was, is in; "" when in none.
pub(crate) fn repo_of(path: &str) -> String {
    let mut dir = std::path::PathBuf::from(aide_base::paths::clean(path));
    loop {
        if std::fs::symlink_metadata(dir.join(".git")).is_ok() {
            return dir.to_string_lossy().into_owned();
        }
        if !dir.pop() {
            return String::new();
        }
    }
}

/// `workedInRepos`: the repository of a session that works in dir, and the
/// others it edited files in: dir's own unless its edits were all
/// elsewhere; else the one it edited last; else, with no edit seen, the one
/// its commands last went to. "" for none.
pub(crate) fn worked_in_repos(dir: &str, events: &[SessionEvent]) -> (String, Vec<String>) {
    let own = repo_of(dir);
    let (mut edited, mut visited): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new()); // latest first
    let add = |list: &mut Vec<String>, path: &str| {
        let mut path = native_path(path);
        if !std::path::Path::new(&path).is_absolute() {
            path = aide_base::paths::join(&[dir, &path]);
        }
        let r = repo_of(&path);
        if !r.is_empty() && !list.iter().any(|x| crate::shown::same_path(x, &r)) {
            list.push(r);
        }
    };
    for e in events.iter().rev() {
        let Some(Kind::ToolCall(tc)) = &e.kind else { continue };
        if tc.decision == "deny" {
            continue;
        }
        let (edits, dirs) = tool_places(tc);
        for p in &edits {
            add(&mut edited, p);
        }
        for p in dirs.iter().rev() {
            add(&mut visited, p);
        }
    }
    let is_own = |r: &String| crate::shown::same_path(r, &own);
    let repo = if !own.is_empty() && (edited.is_empty() || edited.iter().any(is_own)) {
        own.clone()
    } else if let Some(r) = edited.first() {
        r.clone()
    } else if let Some(r) = visited.first() {
        r.clone()
    } else {
        String::new()
    };
    let others = edited.into_iter().filter(|r| !crate::shown::same_path(r, &repo)).collect();
    (repo, others)
}

/// `toolPlaces`: the files a tool call edits, and the folders its command
/// goes to, as the call names them. Its summary is the path (Claude Code),
/// the paths joined (Codex), a line that names one (ACP), the command, or
/// the raw arguments (DSH).
pub(crate) fn tool_places(tc: &ToolCall) -> (Vec<String>, Vec<String>) {
    let sum = tc.summary.trim();
    if sum.starts_with('{')
        && let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(sum)
    {
        let s = |keys: &[&str]| -> String {
            keys.iter()
                .find_map(|k| m.get(*k).and_then(|v| v.as_str()).filter(|v| !v.is_empty()))
                .unwrap_or_default()
                .to_string()
        };
        let cmd = s(&["command", "cmd", "script"]);
        if !cmd.is_empty() {
            let mut dirs = Vec::new();
            let d = s(&["cwd", "workdir", "working_directory"]);
            if !d.is_empty() {
                dirs.push(d);
            }
            dirs.extend(command_dirs(&cmd));
            return (Vec::new(), dirs);
        }
        let changes = m.contains_key("content") || m.contains_key("old_string") || m.contains_key("edits");
        let p = s(&["file_path", "filePath", "path", "notebook_path"]);
        let edits = if !p.is_empty() && changes { vec![p] } else { Vec::new() };
        return (edits, Vec::new());
    }
    match tc.kind.as_str() {
        "shell" => (Vec::new(), command_dirs(sum)),
        "edit" => {
            let mut edits = Vec::new();
            for p in sum.split(", ") {
                let p = p.trim_matches(|c| "`\"' ".contains(c));
                if std::path::Path::new(&native_path(p)).is_absolute()
                    || (!p.contains([' ', '\t', '\n']) && !p.is_empty())
                {
                    edits.push(p.to_string());
                } else if let Some(m) = ABS_PATH.find(p) {
                    edits.push(m.as_str().trim_end_matches(['`', '"', '\'']).to_string());
                }
            }
            (edits, Vec::new())
        }
        _ => (Vec::new(), Vec::new()),
    }
}

/// `absPathRE`: an absolute path in a line of words, to its end.
static ABS_PATH: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?:[A-Za-z]:[\\/]|/).*$").unwrap());

/// `goToRE`: the folder a command goes to: cd, pushd, Set-Location, or
/// git's -C.
static GO_TO: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r#"(?:^|[;&|(]|\s)(?:(?i:cd(?:\s+/d)?|pushd|chdir|set-location(?:\s+-(?:literal)?path)?)|git\s+-C)\s+("[^"\n]+"|'[^'\n]+'|[^\s;&|)]+)"#,
    )
    .unwrap()
});

/// `commandDirs`.
pub(crate) fn command_dirs(cmd: &str) -> Vec<String> {
    GO_TO
        .captures_iter(cmd)
        .filter_map(|m| {
            let d = m[1].trim_matches(|c| c == '"' || c == '\'');
            (!d.is_empty() && d != "-" && !d.starts_with('~') && !d.contains('$')).then(|| d.to_string())
        })
        .collect()
}

/// `nativePath`: a path as Git Bash on Windows writes it, /d/work, as
/// Windows does; any other as it is.
pub(crate) fn native_path(p: &str) -> String {
    let b = p.as_bytes();
    if cfg!(windows) && b.len() >= 2 && b[0] == b'/' && (b.len() == 2 || b[2] == b'/') && p.is_char_boundary(2) {
        let rest = p[2..].trim_start_matches('/').replace('/', "\\");
        return format!("{}:\\{rest}", &p[1..2]);
    }
    p.to_string()
}
