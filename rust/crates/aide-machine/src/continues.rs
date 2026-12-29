//! `continue.go` (M3.3): Continue On (工单 #250, docs/continue-on.md): a
//! session moves from this machine to another of the owner's, or comes
//! here from one. Native resume does not cross machines (the agents keep
//! their conversations on the machine, under its paths), so what moves is
//! the session's worktree, as a snapshot in a git bundle, and its events;
//! the session goes on there as a new one, its agent told what came
//! before. The owner's device carries both between the machines through
//! the relay: they are never in touch.
//!
//! (`continue` is a keyword: the module is `continues`.)

use std::collections::HashMap;
use std::io::{Read as _, Seek as _};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::pb::Workspace as WsKind;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::machine::v1::continue_chunk::Kind as ChunkKind;
use aide_proto::aide::session::v1::session_event::Kind;
use aide_proto::aide::session::v1::{Session, SessionEvent, SessionProgress, SessionStatus, StatusChanged};
use buffa::{Message as _, MessageField};
use connectrpc::ErrorCode;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::audit::AuditRecord;
use crate::sessionmeta::{GoTime, SessionMeta};
use crate::sessions::{Live, LiveState, Principal, Sessions, event, go, reason, unavailable};
use crate::store::{Project, SessionRow, session_meta_key, start_notes_key};
use crate::workspace::{
    Ctx, SESSION_BRANCH_PREFIX, copy_index, git, git_unlimited, index_file, is_commit, resolve_ref, session_branch,
    short,
};
use crate::writer::{WriteOp, clone_row};
use crate::{Error, Result, cerr, go_text, plain};

/// `continueRefPrefix`: holds a move's snapshot in the project's
/// repository, on both machines, while it lasts.
pub(crate) const CONTINUE_REF_PREFIX: &str = "refs/aide/continue/";
/// `continueChunk`: how much of the bundle one message carries.
const CONTINUE_CHUNK: usize = 256 << 10;
/// `continueMaxBundle`: a bigger snapshot is refused (it would hold the
/// relay for long); without commits in common the whole history goes.
const CONTINUE_MAX_BUNDLE: u64 = 1 << 30;
/// `continueIdle`: a move that has not moved for this long is undone.
const CONTINUE_IDLE: Duration = Duration::from_secs(15 * 60);
/// `continueKept`: how long a machine remembers a session it took, so that
/// the owner's device can ask again whether it did.
const CONTINUE_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);
/// `continueCandidates`: how many recent commits the other machine is
/// asked about.
const CONTINUE_CANDIDATES: usize = 256;

static CONTINUE_ID: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[a-z0-9][a-z0-9_-]{0,63}$").unwrap());

/// `continueRec`: a move as a machine keeps it, until it is done or
/// undone: what to clean up after one cut short, also across a restart.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ContinueRec {
    /// The session moves away from here; else it comes here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) from: bool,
    /// The session moving away, or the one being made here.
    #[serde(default)]
    pub(crate) session: String,
    /// The project's repository, where the ref is.
    #[serde(default)]
    pub(crate) repo: String,
    /// The snapshot (from): the worktree's HEAD, its index and files.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) head: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) index: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) tree: String,
    /// (to) The session was made here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) made: bool,
    #[serde(default)]
    pub(crate) at: GoTime,
}

/// `continues`: the moves under way here, kept in the store too.
#[derive(Default)]
pub(crate) struct Continues {
    loaded: bool,
    recs: HashMap<String, ContinueRec>,
}

/// `kContinues`.
const K_CONTINUES: &str = "continues";

/// `badContinueID`.
fn bad_continue_id(id: &str) -> Result<()> {
    if CONTINUE_ID.is_match(id) {
        return Ok(());
    }
    Err(cerr(ErrorCode::InvalidArgument, format!("bad continue id {}", aide_base::goquote::quote(id))))
}

fn q(s: &str) -> String {
    aide_base::goquote::quote(s)
}

fn session_reason(code: ErrorCode, key: &str, msg: String, id: &str) -> Error {
    reason(code, key, msg, &[("session", id)])
}

/// `idleForContinue`: no turn runs, starts or waits to (l.mu held).
fn idle_for_continue(st: &LiveState) -> bool {
    let s = st.row.status;
    (s == SessionStatus::SESSION_STATUS_IDLE || s == SessionStatus::SESSION_STATUS_CRASHED)
        && !st.warming
        && st.rollback.is_none()
        && st.follow_ups.is_empty()
        && st.retry_timer.is_none()
}

/// What PrepareContinue and ReceiveContinue undo when they end short of
/// done, however they end (an answer gone away included).
struct Undo<F: FnOnce() + Send + 'static>(Option<F>);

impl<F: FnOnce() + Send + 'static> Undo<F> {
    fn done(&mut self) {
        self.0 = None;
    }
}

impl<F: FnOnce() + Send + 'static> Drop for Undo<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

impl Sessions {
    fn cont_state(&self) -> Option<Arc<crate::Machine>> {
        self.machine()
    }

    /// `contLoad` (cont.mu held).
    fn cont_load(&self, c: &mut Continues) {
        if c.loaded {
            return;
        }
        c.loaded = true;
        c.recs = HashMap::new();
        if let Ok(Some(b)) = self.st.get(K_CONTINUES)
            && let Ok(m) = serde_json::from_slice::<Option<HashMap<String, ContinueRec>>>(&b)
        {
            c.recs = m.unwrap_or_default();
        }
    }

    /// `contSave` (cont.mu held).
    fn cont_save(&self, c: &Continues) {
        let b = serde_json::to_vec(&c.recs).unwrap_or_default();
        if let Err(e) = self.st.set(K_CONTINUES, &b) {
            self.warn("storing the moves to other machines", &[("err", go_text(&e))]);
        }
    }

    /// The moves, loaded, under their lock.
    fn with_conts<T>(&self, f: impl FnOnce(&mut Continues) -> T) -> T {
        let Some(n) = self.cont_state() else {
            return f(&mut Continues { loaded: true, ..Default::default() });
        };
        let mut c = n.m3_3.cont.lock().unwrap();
        self.cont_load(&mut c);
        f(&mut c)
    }

    /// `contGet`.
    pub(crate) fn cont_get(&self, id: &str) -> Option<ContinueRec> {
        self.with_conts(|c| c.recs.get(id).cloned())
    }

