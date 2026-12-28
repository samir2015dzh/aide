//! Stand-ins for what M3.3 (continue, fork, checkpoints, rollback) ports,
//! which M1.5's rollback, diff and delete call: the plan of a rollback
//! (rollbackplan.go), the checkpoints (checkpoints.go), the diff of a
//! session in place (inplacediff.go) and of binary files (diffbinary.go).
//! Before M3.3 no rollback is planned: Rollback and PreviewRollback stop
//! there, the session as it was. M3.3 removes this file.

use aide_proto::aide::session::v1::{GetDiffRequest, GetDiffResponse, RollbackPreview};
/// `copyWorkingTreeChanges` (continue.go): a rescue's new worktree is
/// given the old one's uncommitted files.
pub(crate) async fn copy_working_tree_changes(_from: &str, _to: &str) -> Result<()> {
    Ok(())
}

/// `writeCheckpoint` (checkpoints.go): the turn's snapshot kept as its
/// checkpoint, the oldest pruned.
pub(crate) async fn write_checkpoint(_s: &Sessions, _repo: &str, _id: &str, _turn: u32, _commit: &str) {}

/// `sweepContinues` (continue.go): moves to another machine that took too
/// long are called off; the janitor runs it.
pub(crate) async fn sweep_continues(_s: &Sessions, _now: std::time::SystemTime) {}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use connectrpc::ErrorCode;

use crate::sessions::{Sessions, reason};
use crate::store::{Project, SessionRow};
use crate::{Error, Result};

/// `rollbackPlan`: what putting a session's worktree at commit does to its
/// files (M3.3: the files changed, removed and new).
#[derive(Clone, Debug, Default)]
pub(crate) struct RollbackPlan {
    pub(crate) commit: String,
    /// Where the session branch is.
    pub(crate) was: String,
    pub(crate) token: String,
    /// The files no snapshot holds.
    pub(crate) fresh: Vec<String>,
}

impl RollbackPlan {
    /// `proto`.
    pub(crate) fn proto(&self, turn: u32) -> RollbackPreview {
        RollbackPreview { token: self.token.clone(), turn, ..Default::default() }
    }

    /// `inTheWay`: the new files a rollback would overwrite.
    pub(crate) fn in_the_way(&self) -> Vec<String> {
        Vec::new()
    }
}

/// `planRollback` (M3.3).
pub(crate) async fn plan_rollback(
    _s: &Sessions,
    _repo: &str,
    _id: &str,
    _commit: &str,
    _snapshots: &[String],
) -> Result<RollbackPlan> {
    Err(reason(
        ErrorCode::Unimplemented,
        "rollback_unported",
        "rolling a session back is not on this machine yet (M3.3)",
        &[],
    ))
}

/// `snapshotReadErr`: why what (a snapshot) could not be read, when one of
/// commits is gone from repo (M3.3 looks; before it, err as it is).
pub(crate) async fn snapshot_read_err(_repo: &str, _what: &str, err: Error, _commits: &[&str]) -> Error {
    err
}

/// `snapshotOf`: turn's snapshot for snapshot_read_err (0: the session's
/// snapshots as a whole).
pub(crate) fn snapshot_of(turn: u32) -> String {
    if turn == 0 { "the session's snapshots".into() } else { format!("the snapshot of turn {turn}") }
}

/// `canRollbackConversation`: whether r's agent can roll its conversation
/// back with a checkpoint, and why not.
pub(crate) fn can_rollback_conversation(s: &Sessions, r: &SessionRow) -> (bool, String) {
    let Some(n) = s.machine() else { return (true, String::new()) };
    let Some(p) = n.provider(&r.agent) else {
        return (
            false,
            format!(
                "provider {} is not available on this machine; refusing to roll back files without conversation rollback",
                aide_base::goquote::quote(&r.agent)
            ),
        );
    };
    match p.as_rollbacker() {
        Some(rb) => rb.can_rollback_conversation(),
        None => (true, String::new()),
    }
}

/// `DropCheckpointsAfter` (M3.3).
pub(crate) async fn drop_checkpoints_after(_repo: &str, _id: &str, _turn: u32) -> Result<()> {
    Ok(())
}

/// `ClearCheckpoints` (M3.3): the session's checkpoints but the latest
/// keep go.
pub(crate) async fn clear_checkpoints(_repo: &str, _id: &str, _keep: u32) {}

/// `inPlaceDiff` (M3.3): what a session in place changed in its project's
/// folder.
pub(crate) async fn in_place_diff(
    _s: &Sessions,
    _r: &SessionRow,
    _proj: &Project,
    _req: &GetDiffRequest,
) -> Result<GetDiffResponse> {
    Err(crate::cerr(ErrorCode::Unimplemented, "the diff of a session in place is not on this machine yet (M3.3)"))
}

/// `reviewErr`: why a session's changes can't be read in dir, err being
/// what git answered there (None: no repository was found).
pub(crate) fn review_err(dir: &str, err: Option<Error>) -> Error {
    if let Some(e) = err.as_ref().filter(|e| !aide_peer::reason::of(e).is_empty()) {
        return e.clone();
    }
    if !std::path::Path::new(dir).is_dir() {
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

/// `repoOf`: the repository path is in ("" none).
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

/// `diffCommands` (diffbinary.go, M3.3): the git commands whose output is
/// the diff from revs[0] to revs[1]. Until M3.3 splits out the big binary
/// files, the whole diff with their contents (M3.4's worktrees need one).
pub(crate) async fn diff_commands(_dir: &str, from: &str, to: &str) -> Result<Vec<Vec<String>>> {
    Ok(vec![vec!["diff".into(), "--binary".into(), from.into(), to.into()]])
}

// The calls of M3.3's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M3.3";
    unary rpc_fork_session(sv1::ForkSessionRequest) -> sv1::Session;
    unary rpc_list_checkpoints(sv1::ListCheckpointsRequest) -> sv1::ListCheckpointsResponse;
    unary rpc_clear_checkpoints(sv1::ClearCheckpointsRequest) -> sv1::ClearCheckpointsResponse;
    unary rpc_prepare_continue(mv1::PrepareContinueRequest) -> mv1::PrepareContinueResponse;
    unary rpc_check_continue(mv1::CheckContinueRequest) -> mv1::CheckContinueResponse;
    stream rpc_read_continue_bundle(mv1::ReadContinueBundleRequest) -> mv1::ContinueChunk;
    unary rpc_finish_continue(mv1::FinishContinueRequest) -> mv1::FinishContinueResponse;
    unary rpc_abort_continue(mv1::AbortContinueRequest) -> mv1::AbortContinueResponse;
    client rpc_receive_continue(mv1::ContinueChunk) -> mv1::ReceiveContinueResponse;
}
