//! Per-turn checkpoints, hidden git refs
//! (refs/aide/checkpoints/<session>/turn-<N>) beside the session branch,
//! with their retention; ListCheckpoints and ClearCheckpoints; and why a
//! snapshot could not be read (工单 #113, #246).

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_identity::pb::Workspace as WsKind;
use aide_proto::aide::session::v1::{
    Checkpoint, CheckpointPolicy, ClearCheckpointsResponse, DiffStat, ListCheckpointsResponse, session_event::Kind,
};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::sessions::{Principal, PrincipalKind, Sessions, reason};
use crate::store::{Project, SessionRow};
use crate::workspace::{Ctx, TempDir, Workspace, git, is_commit, short};
use crate::{Error, Result, cerr, plain};

/// `checkpointRefRoot`: per-turn workspace checkpoints in a hidden git
/// namespace, apart from user branches. Each ref points at a tag object for
/// the turn's snapshot commit, whose tagger date is when the checkpoint was
/// written: a turn that changed nothing reuses an older commit, so its
/// committer date says nothing of the checkpoint's age.
pub(crate) const CHECKPOINT_REF_ROOT: &str = "refs/aide/checkpoints/";

/// `DefaultCheckpointMaxCount`.
pub(crate) const DEFAULT_CHECKPOINT_MAX_COUNT: u32 = 20;
/// `DefaultCheckpointMaxAgeDays`.
pub(crate) const DEFAULT_CHECKPOINT_MAX_AGE_DAYS: u32 = 14;
/// `CheckpointUntrackedPolicy`: non-ignored untracked files are staged and
/// captured in each checkpoint; ignored ones are left alone.
pub(crate) const CHECKPOINT_UNTRACKED_POLICY: &str = "included_non_ignored";

/// `CheckpointRetention`: automatic pruning of the hidden refs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CheckpointRetention {
    pub(crate) max_count: u32,
    pub(crate) max_age_days: u32,
}

/// Bytes as lowercase hex.
pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `checkpointSessionPrefix`.
pub(crate) fn checkpoint_session_prefix(id: &str) -> String {
    format!("{CHECKPOINT_REF_ROOT}{id}/")
}

/// `checkpointRefName`.
pub(crate) fn checkpoint_ref_name(id: &str, turn: u32) -> String {
    format!("{CHECKPOINT_REF_ROOT}{id}/turn-{turn}")
}

/// `parseCheckpointTurn`.
fn parse_checkpoint_turn(id: &str, rf: &str) -> Option<u32> {
    let raw = rf.strip_prefix(&format!("{}turn-", checkpoint_session_prefix(id)))?;
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

/// `gitCheckpoint`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitCheckpoint {
    pub(crate) turn: u32,
    pub(crate) rf: String,
    pub(crate) commit: String,
    /// None: written before checkpoints were tagged (never pruned for its
    /// age).
    pub(crate) created_at: Option<SystemTime>,
}