    /// `contPut`: r stored as the move id (None: it is forgotten).
    pub(crate) fn cont_put(&self, id: &str, r: Option<&ContinueRec>) {
        self.with_conts(|c| {
            match r {
                None => {
                    c.recs.remove(id);
                }
                Some(r) => {
                    let mut r = r.clone();
                    r.at = GoTime::now();
                    c.recs.insert(id.into(), r);
                }
            }
            self.cont_save(c);
        })
    }

    /// `contClaim`: r stored as the move id unless there is one by that
    /// id: then it is that one, and r is not stored.
    fn cont_claim(&self, id: &str, r: &ContinueRec) -> Option<ContinueRec> {
        self.with_conts(|c| {
            if let Some(had) = c.recs.get(id) {
                return Some(had.clone());
            }
            let mut r = r.clone();
            r.at = GoTime::now();
            c.recs.insert(id.into(), r);
            self.cont_save(c);
            None
        })
    }

    /// `contFile`.
    fn cont_file(&self, id: &str, ext: &str) -> String {
        aide_base::paths::join(&[&self.data_dir, "continue", &format!("{id}{ext}")])
    }

    // -----------------------------------------------------------------
    // The session's machine.

    /// `PrepareContinue`: whether session id can move to another machine
    /// (check_only), or it frozen, its turn ended (or interrupted), and its
    /// worktree snapshotted for ReadContinue.
    pub(crate) async fn prepare_continue(
        &self,
        p: &Principal,
        req: &mv1::PrepareContinueRequest,
    ) -> Result<mv1::PrepareContinueResponse> {
        let id = req.session_id.clone();
        let (l, r) = self.find(p, &id, true)?;
        if !req.check_only {
            bad_continue_id(&req.continue_id)?;
        }
        let Some(l) = l else {
            return Err(session_reason(
                ErrorCode::FailedPrecondition,
                "continue_archived",
                format!("session {id} is archived: unarchive it to move it"),
                &id,
            ));
        };
        if r.workspace == WsKind::WORKSPACE_IN_PLACE || self.ws_none() {
            return Err(session_reason(
                ErrorCode::FailedPrecondition,
                "continue_in_place",
                format!(
                    "session {id} works in place, in the project's own folder: it has no worktree of its own to move"
                ),
                &id,
            ));
        }
        let Some(proj) = self.st.project(&r.project_id).ok().flatten() else {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "project_gone",
                format!("project {} no longer exists", q(&r.project_id)),
                &[("project", &r.project_id)],
            ));
        };
        if r.worktree.is_empty() && r.branch.is_empty() {
            return Err(session_reason(
                ErrorCode::FailedPrecondition,
                "continue_not_started",
                format!("session {id} has not started yet: nothing to move"),
                &id,
            ));
        }
        let ctx = Ctx::none();
        let mut res = mv1::PrepareContinueResponse {
            agent: r.agent.clone(),
            project: MessageField::some(project_identity(&ctx, &proj.path).await),
            ..Default::default()
        };
        if req.check_only {
            self.continue_refusal(&ctx, &proj.path, &r, "").await?;
            res.busy = !idle_for_continue(&l.mu.lock().unwrap());
            let head = self.continue_head(&ctx, &proj.path, &r).await.unwrap_or_default();
            res.commits = recent_commits(&ctx, &proj.path, &head, &r.base_commit).await;
            return Ok(res);
        }
        let cid = req.continue_id.clone();
        {
            let mut st = l.mu.lock().unwrap();
            if !st.continuing.is_empty() && st.continuing != cid {
                return Err(session_reason(
                    ErrorCode::FailedPrecondition,
                    "continue_under_way",
                    format!("session {id} is already moving to another machine"),
                    &id,
                ));
            }
            st.continuing = cid.clone();
        }
        self.cont_put(
            &cid,
            Some(&ContinueRec { from: true, session: id.clone(), repo: proj.path.clone(), ..Default::default() }),
        );
        let me = self.arc();
        let undo_cid = cid.clone();
        let mut undo = Undo(Some(move || {
            if let Some(s) = me {
                go(async move { s.abort_from(&undo_cid).await });
            }
        }));
        if let Err(e) = self.settle_for_continue(&l, req.interrupt, "owner: moving to another machine").await {
            undo.done();
            self.abort_from(&cid).await;
            return Err(e);
        }
        let r = clone_row(&l.mu.lock().unwrap().row);
        // Refused: unfrozen before the refusal is answered (the guard is for
        // a call given up on mid-way).
        let (head, index, tree) = match self.continue_snapshot(&ctx, &proj.path, &r, &cid).await {
            Ok(v) => v,
            Err(e) => {
                undo.done();
                self.abort_from(&cid).await;
                return Err(e);
            }
        };
        self.cont_put(
            &cid,
            Some(&ContinueRec {
                from: true,
                session: id.clone(),
                repo: proj.path.clone(),
                head: head.clone(),
                index,
                tree,
                ..Default::default()
            }),
        );
        res.commits = recent_commits(&ctx, &proj.path, &head, &r.base_commit).await;
        undo.done();
        self.audit_log(AuditRecord {
            kind: "session.continue".into(),
            subject: p.id(),
            session: id,
            action: "prepare".into(),
            decision: "allow".into(),
            detail: format!("continue={cid}"),
            ..Default::default()
        });
        Ok(res)
    }

    /// `settleForContinue`: waits until the session's turn has ended,
    /// interrupting it when interrupt, for the reason by; no longer than the
    /// caller does.
    async fn settle_for_continue(&self, l: &Arc<Live>, interrupt: bool, by: &str) -> Result<()> {
        let mut asked: Option<std::time::Instant> = None;
        loop {
            if idle_for_continue(&l.mu.lock().unwrap()) {
                return Ok(());
            }
            if interrupt && asked.is_none_or(|a| a.elapsed() > Duration::from_secs(2)) {
                self.interrupt(l, by);
                asked = Some(std::time::Instant::now());
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = crate::call::caller_gone() => return Err(crate::plain("context canceled")),
            }
        }
    }

    /// `continueHead`: the commit the session's worktree is at: its HEAD,
    /// else (no worktree any more) its branch.
    async fn continue_head(&self, ctx: &Ctx, repo: &str, r: &SessionRow) -> Result<String> {
        if self.ws_exists(&r.id) {
            let out = git(ctx, &self.ws_path(&r.id), &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
            return Ok(out.trim().to_string());
        }
        let b = session_branch(ctx, repo, &r.id).await;
        Ok(resolve_ref(ctx, repo, &format!("refs/heads/{b}")).await?)
    }

    /// `continueRefusal`: why the session's worktree can't move as it is:
    /// git in the middle of a merge or rebase, unresolved conflicts,
    /// changed submodules or Git LFS files (whose contents a bundle does
    /// not carry). tree, when set, is the snapshot's.
    async fn continue_refusal(&self, ctx: &Ctx, repo: &str, r: &SessionRow, tree: &str) -> Result<()> {
        let wt = self.ws_path(&r.id);
        let exists = self.ws_exists(&r.id);
        if exists {
            for f in ["MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
                if let Ok(p) = git(ctx, &wt, &["rev-parse", "--git-path", f]).await {
                    let mut p = p.trim().to_string();
                    if p.is_empty() {
                        continue;
                    }
                    if !std::path::Path::new(&p).is_absolute() {
                        p = aide_base::paths::join(&[&wt, &p]);
                    }
                    if std::fs::metadata(&p).is_ok() {
                        return Err(session_reason(
                            ErrorCode::FailedPrecondition,
                            "continue_conflict",
                            format!(
                                "session {}'s worktree is in the middle of a git merge, rebase or cherry-pick: finish or abort it first",
                                r.id
                            ),
                            &r.id,
                        ));
                    }
                }
            }
            if let Ok(out) = git(ctx, &wt, &["ls-files", "-u"]).await
                && !out.trim().is_empty()
            {
                return Err(session_reason(
                    ErrorCode::FailedPrecondition,
                    "continue_conflict",
                    format!("session {}'s worktree has unresolved conflicts: resolve them first", r.id),
                    &r.id,
                ));
            }
        }
        let tree = if tree.is_empty() { self.continue_head(ctx, repo, r).await? } else { tree.to_string() };
        let base = &r.base_commit;
        if base.is_empty() || !is_commit(ctx, repo, base).await {
            return Ok(());
        }
        let out = git(ctx, repo, &["diff", "--raw", "-z", "--no-renames", "--no-ext-diff", base, &tree]).await?;
        let f: Vec<&str> = out.split('\0').collect();
        let mut paths = Vec::new();
        let mut i = 0;
        while i + 1 < f.len() {
            let meta: Vec<&str> = f[i].split_whitespace().collect();
            let path = f[i + 1];
            if meta.len() >= 2 && (meta[0] == ":160000" || meta[1] == "160000") {
                return Err(session_reason(
                    ErrorCode::FailedPrecondition,
                    "continue_submodule",
                    format!("session {} changed submodule {path}: a submodule's changes can't move with it", r.id),
                    &r.id,
                ));
            }
            paths.push(path);
            i += 2;
        }
        for chunk in paths.chunks(200) {
            let mut args = vec!["check-attr", "-z", "filter", "--source", &tree, "--"];
            args.extend_from_slice(chunk);
            let out = match git(ctx, repo, &args).await {
                Ok(o) => o,
                Err(_) => {
                    // git before 2.40 has no --source: the attributes as
                    // checked out.
                    let mut args = vec!["check-attr", "-z", "filter", "--"];
                    args.extend_from_slice(chunk);
                    git(ctx, if exists { &wt } else { repo }, &args).await?
                }
            };
            let a: Vec<&str> = out.split('\0').collect();
            let mut i = 0;
            while i + 2 < a.len() {
                if a[i + 2] == "lfs" {
                    return Err(session_reason(
                        ErrorCode::FailedPrecondition,
                        "continue_lfs",
                        format!("session {} changed {}, a Git LFS file: its contents can't move with it", r.id, a[i]),
                        &r.id,
                    ));
                }
                i += 3;
            }
        }
        Ok(())
    }

    /// `continueSnapshot`: the session's worktree committed as it stands,
    /// the worktree and its index untouched: its index (staged changes) as
    /// a commit on HEAD, and its files (unstaged changes and untracked
    /// files, ignored ones not) on that, held by CONTINUE_REF_PREFIX+cid. A
    /// session without a worktree any more is its branch.
    async fn continue_snapshot(
        &self,
        ctx: &Ctx,
        repo: &str,
        r: &SessionRow,
        cid: &str,
    ) -> Result<(String, String, String)> {
        let head = self
            .continue_head(ctx, repo, r)
            .await
            .map_err(|e| plain(format!("the session's commit: {}", go_text(&e))))?;
        let (mut index, mut tree) = (head.clone(), head.clone());
        if self.ws_exists(&r.id) {
            let wt = self.ws_path(&r.id);
            let idx = index_file(ctx, &wt).await?;
            std::fs::create_dir_all(aide_base::paths::join(&[&self.data_dir, "continue"])).map_err(plain)?;
            // A shadow index: a copy of the real one, which stays as it is.
            let shadow = self.cont_file(cid, ".index");
            struct Rm(String);
            impl Drop for Rm {
                fn drop(&mut self) {
                    let _ = std::fs::remove_file(&self.0);
                }
            }
            let _rm = Rm(shadow.clone());
            let write_tree = async |add: bool| -> Result<String> {
                let _ = std::fs::remove_file(&shadow);
                copy_index(&idx, &shadow).map_err(plain)?;
                let ctx = ctx.with_env(&[format!("GIT_INDEX_FILE={shadow}")]).timeout(Duration::from_secs(120));
                if add {
                    git(&ctx, &wt, &["add", "-A"]).await?;
                }
                Ok(git(&ctx, &wt, &["write-tree"]).await?.trim().to_string())
            };
            let staged = write_tree(false).await.map_err(|e| {
                session_reason(
                    ErrorCode::FailedPrecondition,
                    "continue_conflict",
                    format!("session {}'s staged changes can't be read: {}", r.id, go_text(&e)),
                    &r.id,
                )
            })?;
            let files = write_tree(true).await.map_err(|e| plain(format!("the worktree's files: {}", go_text(&e))))?;
            let commit = async |tree: &str, parent: &str, what: &str| -> Result<String> {
                let msg = format!("aide {} continue {cid}: {what}", r.id);
                let c = git(
                    ctx,
                    &wt,
                    &[
                        "-c",
                        "user.name=Aide",
                        "-c",
                        "user.email=aide@localhost",
                        "commit-tree",
                        tree,
                        "-p",
                        parent,
                        "-m",
                        &msg,
                    ],
                )
                .await?;
                Ok(c.trim().to_string())
            };
            index = commit(&staged, &head, "index").await?;
            tree = commit(&files, &index, "worktree").await?;
        }
        for t in [&index, &tree] {
            self.continue_refusal(ctx, repo, r, t).await?;
        }
        git(ctx, repo, &["update-ref", &format!("{CONTINUE_REF_PREFIX}{cid}"), &tree]).await?;
        Ok((head, index, tree))
    }

    /// `ReadContinue`: the move's snapshot sent as a git bundle without the
    /// commits the other machine has, then the session's events.
    pub(crate) async fn read_continue(
        &self,
        req: &mv1::ReadContinueBundleRequest,
        tx: &crate::services_m15::Sender<mv1::ContinueChunk>,
    ) -> Result<()> {
        let cid = req.continue_id.clone();
        bad_continue_id(&cid)?;
        let Some(rec) = self.cont_get(&cid).filter(|r| r.from && !r.tree.is_empty()) else {
            return Err(reason(ErrorCode::NotFound, "continue_unknown", format!("no move {cid} under way here"), &[]));
        };
        let Some(l) = self.live(&rec.session) else {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "continue_unknown",
                format!("session {} is no longer here", rec.session),
                &[],
            ));
        };
        let (r, frozen) = {
            let st = l.mu.lock().unwrap();
            (clone_row(&st.row), st.continuing == cid)
        };
        if !frozen {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "continue_unknown",
                format!("the move of session {} was undone", rec.session),
                &[],
            ));
        }
        self.cont_put(&cid, Some(&rec)); // still moving
        let file = self.cont_file(&cid, ".bundle");
        let part = format!("{file}.part");
        std::fs::create_dir_all(aide_base::paths::join(&[&self.data_dir, "continue"])).map_err(plain)?;
        let rf = format!("{CONTINUE_REF_PREFIX}{cid}");
        let have: Vec<String> =
            req.have.iter().filter(|h| h.len() >= 40 && !h.starts_with('-')).map(|h| format!("^{h}")).collect();
        let mut args = vec!["bundle", "create", "-q", &part, &rf];
        args.extend(have.iter().map(String::as_str));
        if let Err(e) = git_unlimited(&Ctx::none(), &rec.repo, &args).await {
            let _ = std::fs::remove_file(&part);
            return Err(plain(format!("making the bundle: {}", e.text)));
        }
        std::fs::rename(&part, &file).map_err(plain)?;
        let mut f = std::fs::File::open(&file).map_err(plain)?;
        let mut h = sha2::Sha256::new();
        let size = std::io::copy(&mut f, &mut h).map_err(plain)?;
        if size > CONTINUE_MAX_BUNDLE {
            return Err(session_reason(
                ErrorCode::FailedPrecondition,
                "continue_too_big",
                format!(
                    "session {}'s snapshot is {} MiB, more than the {} MiB a move carries",
                    r.id,
                    size >> 20,
                    CONTINUE_MAX_BUNDLE >> 20
                ),
                &r.id,
            ));
        }
        let max_seq = self.st.max_seq(&r.id)?;
        let count = self.st.count_events(&r.id, max_seq)?;
        let mut hdr = mv1::ContinueHeader {
            continue_id: cid.clone(),
            session: MessageField::some(self.to_proto(&r)),
            from_machine_id: self.machine_id.clone(),
            from_worktree: r.worktree.clone(),
            bundle_size: size,
            bundle_sha256: crate::checkpoints::hex(&h.finalize()),
            r#ref: rf,
            head: rec.head.clone(),
            index: rec.index.clone(),
            worktree: rec.tree.clone(),
            base: r.base_commit.clone(),
            events: count,
            question_timeout: r.question_timeout as i32,
            ..Default::default()
        };
        for t in 1..=r.progress.turn_count {
            let c = self.st.turn_commit(&r.id, t).unwrap_or_default();
            if !c.is_empty() {
                hdr.turns.push(mv1::ContinueTurn { turn: t, commit: c, ..Default::default() });
            }
        }
        tx.send(mv1::ContinueChunk { kind: Some(ChunkKind::Header(Box::new(hdr))), ..Default::default() }).await?;
        f.seek(std::io::SeekFrom::Start(0)).map_err(plain)?;
        loop {
            let mut buf = vec![0u8; CONTINUE_CHUNK];
            let mut n = 0;
            while n < buf.len() {
                match f.read(&mut buf[n..]) {
                    Ok(0) => break,
                    Ok(k) => n += k,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(plain(e)),
                }
            }
            if n > 0 {
                buf.truncate(n);
                tx.send(mv1::ContinueChunk { kind: Some(ChunkKind::Bundle(buf)), ..Default::default() }).await?;
            }
            if n < CONTINUE_CHUNK {
                break;
            }
        }
        let mut after = 0;
        while after < max_seq {
            let evs = self.st.events(&r.id, after, 500)?;
            let Some(last) = evs.last().map(|e| e.seq) else { break };
            let mut batch = mv1::ContinueEvents::default();
            let mut size = 0usize;
            for e in evs {
                if e.seq > max_seq {
                    break;
                }
                after = e.seq;
                size += e.encoded_len() as usize;
                batch.events.push(e);
                if size > 1 << 20 {
                    let b = std::mem::take(&mut batch);
                    tx.send(mv1::ContinueChunk { kind: Some(ChunkKind::Events(Box::new(b))), ..Default::default() })
                        .await?;
                    size = 0;
                }
            }
            if !batch.events.is_empty() {
                tx.send(mv1::ContinueChunk { kind: Some(ChunkKind::Events(Box::new(batch))), ..Default::default() })
                    .await?;
            }
            if last > max_seq {
                break;
            }
        }
        self.cont_put(&cid, Some(&rec));
        Ok(())
    }

    /// `FinishContinue`: the session that went on on another machine as to
    /// archived, saying so. Asked again, it does nothing more.
    pub(crate) async fn finish_continue(&self, p: &Principal, req: &mv1::FinishContinueRequest) -> Result<Session> {
        let (cid, id) = (req.continue_id.clone(), req.session_id.clone());
        bad_continue_id(&cid)?;
        if let Some(rec) = self.cont_get(&cid)
            && rec.from
            && rec.session != id
        {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("move {cid} is of session {}, not {id}", rec.session),
            ));
        }
        let (l, r) = self.find(p, &id, false)?;
        let mut meta = self.meta_of_row(&r);
        meta.continued_to_session_id = req.to_session_id.clone();
        meta.continued_to_machine_id = req.to_machine_id.clone();
        let mut dropped = Vec::new();
        if let Some(l) = &l {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(&id);
                st.row.meta_loaded = true;
            }
            st.row.meta.continued_to_session_id = req.to_session_id.clone();
            st.row.meta.continued_to_machine_id = req.to_machine_id.clone();
            self.save_session_meta(&id, &st.row.meta);
            st.continuing.clear();
            // What other agents asked of it goes nowhere now: it went on
            // elsewhere.
            dropped = std::mem::take(&mut st.asked);
            self.save_asked(&mut st, &id);
        } else {
            self.save_session_meta(&id, &meta);
        }
        self.drop_queued_messages(&id, &dropped);
        let out = if l.is_some() {
            self.archive(p, &id).await?
        } else {
            let mut r = r;
            r.meta = meta;
            r.meta_loaded = true;
            self.changed(&id);
            self.to_proto(&r)
        };
        self.drop_continue(&cid).await;
        self.audit_log(AuditRecord {
            kind: "session.continue".into(),
            subject: p.id(),
            session: id,
            action: "finish".into(),
            decision: "allow".into(),
            detail: format!("continue={cid} to={} machine={}", req.to_session_id, req.to_machine_id),
            ..Default::default()
        });
        Ok(out)
    }

    /// `AbortContinue`: the move cid undone here: the session moving away
    /// takes turns again; one not made here yet is not made. The session
    /// made here, when it was.
    pub(crate) async fn abort_continue(&self, cid: &str) -> Result<String> {
        bad_continue_id(cid)?;
        if let Some(rec) = self.cont_get(cid)
            && !rec.from
        {
            // Not made yet: ReceiveContinue undoes its own when its stream
            // ends.
            return Ok(if rec.made { rec.session } else { String::new() });
        }
        self.abort_from(cid).await;
        Ok(String::new())
    }

    /// `abortFrom`: the session moving away as cid unfrozen, its snapshot
    /// dropped.
    pub(crate) async fn abort_from(&self, cid: &str) {
        let ls: Vec<Arc<Live>> = self.mu.lock().unwrap().values().cloned().collect();
        for l in ls {
            let was = {
                let mut st = l.mu.lock().unwrap();
                let was = st.continuing == cid;
                if was {
                    st.continuing.clear();
                }
                was
            };
            if was {
                self.info("move to another machine undone", &[("session", l.id.clone()), ("continue", cid.into())]);
                if let Some(me) = self.arc() {
                    go(async move { me.start_asked(&l).await });
                }
            }
        }
        self.drop_continue(cid).await;
    }

    /// `dropContinue`: the move cid forgotten here: its ref, bundle and
    /// record.
    async fn drop_continue(&self, cid: &str) {
        if let Some(rec) = self.cont_get(cid)
            && !rec.repo.is_empty()
        {
            let _ = git(&Ctx::none(), &rec.repo, &["update-ref", "-d", &format!("{CONTINUE_REF_PREFIX}{cid}")]).await;
        }
        for ext in [".bundle", ".bundle.part", ".index"] {
            let _ = std::fs::remove_file(self.cont_file(cid, ext));
        }
        self.cont_put(cid, None);
    }

    /// `sweepContinues`: the moves that stopped moving undone (the owner's
    /// device went away mid-way, or this machine restarted: nothing is
    /// frozen then), and the sessions it took forgotten after a while.
    pub(crate) async fn sweep_continues(&self, now: SystemTime) {
        let old: Vec<(String, ContinueRec)> = self.with_conts(|c| {
            c.recs
                .iter()
                .filter(|(_, r)| {
                    let limit = if r.made { CONTINUE_KEPT } else { CONTINUE_IDLE };
                    r.at.0.is_none_or(|at| now.duration_since(at).unwrap_or_default() > limit)
                })
                .map(|(id, r)| (id.clone(), r.clone()))
                .collect()
        });
        for (id, rec) in old {
            if rec.from {
                self.abort_from(&id).await;
            } else if !rec.made {
                self.undo_receive(&id, &rec).await;
            } else {
                self.cont_put(&id, None);
            }
        }
    }

    /// `RecoverContinues`, as aided starts: the moves a restart cut short
    /// undone: nothing is frozen any more, and a session half made here is
    /// removed (one made all the way, its record not updated yet, is
    /// kept).
    pub(crate) async fn recover_continues(&self) {
        let recs: Vec<(String, ContinueRec)> =
            self.with_conts(|c| c.recs.iter().map(|(id, r)| (id.clone(), r.clone())).collect());
        let ctx = Ctx::none();
        for (id, mut r) in recs {
            if r.from {
                self.drop_continue(&id).await;
            } else if r.made {
            } else if !r.session.is_empty() && self.st.session(&r.session).ok().flatten().is_some() {
                r.made = true;
                self.cont_put(&id, Some(&r));
                let _ = git(&ctx, &r.repo, &["update-ref", "-d", &format!("{CONTINUE_REF_PREFIX}{id}")]).await;
                let _ = std::fs::remove_file(self.cont_file(&id, ".bundle"));
            } else {
                self.undo_receive(&id, &r).await;
            }
        }
    }

    // -----------------------------------------------------------------
    // The machine it moves to.

    /// `CheckContinue`: the project here that is the same as req's (by its
    /// origin, else a root commit), and which of req's commits are here;
    /// refused when there is none, or the agent can't run here.
    pub(crate) async fn check_continue(&self, req: &mv1::CheckContinueRequest) -> Result<mv1::CheckContinueResponse> {
        let want = req.project.as_option().cloned().unwrap_or_default();
        let proj = self.same_project(&want).await?;
        self.agent_for_continue(&req.agent, &proj).await?;
        let mut res = mv1::CheckContinueResponse { project_id: proj.id.clone(), ..Default::default() };
        let ctx = Ctx::none();
        for chunk in req.commits.chunks(256) {
            let mut args = vec!["rev-list", "--no-walk", "--ignore-missing"];
            args.extend(chunk.iter().filter(|c| c.len() >= 40 && !c.starts_with('-')).map(String::as_str));
            if let Ok(out) = git(&ctx, &proj.path, &args).await {
                res.have.extend(out.split_whitespace().map(String::from));
            }
        }
        Ok(res)
    }

    /// `sameProject`.
    async fn same_project(&self, want: &mv1::ContinueProject) -> Result<Project> {
        let ctx = Ctx::none();
        let mut by_root = None;
        for p in self.st.projects()? {
            if p.in_place() || p.id == crate::projectname::AIDE_BRIDGE_PROJECT {
                continue;
            }
            let id = project_identity(&ctx, &p.path).await;
            if !want.origin.is_empty() && id.origin == want.origin {
                return Ok(p);
            }
            if by_root.is_none() && id.roots.iter().any(|r| want.roots.contains(r)) {
                by_root = Some(p);
            }
        }
        by_root.ok_or_else(|| {
            reason(
                ErrorCode::FailedPrecondition,
                "continue_no_project",
                "this machine has no project of the same repository (with a worktree of its own): add one here first",
                &[],
            )
        })
    }

    /// `agentForContinue`.
    async fn agent_for_continue(&self, agent: &str, proj: &Project) -> Result<()> {
        let no_agent =
            |msg: String| reason(ErrorCode::FailedPrecondition, "continue_no_agent", msg, &[("agent", agent)]);
        let Some(n) = self.machine() else { return Err(plain("the machine is closed")) };
        if n.provider(agent).is_none() {
            return Err(no_agent(format!("{agent} is not on this machine")));
        }
        let info = n.provider_info(agent).await;
        if !info.available {
            return Err(no_agent(unavailable(agent, &info)));
        }
        if !proj.allows_agent(agent) {
            return Err(no_agent(format!("project {} here is not set up for {agent}", q(&proj.id))));
        }
        Ok(())
    }

    /// `ReceiveContinue`: a session another machine sends (header, bundle,
    /// events, to the stream's end) made here: the snapshot checked and
    /// fetched, a worktree of its own with the files and index the
    /// snapshot holds, the events as they were, and its next turn's agent
    /// told what came before (continue_notice). Anything short of that
    /// leaves nothing behind.
    pub(crate) async fn receive_continue(
        &self,
        p: &Principal,
        mut reqs: futures_util::stream::BoxStream<'_, Result<mv1::ContinueChunk>>,
    ) -> Result<Session> {
        let mut next = async || -> Option<Result<mv1::ContinueChunk>> { reqs.next().await };
        let first = match next().await {
            Some(r) => r?,
            None => return Err(cerr(ErrorCode::InvalidArgument, "the header comes first")),
        };
        let Some(ChunkKind::Header(h)) = first.kind else {
            return Err(cerr(ErrorCode::InvalidArgument, "the header comes first"));
        };
        let h = *h;
        let cid = h.continue_id.clone();
        bad_continue_id(&cid)?;
        let again = |rec: ContinueRec| -> Result<Session> {
            if !rec.from && rec.made {
                // Asked again: made already.
                return self.get(p, &rec.session);
            }
            Err(reason(
                ErrorCode::FailedPrecondition,
                "continue_under_way",
                format!("move {cid} is under way here already"),
                &[],
            ))
        };
        if let Some(rec) = self.cont_get(&cid) {
            return again(rec);
        }
        let Some(src) = h.session.as_option().cloned() else {
            return Err(cerr(ErrorCode::InvalidArgument, "an incomplete header"));
        };
        if h.bundle_size == 0 || h.head.len() < 40 || h.index.len() < 40 || h.worktree.len() < 40 {
            return Err(cerr(ErrorCode::InvalidArgument, "an incomplete header"));
        }
        if h.bundle_size > CONTINUE_MAX_BUNDLE {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "continue_too_big",
                format!("the snapshot is {} MiB, more than {} MiB", h.bundle_size >> 20, CONTINUE_MAX_BUNDLE >> 20),
                &[],
            ));
        }
        if self.machine().is_some_and(|n| n.is_paused()) {
            return Err(reason(ErrorCode::Unavailable, "machine_paused", "this machine is paused by its owner", &[]));
        }
        let proj = self.st.project(&h.project_id)?.filter(|p| !p.in_place()).ok_or_else(|| {
            reason(
                ErrorCode::FailedPrecondition,
                "continue_no_project",
                format!("project {} is not here, with a worktree of its own", q(&h.project_id)),
                &[],
            )
        })?;
        self.agent_for_continue(&src.agent, &proj).await?;
        let short_id = self.machine_id.strip_prefix("m_").unwrap_or(&self.machine_id);
        let id = format!("s_{}_{}", &short_id[..short_id.len().min(8)], crate::sessions::new_ulid());
        let mut rec = ContinueRec { session: id.clone(), repo: proj.path.clone(), ..Default::default() };
        // Looked for and kept at once (工单 #297 #22): the same move asked
        // twice at a time (a client's retry) makes one session.
        if let Some(had) = self.cont_claim(&cid, &rec) {
            return again(had);
        }
        let me = self.arc();
        let (undo_cid, undo_rec) = (cid.clone(), rec.clone());
        let mut undo = Undo(Some(move || {
            if let Some(s) = me {
                go(async move { s.undo_receive(&undo_cid, &undo_rec).await });
            }
        }));
        let ctx = Ctx::none();

        // The bundle, checked as it comes.
        std::fs::create_dir_all(aide_base::paths::join(&[&self.data_dir, "continue"])).map_err(plain)?;
        let file = self.cont_file(&cid, ".bundle");
        let mut f = std::fs::File::create(&file).map_err(plain)?;
        let mut sum = sha2::Sha256::new();
        let (mut got, mut events, mut last_seq) = (0u64, 0u64, 0u64);
        loop {
            let c = match next().await {
                None => break,
                Some(c) => c?,
            };
            match c.kind {
                Some(ChunkKind::Bundle(b)) => {
                    if events > 0 {
                        return Err(cerr(ErrorCode::InvalidArgument, "the bundle comes before the events"));
                    }
                    got += b.len() as u64;
                    if got > h.bundle_size {
                        return Err(reason(
                            ErrorCode::DataLoss,
                            "continue_corrupt",
                            "the snapshot came longer than said",
                            &[],
                        ));
                    }
                    sum.update(&b);
                    std::io::Write::write_all(&mut f, &b).map_err(plain)?;
                }
                Some(ChunkKind::Events(evs)) => {
                    for e in &evs.events {
                        if e.seq <= last_seq {
                            return Err(cerr(ErrorCode::InvalidArgument, "events out of order"));
                        }
                        last_seq = e.seq;
                    }
                    events += evs.events.len() as u64;
                    self.st.import_events(&id, &evs.events)?;
                }
                _ => return Err(cerr(ErrorCode::InvalidArgument, "a second header")),
            }
            self.cont_put(&cid, Some(&rec)); // still moving
        }
        drop(f);
        if got != h.bundle_size || crate::checkpoints::hex(&sum.finalize()) != h.bundle_sha256.to_lowercase() {
            return Err(reason(
                ErrorCode::DataLoss,
                "continue_corrupt",
                format!(
                    "the snapshot came damaged ({got} of {} bytes, or not the SHA-256 it was sent with): nothing was made, try again",
                    h.bundle_size
                ),
                &[],
            ));
        }
        if events != h.events {
            return Err(reason(
                ErrorCode::DataLoss,
                "continue_corrupt",
                format!("{events} of the session's {} events came: nothing was made, try again", h.events),
                &[],
            ));
        }
        if let Err(e) = git_unlimited(&ctx, &proj.path, &["bundle", "verify", "-q", &file]).await {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "continue_corrupt",
                format!("the snapshot does not fit project {}'s repository here: {}", q(&proj.id), e.text),
                &[],
            ));
        }
        let refspec = format!("{}:{CONTINUE_REF_PREFIX}{cid}", h.r#ref);
        if let Err(e) =
            git_unlimited(&ctx, &proj.path, &["fetch", "-q", "--no-tags", "--no-write-fetch-head", &file, &refspec])
                .await
        {
            return Err(plain(format!("fetching the snapshot: {}", e.text)));
        }
        for c in [&h.head, &h.index, &h.worktree] {
            if !is_commit(&ctx, &proj.path, c).await {
                return Err(reason(
                    ErrorCode::DataLoss,
                    "continue_corrupt",
                    format!("the snapshot lacks its commit {}", short(c)),
                    &[],
                ));
            }
        }

        // Its worktree: HEAD as there, the files and the index as they were.
        let ws = self.ws();
        let (_, branch) = ws
            .create(&ctx, &proj.path, &h.head, &id)
            .await
            .map_err(|e| plain(format!("its worktree: {}", go_text(&Error::from(e)))))?;
        let wt = ws.path(&id);
        if let Err(e) = git_unlimited(&ctx, &wt, &["read-tree", "-u", "--reset", &h.worktree]).await {
            return Err(plain(format!("its files: {}", e.text)));
        }
        if let Err(e) = git(&ctx, &wt, &["read-tree", &h.index]).await {
            return Err(plain(format!("its staged changes: {}", e.text)));
        }
        if let Err(e) = ws.copy_included(&ctx, &proj.path, &id).await {
            self.warn("copying .worktreeinclude files", &[("session", id.clone()), ("err", go_text(&e))]);
        }
        if let Err(e) = ws.copy_antigravity_ignore(&ctx, &proj.path, &id).await {
            self.warn("copying .antigravityignore", &[("session", id.clone()), ("err", go_text(&e))]);
        }
        for t in &h.turns {
            if t.commit.len() >= 40 && is_commit(&ctx, &proj.path, &t.commit).await {
                self.st.put_turn(&id, t.turn, &t.commit)?;
                if let Err(e) = ws.write_checkpoint(&ctx, &proj.path, &id, t.turn, &t.commit).await {
                    self.warn(
                        "checkpoint of a moved turn",
                        &[("session", id.clone()), ("turn", t.turn.to_string()), ("err", go_text(&e))],
                    );
                }
            }
        }

        // The session.
        let evs = self.all_events(&id)?;
        let src_prog = src.progress.as_option().cloned().unwrap_or_default();
        let turns = src_prog.turn_count;
        let mut base = h.base.clone();
        if base.len() < 40 || !is_commit(&ctx, &proj.path, &base).await {
            base = h.head.clone();
        }
        let now = SystemTime::now();
        let prog = SessionProgress {
            phase: "idle".into(),
            current_tool: String::new(),
            pending_question: MessageField::none(),
            turn_started_at: MessageField::none(),
            ..src_prog
        };
        let target_agent =
            if h.target_agent.trim().is_empty() { src.agent.clone() } else { h.target_agent.trim().to_string() };
        let mut target_model =
            if h.target_model.trim().is_empty() { src.model.clone() } else { h.target_model.trim().to_string() };
        if target_agent != src.agent && h.target_model.trim().is_empty() {
            target_model.clear();
        }
        let mut meta = SessionMeta {
            acp_auto_allow: src.acp_auto_allow.clone(),
            continued_from_session_id: src.session_id.clone(),
            continued_from_machine_id: h.from_machine_id.clone(),
            ..Default::default()
        };
        if target_agent != src.agent {
            meta.handed_off_from_session_id = src.session_id.clone();
            meta.handed_off_from_agent = src.agent.clone();
        }
        let r = SessionRow {
            id: id.clone(),
            project_id: proj.id.clone(),
            agent: target_agent.clone(),
            status: SessionStatus::SESSION_STATUS_IDLE.into(),
            created_by: p.id(),
            model: target_model,
            effort: src.effort.clone(),
            mode: src.mode.clone(),
            base_commit: base,
            branch,
            worktree: wt,
            workspace: WsKind::WORKSPACE_WORKTREE.into(),
            question_timeout: i64::from(h.question_timeout),
            progress: prog,
            result: src.result.clone(),
            title: src.title.clone(),
            created_at: now,
            updated_at: now,
            meta_loaded: true,
            meta: meta.clone(),
            account: self.active_account(&target_agent),
            ..Default::default()
        };
        let notice = match h.handoff.as_option() {
            Some(hs) => crate::handoff::format_handoff_prompt(&src.title, &src.agent, &target_agent, hs) + "\n\n",
            None => continue_notice(&h, turns, &evs),
        };
        let status = r.status;
        let mut st = LiveState::new(r);
        st.seq = last_seq;
        st.persisted_seq = last_seq;
        st.turn = turns;
        st.idle_since = now;
        st.last_user_at = now;
        st.rollback_notice = notice;
        st.repo = proj.path.clone();
        self.save_start_notes(&mut st, &id);
        let l = Arc::new(Live {
            id: id.clone(),
            steer_mu: tokio::sync::Mutex::new(()),
            emit_mu: Mutex::new(()),
            mu: Mutex::new(st),
        });
        self.save_session_meta(&id, &meta);
        self.count(status, 1);
        self.mu.lock().unwrap().insert(id.clone(), l.clone());
        let from = if h.from_machine_name.is_empty() { &h.from_machine_id } else { &h.from_machine_name };
        self.emit(
            &l,
            event(Kind::Status(Box::new(StatusChanged {
                status: SessionStatus::SESSION_STATUS_IDLE.into(),
                reason: format!("continued from {} on {from}", src.session_id),
                ..Default::default()
            }))),
        );
        if let Err(e) = self.sync(WriteOp::default()).await {
            self.mu.lock().unwrap().remove(&id);
            self.count(status, -1);
            return Err(e);
        }
        undo.done();
        rec.made = true;
        self.cont_put(&cid, Some(&rec));
        let _ = git(&ctx, &proj.path, &["update-ref", "-d", &format!("{CONTINUE_REF_PREFIX}{cid}")]).await;
        let _ = std::fs::remove_file(&file);
        self.audit_log(AuditRecord {
            kind: "session.continue".into(),
            subject: p.id(),
            session: id,
            action: format!("{} {}", src.agent, proj.id),
            decision: "allow".into(),
            detail: format!("continue={cid} from={} machine={}", src.session_id, h.from_machine_id),
            ..Default::default()
        });
        let st = l.mu.lock().unwrap();
        Ok(self.to_proto(&st.row))
    }

    /// `undoReceive`: what a move here cut short left removed: the
    /// session's events, worktree, branch, the snapshot's ref and bundle.
    pub(crate) async fn undo_receive(&self, cid: &str, rec: &ContinueRec) {
        let ctx = Ctx::none();
        if !rec.session.is_empty() {
            let id = rec.session.clone();
            if let Err(e) = self.st.drop_events(&id) {
                self.warn("dropping a half-moved session's events", &[("session", id.clone()), ("err", go_text(&e))]);
            }
            let (mk, nk) = (session_meta_key(&id), start_notes_key(&id));
            let _ = self.st.with_db(|c| {
                c.execute("DELETE FROM turns WHERE session_id=?", [&id])?;
                c.execute("DELETE FROM kv WHERE key IN (?,?)", [&mk, &nk])
            });
            if !rec.repo.is_empty() {
                let ws = self.ws();
                if ws.exists(&id)
                    && let Err(e) = ws.remove(&ctx, &rec.repo, &id).await
                {
                    self.warn(
                        "removing a half-moved session's worktree",
                        &[("session", id.clone()), ("err", go_text(&e))],
                    );
                }
                let _ = git(&ctx, &rec.repo, &["branch", "-q", "-D", &format!("{SESSION_BRANCH_PREFIX}{id}")]).await;
                let prefix = crate::checkpoints::checkpoint_session_prefix(&id);
                if let Ok(refs) = git(&ctx, &rec.repo, &["for-each-ref", "--format=%(refname)", &prefix]).await {
                    for rf in refs.split_whitespace() {
                        let _ = git(&ctx, &rec.repo, &["update-ref", "-d", rf]).await;
                    }
                }
            }
        }
        self.info("move from another machine undone", &[("continue", cid.into()), ("session", rec.session.clone())]);
        self.drop_continue(cid).await;
    }
}

/// `recentCommits`: the commits the other machine is asked whether it
/// has: head's latest, and base.
async fn recent_commits(ctx: &Ctx, repo: &str, head: &str, base: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !head.is_empty()
        && let Ok(s) = git(ctx, repo, &["rev-list", &format!("--max-count={CONTINUE_CANDIDATES}"), head]).await
    {
        out = s.split_whitespace().map(String::from).collect();
    }
    if base.len() >= 40 && !out.iter().any(|c| c == base) {
        out.push(base.into());
    }
    out
}

/// `projectIdentity`: how another machine tells repo's project is the
/// same.
pub(crate) async fn project_identity(ctx: &Ctx, repo: &str) -> mv1::ContinueProject {
    let mut p = mv1::ContinueProject::default();
    if let Ok(u) = git(ctx, repo, &["config", "--get", "remote.origin.url"]).await {
        p.origin = normalize_origin(&u);
    }
    if let Ok(roots) = git(ctx, repo, &["rev-list", "--max-parents=0", "HEAD"]).await {
        p.roots = roots.split_whitespace().map(String::from).collect();
    }
    p
}

/// `normalizeOrigin`: the addresses one repository is cloned from made
/// alike: https://host/owner/repo.git, git@host:owner/repo and
/// ssh://git@host:22/owner/repo are all host/owner/repo.
pub(crate) fn normalize_origin(u: &str) -> String {
    let mut u = u.trim().to_lowercase();
    if u.is_empty() {
        return String::new();
    }
    if let Some(i) = u.find("://") {
        let rest = &u[i + 3..];
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let mut host = host;
        if let Some(at) = host.rfind('@') {
            host = &host[at + 1..];
        }
        if let Some((h, _)) = host.split_once(':') {
            host = h;
        }
        u = format!("{host}/{path}");
    } else {
        let stop = format!("{u}:").find([':', '/']).unwrap_or(usize::MAX);
        if let Some(at) = u.find('@')
            && at < stop
        {
            u = u[at + 1..].to_string();
        }
        if let Some(c) = u.find(':')
            && u.find('/').is_none_or(|s| c < s)
        {
            u = format!("{}/{}", &u[..c], &u[c + 1..]);
        }
    }
    let u = u.trim_end_matches('/');
    let u = u.strip_suffix(".git").unwrap_or(u);
    u.trim_end_matches('/').to_string()
}