fn unix(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Workspace {
    /// `WriteCheckpoint`: a hidden ref for a turn's snapshot commit,
    /// written now, touching no user branch. commit is a full id of one the
    /// repository has: git makes a tag of a missing one too, which its gc
    /// and fsck then stop at.
    pub(crate) async fn write_checkpoint(
        &self,
        ctx: &Ctx,
        repo: &str,
        id: &str,
        turn: u32,
        commit: &str,
    ) -> Result<()> {
        self.write_checkpoint_at(ctx, repo, id, turn, commit, SystemTime::now()).await
    }

    pub(crate) async fn write_checkpoint_at(
        &self,
        ctx: &Ctx,
        repo: &str,
        id: &str,
        turn: u32,
        commit: &str,
        at: SystemTime,
    ) -> Result<()> {
        if self.none || repo.is_empty() || commit.is_empty() || turn == 0 {
            return Ok(());
        }
        let tag = format!(
            "object {commit}\ntype commit\ntag aide-checkpoint-turn-{turn}\ntagger Aide <aide@localhost> {} +0000\n\nAide checkpoint: session {id}, turn {turn}\n",
            unix(at)
        );
        let tmp = TempDir::new(&std::env::temp_dir(), "aide-checkpoint-").map_err(plain)?;
        let f = aide_base::paths::join(&[&tmp.path(), "tag"]);
        std::fs::write(&f, tag).map_err(plain)?;
        let obj = git(ctx, repo, &["hash-object", "-t", "tag", "-w", &f]).await?;
        git(ctx, repo, &["update-ref", &checkpoint_ref_name(id, turn), obj.trim()]).await?;
        Ok(())
    }

    /// `ListCheckpoints`: the session's hidden refs by turn.
    pub(crate) async fn list_checkpoints(&self, ctx: &Ctx, repo: &str, id: &str) -> Result<Vec<GitCheckpoint>> {
        if self.none || repo.is_empty() {
            return Ok(Vec::new());
        }
        let prefix = checkpoint_session_prefix(id);
        let out = git(
            ctx,
            repo,
            &[
                "for-each-ref",
                "--format=%(refname)\t%(objecttype)\t%(objectname)\t%(*objectname)\t%(taggerdate:unix)",
                &prefix,
            ],
        )
        .await?;
        let mut cps = Vec::new();
        for line in out.trim().split('\n') {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            // A commit's has no peeled object or tagger date (trimmed).
            let mut parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 {
                continue;
            }
            parts.extend(["", ""]);
            let Some(turn) = parse_checkpoint_turn(id, parts[0]) else { continue };
            let mut commit = parts[2].trim().to_string();
            let mut created_at = None;
            if parts[1].trim() == "tag" {
                commit = parts[3].trim().to_string();
                if let Ok(sec) = parts[4].trim().parse::<u64>()
                    && sec > 0
                {
                    created_at = Some(aide_base::unixtime::from_unix(sec as i64, 0));
                }
            }
            cps.push(GitCheckpoint { turn, rf: parts[0].to_string(), commit, created_at });
        }
        cps.sort_by_key(|c| c.turn);
        Ok(cps)
    }

    /// `PruneCheckpoints`: the refs past the retention's limits deleted;
    /// how many.
    pub(crate) async fn prune_checkpoints(
        &self,
        ctx: &Ctx,
        repo: &str,
        id: &str,
        ret: CheckpointRetention,
        now: SystemTime,
    ) -> Result<usize> {
        if self.none || repo.is_empty() {
            return Ok(0);
        }
        let cps = self.list_checkpoints(ctx, repo, id).await?;
        let cutoff = (ret.max_age_days > 0)
            .then(|| now.checked_sub(Duration::from_secs(u64::from(ret.max_age_days) * 86400)))
            .flatten();
        let (mut drop, mut kept) = (Vec::new(), Vec::new());
        for cp in cps {
            match (cutoff, cp.created_at) {
                (Some(c), Some(at)) if at < c => drop.push(cp),
                _ => kept.push(cp),
            }
        }
        if ret.max_count > 0 && kept.len() > ret.max_count as usize {
            let overflow = kept.len() - ret.max_count as usize;
            drop.extend(kept.drain(..overflow));
        }
        let (mut removed, mut errs) = (0, Vec::new());
        for cp in &drop {
            match git(ctx, repo, &["update-ref", "-d", &cp.rf]).await {
                Ok(_) => removed += 1,
                Err(e) => errs.push(e.text),
            }
        }
        if errs.is_empty() { Ok(removed) } else { Err(plain(errs.join("\n"))) }
    }

    /// `DropCheckpointsAfter`: the refs of turns after target deleted (a
    /// rollback discarded them).
    pub(crate) async fn drop_checkpoints_after(&self, ctx: &Ctx, repo: &str, id: &str, target: u32) -> Result<()> {
        if self.none || repo.is_empty() {
            return Ok(());
        }
        let mut errs = Vec::new();
        for cp in self.list_checkpoints(ctx, repo, id).await? {
            if cp.turn > target
                && let Err(e) = git(ctx, repo, &["update-ref", "-d", &cp.rf]).await
            {
                errs.push(e.text);
            }
        }
        if errs.is_empty() { Ok(()) } else { Err(plain(errs.join("\n"))) }
    }

    /// `ClearCheckpoints`: the session's refs deleted but the latest keep
    /// (0: all); how many went and how many are left.
    pub(crate) async fn clear_checkpoints(&self, ctx: &Ctx, repo: &str, id: &str, keep: u32) -> Result<(u32, u32)> {
        if self.none || repo.is_empty() {
            return Ok((0, 0));
        }
        let cps = self.list_checkpoints(ctx, repo, id).await?;
        let n = cps.len() as u32;
        if keep >= n {
            return Ok((0, n));
        }
        let mut removed = 0;
        for cp in &cps[..(n - keep) as usize] {
            git(ctx, repo, &["update-ref", "-d", &cp.rf]).await?;
            removed += 1;
        }
        Ok((removed, n - removed))
    }
}

/// `cpTurnMeta`.
#[derive(Clone, Debug, Default)]
struct CpTurnMeta {
    prompt: String,
    diff_stat: Option<DiffStat>,
    at: Option<SystemTime>,
}

impl Sessions {
    /// `checkpointRetention`: the machine's (a test's), else the defaults.
    pub(crate) fn checkpoint_retention(&self) -> CheckpointRetention {
        let r = self.machine().map(|n| *n.m3_3.checkpoints.lock().unwrap()).unwrap_or_default();
        if r.max_count == 0 && r.max_age_days == 0 {
            return CheckpointRetention {
                max_count: DEFAULT_CHECKPOINT_MAX_COUNT,
                max_age_days: DEFAULT_CHECKPOINT_MAX_AGE_DAYS,
            };
        }
        r
    }

    fn checkpoint_policy_proto(&self) -> CheckpointPolicy {
        let r = self.checkpoint_retention();
        CheckpointPolicy {
            max_count: r.max_count,
            max_age_days: r.max_age_days,
            untracked_policy: CHECKPOINT_UNTRACKED_POLICY.into(),
            ..Default::default()
        }
    }

    /// `writeCheckpoint` as a turn ends: the turn's snapshot
    /// kept as its checkpoint, the oldest pruned. made: the turn made that
    /// snapshot; else it is an earlier one, which may be gone by now.
    /// created: when the session was.
    pub(crate) async fn write_checkpoint(
        &self,
        repo: &str,
        id: &str,
        turn: u32,
        commit: &str,
        made: bool,
        created: SystemTime,
    ) {
        let ctx = Ctx::none();
        let ws = self.ws();
        let ret = self.checkpoint_retention();
        // Nothing is past a limit before the session is: it has at most a
        // checkpoint a turn, and none older than itself.
        let max_age = Duration::from_secs(u64::from(ret.max_age_days) * 86400);
        let due = turn > ret.max_count || created.elapsed().map_or(true, |age| age >= max_age);
        let written = if made || ws.none || commit.is_empty() || is_commit(&ctx, repo, commit).await {
            ws.write_checkpoint(&ctx, repo, id, turn, commit).await
        } else {
            Err(plain(format!("commit {commit} is not in the repository any more")))
        };
        if let Err(e) = written {
            self.warn(
                "checkpoint ref write failed",
                &[("session", id.into()), ("turn", turn.to_string()), ("err", crate::go_text(&e))],
            );
        } else if due && let Err(e) = ws.prune_checkpoints(&ctx, repo, id, ret, SystemTime::now()).await {
            self.warn(
                "checkpoint ref prune failed",
                &[("session", id.into()), ("turn", turn.to_string()), ("err", crate::go_text(&e))],
            );
        }
    }

    /// `checkpointStatus`: whether checkpoints are on for the session, and
    /// why not (never silent).
    fn checkpoint_status(&self, r: &SessionRow, proj: Option<&Project>) -> (bool, String) {
        if self.ws_none() {
            return (false, "workspace snapshots are disabled in this daemon configuration".into());
        }
        if r.workspace == WsKind::WORKSPACE_IN_PLACE {
            if let Some(p) = proj
                && crate::workspace::validate_repo(&p.path).is_ok()
            {
                return (
                    false,
                    "session runs in place (in-place mode): Aide does not modify the project's working tree or git refs, so per-turn checkpoints and rollback are disabled".into(),
                );
            }
            return (
                false,
                "non-git project directory: git hidden-ref checkpoints are disabled (not silently skipped); open a git repository root to enable per-turn checkpoints and rollback".into(),
            );
        }
        if proj.is_none() {
            return (
                false,
                format!("project {} no longer exists on this machine", aide_base::goquote::quote(&r.project_id)),
            );
        }
        (true, String::new())
    }

    /// `ListCheckpoints`.
    pub(crate) async fn list_checkpoints(&self, p: &Principal, id: &str) -> Result<ListCheckpointsResponse> {
        let (_, r) = self.find(p, id, false)?;
        let proj = self.st.project(&r.project_id).ok().flatten();
        let (enabled, disabled) = self.checkpoint_status(&r, proj.as_ref());
        let (mut can, mut refused) = can_rollback_conversation(self, &r);
        if !enabled {
            // Why there are no checkpoints comes first (in place, not git).
            (can, refused) = (false, disabled.clone());
        }
        let mut resp = ListCheckpointsResponse {
            session_id: id.into(),
            enabled,
            disabled_reason: disabled,
            can_rollback: can,
            rollback_refused_reason: refused,
            policy: MessageField::some(self.checkpoint_policy_proto()),
            ..Default::default()
        };
        let Some(proj) = proj.filter(|_| enabled) else { return Ok(resp) };
        let cps = self
            .ws()
            .list_checkpoints(&Ctx::none(), &proj.path, id)
            .await
            .map_err(|e| plain(format!("list checkpoints: {}", crate::go_text(&e))))?;
        let meta = self.checkpoint_turn_meta(id);
        let mut prev = r.base_commit.clone();
        for cp in cps {
            let m = meta.get(&cp.turn).cloned().unwrap_or_default();
            let ts = cp.created_at.or(m.at);
            let mut item = Checkpoint {
                turn: cp.turn,
                r#ref: cp.rf.clone(),
                commit: cp.commit.clone(),
                diff_stat: m.diff_stat.map(MessageField::some).unwrap_or_default(),
                changed: !cp.commit.is_empty() && cp.commit != prev,
                prompt_excerpt: m.prompt,
                ..Default::default()
            };
            if let Some(t) = ts {
                item.created_at = MessageField::some(crate::checks::timestamp(t));
            }
            resp.checkpoints.push(item);
            if !cp.commit.is_empty() {
                prev = cp.commit;
            }
        }
        Ok(resp)
    }

    /// `ClearCheckpoints`: the session's checkpoints pruned by hand.
    pub(crate) async fn clear_checkpoints(
        &self,
        p: &Principal,
        id: &str,
        keep: u32,
    ) -> Result<ClearCheckpointsResponse> {
        let (_, r) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        let Some(proj) = self.st.project(&r.project_id).ok().flatten() else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("project {} no longer exists", aide_base::goquote::quote(&r.project_id)),
            ));
        };
        let (enabled, disabled) = self.checkpoint_status(&r, Some(&proj));
        if !enabled {
            return Err(cerr(ErrorCode::FailedPrecondition, disabled));
        }
        let (removed, remaining) = self
            .ws()
            .clear_checkpoints(&Ctx::none(), &proj.path, id, keep)
            .await
            .map_err(|e| plain(format!("clear checkpoints: {}", crate::go_text(&e))))?;
        self.audit_log(AuditRecord {
            kind: "session.checkpoints.clear".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            ..Default::default()
        });
        Ok(ClearCheckpointsResponse { removed, remaining, ..Default::default() })
    }

    /// `checkpointTurnMeta`: the prompt excerpt and diff stat of each turn
    /// from the stored events, the turns an earlier rollback discarded left
    /// out.
    fn checkpoint_turn_meta(&self, id: &str) -> HashMap<u32, CpTurnMeta> {
        let mut out: HashMap<u32, CpTurnMeta> = HashMap::new();
        let mut all = Vec::new();
        let mut before = 0;
        loop {
            let Ok((evs, more, _)) = self.st.event_page(id, 0, before, 500) else { break };
            let Some(first) = evs.first().map(|e| e.seq) else { break };
            all.splice(0..0, evs);
            if !more {
                break;
            }
            before = first;
        }
        let mut current = 0;
        for ev in &all {
            match &ev.kind {
                Some(Kind::RolledBack(rb)) => {
                    out.retain(|t, _| *t <= rb.turn);
                    current = rb.turn;
                }
                Some(Kind::TurnStarted(ts)) => current = ts.turn,
                Some(Kind::UserMessage(u)) => {
                    let t = current.max(1);
                    let m = out.entry(t).or_default();
                    if m.prompt.is_empty() && !u.text.is_empty() {
                        m.prompt = aide_provider::truncate(u.text.trim(), 120).0;
                    }
                }
                Some(Kind::TurnCompleted(tc)) => {
                    let m = out.entry(tc.turn).or_default();
                    m.diff_stat = tc.diff_stat.as_option().cloned();
                    if let Some(t) = ev.ts.as_option() {
                        m.at = Some(aide_base::unixtime::from_unix(t.seconds.max(0), t.nanos.max(0) as u32));
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// `canRollbackConversation`: whether r's agent can roll its conversation
/// back with a checkpoint, so files and conversation never part, and why
/// not.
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

/// `snapshotReadErr`: why reading a session's turn snapshots (commits, in
/// repo) failed with err, three cases kept apart (工单 #246): a snapshot
/// is not in the repository — not found; or one is, but files of it
/// cannot be read here (objects missing, and none fetched) — unavailable.
/// Any other failure is err itself. what names the read ("the snapshot of
/// turn 3"). (Go's first case, a read cancelled by its caller, has no
/// caller here that cancels.)
pub(crate) async fn snapshot_read_err(repo: &str, what: &str, err: Error, commits: &[&str]) -> Error {
    // Its own bound: what is checked is the repository, not the request.
    let ctx = Ctx::none().timeout(Duration::from_secs(30));
    for c in commits {
        if !is_commit(&ctx, repo, c).await {
            return reason(
                ErrorCode::FailedPrecondition,
                "checkpoint_not_found",
                format!("{what} ({}) is not in the project's repository any more", short(c)),
                &[],
            );
        }
    }
    for c in commits {
        let missing = missing_objects(&ctx, repo, c).await;
        if !missing.is_empty() {
            return reason(
                ErrorCode::FailedPrecondition,
                "checkpoint_unavailable",
                format!(
                    "{what} ({}) is in the project's repository, but its files could not be read there ({missing}): its objects are missing and were not fetched",
                    short(c)
                ),
                &[],
            );
        }
    }
    err
}

/// `missingObjects`: what of commit's files the repository lacks ("" when
/// none): the first object missing, or why its tree could not be listed.
pub(crate) async fn missing_objects(ctx: &Ctx, repo: &str, commit: &str) -> String {
    match git(ctx, repo, &["rev-list", "--objects", "--missing=print", "--no-walk", "--end-of-options", commit]).await {
        Err(e) => {
            let msg = e.text;
            let msg = match msg.rfind("fatal: ") {
                Some(i) => &msg[i + "fatal: ".len()..],
                None => &msg,
            };
            msg.trim().to_string()
        }
        Ok(out) => out
            .lines()
            .find_map(|l| l.strip_prefix('?'))
            .map(|oid| format!("object {} missing", short(oid.trim())))
            .unwrap_or_default(),
    }
}

/// `snapshotOf`: turn's snapshot for snapshot_read_err (0: the session's
/// snapshots as a whole).
pub(crate) fn snapshot_of(turn: u32) -> String {
    if turn == 0 { "the session's snapshots".into() } else { format!("the snapshot of turn {turn}") }
}