/// `continueNotice`: tells the agent of a session moved here, in its first
/// turn here, what the session did on the other machine, and what changed.
pub(crate) fn continue_notice(h: &mv1::ContinueHeader, turns: u32, evs: &[SessionEvent]) -> String {
    let from = if h.from_machine_name.is_empty() { &h.from_machine_id } else { &h.from_machine_name };
    let sid = h.session.as_option().map(|s| s.session_id.as_str()).unwrap_or_default();
    let mut body = format!(
        "[Aide] This session moved here from machine {} (Continue On): it goes on from session {sid} there, after its turn {turns}. \
Its conversation does not come along; a summary of it (structured turn summary):\n",
        q(from)
    );
    body.push_str(&crate::fork::turn_summary_lines(turns, evs));
    let max = crate::fork::MAX_FORK_HISTORY_BYTES - 4;
    if body.len() > max {
        body = crate::kickoff::truncate_lines_utf8(&body, max as isize) + "\n";
    }
    let to = if h.to_machine_name.is_empty() {
        "another machine".to_string()
    } else {
        format!("machine {}", q(&h.to_machine_name))
    };
    let where_ = if h.from_worktree.is_empty() { String::new() } else { format!(" (such as {})", h.from_worktree) };
    body + &format!(
        "The environment changed: you now run on {to}, in a new worktree holding the same files \
(its commits, staged and unstaged changes and untracked files; ignored files did not move). \
Paths on {}{where_} do not exist here, and processes, servers and ports started there did not come along. \
Go on with the request below.\n\n",
        q(from)
    )
}
