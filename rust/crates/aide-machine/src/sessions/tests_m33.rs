//! M3.3's tests on the session harness: fork_test, continue_test,
//! checkpoints_test, rollbackplan_test, inplacediff_test, diffbinary_test
//! and TestRollbackSnapshotReadErrors (rollback_test).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1::{
    ForkSessionRequest, PreviewRollbackRequest, RollbackFile, RollbackPreview, RollbackSessionRequest,
};

use super::*;
use crate::checkpoints::{
    CHECKPOINT_UNTRACKED_POLICY, CheckpointRetention, DEFAULT_CHECKPOINT_MAX_AGE_DAYS, DEFAULT_CHECKPOINT_MAX_COUNT,
    checkpoint_ref_name,
};
use crate::workspace::Ctx;
use crate::workspace::tests::git_out;

const RUNNING_S: SessionStatus = SessionStatus::SESSION_STATUS_RUNNING;

fn key(e: &Error) -> String {
    aide_peer::reason::of(e)
}

fn read_text(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p.as_ref())
        .unwrap_or_else(|e| panic!("{}: {e}", p.as_ref().display()))
        .replace("\r\n", "\n")
}

fn git_in(dir: &str, args: &[&str]) -> String {
    git_out(dir, args).trim().to_string()
}

impl Harness {
    fn project_path(&self, id: &str) -> String {
        self.n.st.project(id).unwrap().unwrap().path
    }

    /// `inPlaceProject`.
    fn in_place_project(&self, id: &str, dir: &str) {
        self.n
            .st
            .put_project(&Project {
                id: id.into(),
                path: dir.into(),
                workspace: aide_identity::pb::Workspace::WORKSPACE_IN_PLACE.into(),
                ..Default::default()
            })
            .unwrap();
    }

    /// `startIn`.
    async fn start_in(&self, project: &str, prompt: &str) -> String {
        let req = StartSessionRequest {
            project_id: project.into(),
            agent: "fake".into(),
            prompt: prompt.into(),
            ..Default::default()
        };
        self.s().start(&self.p, &req).await.unwrap().session_id
    }

    async fn fork(&self, p: &Principal, id: &str, turn: u32, prompt: &str) -> Result<Session> {
        let req = ForkSessionRequest { session_id: id.into(), turn, prompt: prompt.into(), ..Default::default() };
        self.s().fork(p, &req).await
    }

    async fn rollback_to(&self, id: &str, turn: u32) -> Result<Session> {
        let req = RollbackSessionRequest { session_id: id.into(), turn, ..Default::default() };
        self.s().rollback(&self.p, &req).await
    }

    /// The machine's audit log opened, as `Open` does (`open_for_test`
    /// keeps none).
    fn audit_on(&self) {
        self.n.audit.open(&self.n.cfg.data_dir.join("audit"), None).unwrap();
    }

    /// `auditOf`: the machine's audit records of kind.
    fn audit_of(&self, kind: &str) -> Vec<serde_json::Value> {
        let dir = self.n.cfg.data_dir.join("audit");
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if !e.file_name().to_string_lossy().ends_with(".jsonl") {
                continue;
            }
            for l in read_text(e.path()).lines() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(l)
                    && v["kind"] == kind
                {
                    out.push(v);
                }
            }
        }
        out
    }

    pub(super) fn user_texts(&self, id: &str) -> Vec<String> {
        self.events(id)
            .iter()
            .filter_map(|e| match &e.kind {
                Some(Kind::UserMessage(u)) => Some(u.text.clone()),
                _ => None,
            })
            .collect()
    }
}

/// TestForkFromAnEarlierTurn: forking at turn 1 of 3 starts a new session
/// of the caller's whose worktree is where turn 1 left the source, its
/// first turn a fresh agent conversation told so; the source is not
/// changed.
#[tokio::test]
async fn fork_from_an_earlier_turn() {
    let mut h = harness(Limits::default_limits());
    h.audit_on();
    let src = h.start("write a.txt one\nsay 1").await;
    h.wait(&src, IDLE).await;
    h.send(&src, "write b.txt two\nsay 2").await;
    h.wait(&src, IDLE).await;
    h.send(&src, "write a.txt changed\nwrite c.txt three\nsay 3").await;
    h.wait(&src, IDLE).await;
    let first = h.n.st.turn_commit(&src, 1).unwrap();
    assert!(!first.is_empty(), "turn 1's commit");
    let before = h.s().get(&h.p, &src).unwrap();

    let prompt = "write d.txt four\nsay forked";
    let req = ForkSessionRequest {
        session_id: src.clone(),
        turn: 1,
        prompt: prompt.into(),
        idempotency_key: "k1".into(),
        ..Default::default()
    };
    let fs = h.s().fork(&h.p, &req).await.unwrap();
    let id = fs.session_id.clone();
    assert!(
        id != src
            && fs.project_id == "demo"
            && fs.agent == "fake"
            && fs.created_by == "c_test"
            && fs.title == "write d.txt four",
        "the fork: {fs:?}"
    );
    assert_eq!(h.s().fork(&h.p, &req).await.unwrap().session_id, id, "a retry with the same key");
    let got = h.wait(&id, IDLE).await;
    assert!(got.progress.turn_count == 1 && got.result == "forked", "the fork's first turn: {got:?}");
    let row = h.n.st.session(&id).unwrap().unwrap();
    assert_eq!((row.base_commit.as_str(), row.branch.as_str()), (first.as_str(), format!("aide/{id}").as_str()));
    let wt = h.s().ws_path(&id);
    file_is(&wt, "a.txt", "one\n");
    file_is(&wt, "d.txt", "four\n");
    file_is(&wt, "b.txt", "");
    file_is(&wt, "c.txt", "");
    // The agent is told; the timeline shows the message as sent.
    let spec = h.rec.starts.lock().unwrap().iter().rev().find(|s| s.work_dir == wt).cloned().expect("the fork's start");
    assert!(
        spec.resume_ref.is_empty()
            && spec.prompt.starts_with(&format!("[Aide] This session is a fork of session {src}"))
            && spec.prompt.contains("turn 1 left it")
            && spec.prompt.ends_with(&format!("\n\n{prompt}")),
        "the fork's start: {spec:?}"
    );
    assert_eq!(h.user_texts(&id), [prompt]);
    // Its next turn goes on in the same conversation, untold.
    h.stop_process(&id).await;
    h.send(&id, "say again").await;
    h.wait(&id, IDLE).await;
    let s = h.rec.spec(-1);
    assert!(
        s.work_dir == wt && !s.resume_ref.is_empty() && !s.prompt.contains("fork of session"),
        "the fork's second turn: {s:?}"
    );

    // The source is as it was.
    let after = h.s().get(&h.p, &src).unwrap();
    assert!(
        after.progress.turn_count == 3
            && after.status == IDLE
            && after.result == before.result
            && after.provider_session_ref == before.provider_session_ref,
        "the source after the fork: {after:?}"
    );
    let swt = h.s().ws_path(&src);
    file_is(&swt, "a.txt", "changed\n");
    file_is(&swt, "d.txt", "");
    assert!(!h.events(&src).iter().any(|e| matches!(e.kind, Some(Kind::RolledBack(_)))), "the source was rolled back");
    let recs = h.audit_of("session.fork");
    assert!(
        recs.len() == 1
            && recs[0]["session"] == id.as_str()
            && recs[0]["subject"] == "c_test"
            && recs[0]["detail"] == format!("from={src} turn=1").as_str(),
        "audit: {recs:?}"
    );

    // From the base (turn 0), titled, by the owner: the owner's session.
    let owner = Principal::owner();
    let req = ForkSessionRequest {
        session_id: src.clone(),
        prompt: "say from the base".into(),
        title: "From the base".into(),
        ..Default::default()
    };
    let base = h.s().fork(&owner, &req).await.unwrap();
    assert!(base.created_by == "owner" && base.title == "From the base", "the owner's fork: {base:?}");
    h.p = owner;
    h.wait(&base.session_id, IDLE).await;
    file_is(&h.s().ws_path(&base.session_id), "a.txt", "a\n");
    let p = h.rec.spec(-1).prompt;
    assert!(p.contains(&format!("as session {src} started, before its first turn")), "the base fork's start: {p}");
}

/// TestForkWhileRunning: a running session forks from its completed
/// turns, not the running one.
#[tokio::test]
async fn fork_while_running() {
    let h = harness(Limits::default_limits());
    let src = h.start("write a.txt one\nsay 1").await;
    h.wait(&src, IDLE).await;
    h.send(&src, "sleep 10s").await;
    h.wait(&src, RUNNING_S).await;
    let e = h.fork(&h.p, &src, 2, "say x").await.unwrap_err();
    assert!(
        e.code == ErrorCode::FailedPrecondition && key(&e) == "fork_turn_not_completed",
        "from the running turn: {e:?}"
    );
    let fs = h.fork(&h.p, &src, 1, "say forked").await.expect("from the completed turn, while running");
    h.wait(&fs.session_id, IDLE).await;
    file_is(&h.s().ws_path(&fs.session_id), "a.txt", "one\n");
    assert_eq!(h.s().get(&h.p, &src).unwrap().status, RUNNING_S, "the source");
    h.s().interrupt_session(&h.p, &src).unwrap();
    h.wait(&src, IDLE).await;
}

/// TestForkRefused.
#[tokio::test]
async fn fork_refused() {
    let h = harness(Limits::default_limits());
    h.audit_on();
    let src = h.start("write n.txt one\nsay 1").await;
    h.wait(&src, IDLE).await;
    let e = h.fork(&h.p, &src, 2, "say x").await.unwrap_err();
    assert!(
        e.code == ErrorCode::FailedPrecondition && key(&e) == "fork_turn_not_completed",
        "past the last turn: {e:?}"
    );
    let e = h.fork(&h.p, &src, 1, "  ").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "no prompt: {e:?}");
    // Another client, even one that may see the session, may not.
    let mut g = aide_identity::pb::Grant {
        grant_id: "g_other".into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        task_visibility: aide_identity::pb::TaskVisibility::TASK_VISIBILITY_ALL.into(),
        ..Default::default()
    };
    let other = Principal::client("c_other", g.clone());
    let e = h.fork(&other, &src, 1, "say x").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "another client: {e:?}");
    g.task_visibility = aide_identity::pb::TaskVisibility::TASK_VISIBILITY_UNSPECIFIED.into();
    let other = Principal::client("c_other", g);
    let e = h.fork(&other, &src, 1, "say x").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound, "another client that may not see it: {e:?}");
    let e = h.fork(&h.p, "s_nope_nope", 0, "say x").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound, "no such session: {e:?}");

    let dir = tempfile::tempdir().unwrap();
    h.in_place_project("notes", &dir.path().to_string_lossy());
    let ip = h.start_in("notes", "write x.txt x\nsay x").await;
    h.wait(&ip, IDLE).await;
    let e = h.fork(&h.p, &ip, 1, "say y").await.unwrap_err();
    assert!(e.code == ErrorCode::FailedPrecondition && key(&e) == "fork_in_place", "in place: {e:?}");
    assert!(h.audit_of("session.fork").is_empty(), "forks audited");
}

/// `continuePair`: two machines: a, its sessions the owner's, and b, with
/// project "same", a clone of a's "demo" (the same root commit).
fn continue_pair() -> (Harness, Harness, tempfile::TempDir) {
    let (mut a, mut b) = (harness(Limits::default_limits()), harness(Limits::default_limits()));
    a.p = Principal::owner();
    b.p = Principal::owner();
    let t = tempfile::tempdir().unwrap();
    let clone = t.path().join("clone").to_string_lossy().into_owned();
    git_out(".", &["clone", "-q", &a.project_path("demo"), &clone]);
    b.n.st
        .put_project(&Project { id: "same".into(), path: clone, default_base_ref: "HEAD".into(), ..Default::default() })
        .unwrap();
    b.n.st.delete_project("demo").unwrap(); // made alike, a's twin: only the clone is the same here
    (a, b, t)
}

/// `move`: session id carried from a to b as the owner's device does;
/// tamper may change a piece on its way.
async fn move_session(
    a: &Harness,
    b: &Harness,
    id: &str,
    cid: &str,
    interrupt: bool,
    tamper: impl Fn(&mut mv1::ContinueChunk) + Send + 'static,
) -> (Option<Session>, Result<()>) {
    let owner = Principal::owner();
    let chk = match a
        .n
        .rpc_prepare_continue(
            owner.clone(),
            mv1::PrepareContinueRequest { session_id: id.into(), check_only: true, ..Default::default() },
        )
        .await
    {
        Ok(c) => c,
        Err(e) => return (None, Err(e)),
    };
    let there = match b
        .n
        .rpc_check_continue(
            owner.clone(),
            mv1::CheckContinueRequest {
                project: chk.project.clone(),
                agent: chk.agent.clone(),
                commits: chk.commits.clone(),
                ..Default::default()
            },
        )
        .await
    {
        Ok(t) => t,
        Err(e) => return (None, Err(e)),
    };
    let req =
        mv1::PrepareContinueRequest { session_id: id.into(), continue_id: cid.into(), interrupt, ..Default::default() };
    if let Err(e) = a.n.rpc_prepare_continue(owner.clone(), req).await {
        return (None, Err(e));
    }
    let (tx, rx) = crate::services_m15::Sender::channel();
    let an = a.n.clone();
    let read =
        mv1::ReadContinueBundleRequest { continue_id: cid.into(), have: there.have.clone(), ..Default::default() };
    let reader = tokio::spawn(async move { an.rpc_read_continue_bundle(Principal::owner(), read, tx).await });
    let state = (rx, Some(reader), there.project_id.clone(), tamper);
    let stream = futures_util::stream::unfold(state, |(mut rx, mut reader, pid, tamper)| async move {
        let item = match rx.recv().await {
            Some(m) => m.map(|mut c| {
                if let Some(mv1::continue_chunk::Kind::Header(h)) = c.kind.as_mut() {
                    h.project_id = pid.clone();
                    h.from_machine_name = "mac-a".into();
                    h.to_machine_name = "mac-b".into();
                }
                tamper(&mut c);
                connectrpc::StreamMessage::from_message(&c)
            }),
            // The reader's end: its error, if it failed.
            None => match reader.take()?.await.unwrap() {
                Ok(()) => return None,
                Err(e) => Err(e),
            },
        };
        Some((item, (rx, reader, pid, tamper)))
    });
    let stream: connectrpc::InboundStream<mv1::ContinueChunk> = Box::pin(stream);
    let res = b.n.rpc_receive_continue(owner.clone(), stream).await;
    let res = match res {
        Ok(r) => r,
        Err(e) => {
            let _ = a
                .n
                .rpc_abort_continue(owner, mv1::AbortContinueRequest { continue_id: cid.into(), ..Default::default() })
                .await;
            return (None, Err(e));
        }
    };
    let s = res.session.as_option().cloned().unwrap();
    let fin = mv1::FinishContinueRequest {
        continue_id: cid.into(),
        session_id: id.into(),
        to_session_id: s.session_id.clone(),
        to_machine_id: b.s().machine_id.clone(),
        ..Default::default()
    };
    let r = a.n.rpc_finish_continue(owner, fin).await.map(|_| ());
    (Some(s), r)
}

fn refs_under(repo: &str, prefix: &str) -> String {
    git_in(repo, &["for-each-ref", "--format=%(refname)", prefix])
}

fn no_tamper(_: &mut mv1::ContinueChunk) {}

/// TestContinueMovesSession: a session that ran two turns, its worktree
/// with staged and unstaged changes and untracked files, goes on on
/// another machine: there, a new session of its own with the same files,
/// index and events, whose first turn's agent is told what came before and
/// that the machine changed; the first is archived and points to it, its
/// worktree as it was, and neither machine keeps anything of the move.
#[tokio::test]
async fn continue_moves_session() {
    let (a, b, _t) = continue_pair();
    let src = a.start("write one.txt first\nsay 1").await;
    a.wait(&src, IDLE).await;
    a.send(&src, "write two.txt second\nsay 2").await;
    a.wait(&src, IDLE).await;
    let wt = a.s().ws_path(&src);
    let w = |f: &str, t: &str| std::fs::write(Path::new(&wt).join(f), t).unwrap();
    w("staged.txt", "staged\n");
    git_in(&wt, &["add", "staged.txt"]);
    w("staged.txt", "staged, then changed\n");
    w("a.txt", "changed, not staged\n");
    w("new.txt", "untracked\n");
    w(".gitignore", "*.log\n");
    w("x.log", "ignored\n");
    std::fs::remove_file(Path::new(&wt).join("sub").join("b.txt")).unwrap();
    let status_before = git_in(&wt, &["status", "--porcelain"]);

    let cid = "c_moves";
    let (moved, r) = move_session(&a, &b, &src, cid, false, no_tamper).await;
    r.unwrap();
    let moved = moved.unwrap();
    let id = moved.session_id.clone();
    let bm = b.s().machine_id.strip_prefix("m_").unwrap_or(&b.s().machine_id).to_string();
    assert!(
        id.starts_with(&format!("s_{}", &bm[..8.min(bm.len())]))
            && moved.project_id == "same"
            && moved.agent == "fake"
            && moved.status == IDLE
            && moved.continued_from_session_id == src
            && moved.continued_from_machine_id == a.s().machine_id
            && moved.progress.turn_count == 2,
        "the moved session: {moved:?}"
    );

    // Its worktree: the same files, the same index; ignored ones stay behind.
    let nwt = b.s().ws_path(&id);
    for (f, want) in [
        ("one.txt", "first\n"),
        ("two.txt", "second\n"),
        ("staged.txt", "staged, then changed\n"),
        ("a.txt", "changed, not staged\n"),
        ("new.txt", "untracked\n"),
        (".gitignore", "*.log\n"),
    ] {
        file_is(&nwt, f, want);
    }
    file_is(&nwt, "x.log", "");
    file_is(&nwt, "sub/b.txt", "");
    assert_eq!(git_in(&nwt, &["status", "--porcelain"]), status_before, "git status there");
    assert_eq!(git_in(&nwt, &["show", ":staged.txt"]), "staged", "staged.txt in the index");
    assert_eq!(git_in(&nwt, &["rev-parse", "HEAD"]), git_in(&wt, &["rev-parse", "HEAD"]), "not at the same commit");

    // Its events, then a turn there, told what came before.
    let users = b.user_texts(&id);
    assert!(users.len() == 2 && users[1].contains("write two.txt"), "its events: {users:?}");
    b.send(&id, "say 3").await;
    b.wait(&id, IDLE).await;
    let prompt = b.rec.spec(-1).prompt;
    for want in [
        "moved here from machine \"mac-a\"",
        &src,
        "Turn 1 user: write one.txt first",
        "Turn 2 assistant: 2",
        "machine \"mac-b\"",
        "do not exist here",
        "say 3",
    ] {
        assert!(prompt.contains(want), "the first turn there is not told {want:?}:\n{prompt}");
    }
    assert_eq!(b.wait(&id, IDLE).await.progress.turn_count, 3, "turns there");

    // The first: archived, pointing to it, its worktree as it was.
    let was = a.s().get(&a.p, &src).unwrap();
    assert!(
        was.status == ARCHIVED && was.continued_to_session_id == id && was.continued_to_machine_id == b.s().machine_id,
        "the first session: {was:?}"
    );
    assert_eq!(git_in(&wt, &["status", "--porcelain"]), status_before, "its worktree changed");
    // Nothing of the move left.
    let (sp, dp) = (a.project_path("demo"), b.project_path("same"));
    assert_eq!(refs_under(&sp, "refs/aide/continue/") + &refs_under(&dp, "refs/aide/continue/"), "", "refs left");
    assert!(a.s().cont_get(cid).is_none(), "the first machine keeps the move");
    assert!(b.s().cont_get(cid).is_some_and(|r| r.made), "the other machine forgot it made the session");
    let ab = b.s().abort_continue(cid).await.unwrap();
    assert_eq!(ab, id, "asked again whether it made it");
}

/// TestContinueRefusals: a session that can't move is refused before
/// anything is frozen, with a reason; so is a machine that has no project
/// of the same repository, or not the agent.
#[tokio::test]
async fn continue_refusals() {
    let (a, b, _t) = continue_pair();
    let refused = |what: &str, k: &str, r: Result<()>| {
        let e = r.expect_err(what);
        assert_eq!(key(&e), k, "{what}: {e:?}");
    };
    let check = async |id: &str| {
        let req = mv1::PrepareContinueRequest { session_id: id.into(), check_only: true, ..Default::default() };
        a.s().prepare_continue(&a.p, &req).await.map(|_| ())
    };

    let dir = tempfile::tempdir().unwrap();
    a.in_place_project("here", &dir.path().to_string_lossy());
    let in_place = a.start_in("here", "say hi").await;
    a.wait(&in_place, IDLE).await;
    refused("in place", "continue_in_place", check(&in_place).await);

    let src = a.start("say hi").await;
    a.wait(&src, IDLE).await;
    let wt = a.s().ws_path(&src);
    let mut merge = git_in(&wt, &["rev-parse", "--git-path", "MERGE_HEAD"]);
    if !Path::new(&merge).is_absolute() {
        merge = Path::new(&wt).join(merge).to_string_lossy().into_owned();
    }
    std::fs::write(&merge, git_in(&wt, &["rev-parse", "HEAD"]) + "\n").unwrap();
    refused("mid-merge", "continue_conflict", check(&src).await);
    std::fs::remove_file(&merge).unwrap();

    // A changed submodule: a gitlink in the index.
    let head = git_in(&wt, &["rev-parse", "HEAD"]);
    git_in(&wt, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},mod")]);
    refused("submodule", "continue_submodule", move_session(&a, &b, &src, "c_sub", false, no_tamper).await.1);
    git_in(&wt, &["rm", "-q", "--cached", "mod"]);
    assert_eq!(a.s().get(&a.p, &src).unwrap().status, IDLE, "after a refused move");
    a.send(&src, "say still here").await;
    a.wait(&src, IDLE).await;

    // A Git LFS file.
    std::fs::write(Path::new(&wt).join(".gitattributes"), "*.bin filter=lfs diff=lfs merge=lfs -text\n").unwrap();
    std::fs::write(Path::new(&wt).join("x.bin"), "pointer\n").unwrap();
    refused("lfs", "continue_lfs", move_session(&a, &b, &src, "c_lfs", false, no_tamper).await.1);
    std::fs::remove_file(Path::new(&wt).join(".gitattributes")).unwrap();
    std::fs::remove_file(Path::new(&wt).join("x.bin")).unwrap();

    // No project of the same repository there; not the agent there.
    let req = mv1::PrepareContinueRequest { session_id: src.clone(), check_only: true, ..Default::default() };
    let chk = a.s().prepare_continue(&a.p, &req).await.unwrap();
    let none = mv1::CheckContinueRequest {
        project: buffa::MessageField::some(mv1::ContinueProject { roots: vec!["0".repeat(40)], ..Default::default() }),
        agent: "fake".into(),
        ..Default::default()
    };
    refused("no project", "continue_no_project", b.s().check_continue(&none).await.map(|_| ()));
    let nope = mv1::CheckContinueRequest { project: chk.project.clone(), agent: "nope".into(), ..Default::default() };
    refused("no agent", "continue_no_agent", b.s().check_continue(&nope).await.map(|_| ()));
    assert!(b.s().counts().is_empty(), "sessions there: {:?}", b.s().counts());
}

/// TestContinueDamagedBundle: a snapshot damaged on its way is refused:
/// the other machine keeps nothing of it (no session, events, worktree,
/// branch or ref) and the session goes on where it was.
#[tokio::test]
async fn continue_damaged_bundle() {
    let (a, b, _t) = continue_pair();
    let src = a.start("write one.txt first\nsay 1").await;
    a.wait(&src, IDLE).await;
    let made = std::sync::Arc::new(StdMutex::new(String::new()));
    let (bn, seen) = (b.n.clone(), made.clone());
    let cid = "c_damaged";
    let (_, r) = move_session(&a, &b, &src, cid, false, move |c| {
        if let Some(mv1::continue_chunk::Kind::Bundle(bb)) = c.kind.as_mut()
            && bb.len() > 100
        {
            let i = bb.len() / 2;
            bb[i] ^= 0xff;
        }
        if let Some(r) = bn.sessions.cont_get(cid) {
            *seen.lock().unwrap() = r.session; // the session being made
        }
    })
    .await;
    let e = r.unwrap_err();
    assert!(e.code == ErrorCode::DataLoss && key(&e) == "continue_corrupt", "a damaged snapshot: {e:?}");
    let made = made.lock().unwrap().clone();
    assert!(!made.is_empty(), "never saw the session being made");
    // Its undoing runs as the call ends.
    wait_for("the half-made session undone", || b.s().cont_get(cid).is_none()).await;
    assert_eq!(b.n.st.max_seq(&made).unwrap(), 0, "its events stayed");
    assert!(!b.s().ws_exists(&made), "its worktree stayed");
    assert!(b.n.st.session(&made).unwrap().is_none(), "the session was made");
    let dp = b.project_path("same");
    assert_eq!(refs_under(&dp, "refs/aide/") + &refs_under(&dp, "refs/heads/aide/"), "", "refs left there");
    wait_for("the move forgotten here", || a.s().cont_get(cid).is_none()).await;
    assert_eq!(refs_under(&a.project_path("demo"), "refs/aide/continue/"), "", "refs left here");
    a.send(&src, "say again").await;
    let s = a.wait(&src, IDLE).await;
    assert_eq!(s.continued_to_session_id, "", "it points elsewhere");
}

/// TestContinueFrozenThenUndone: while it moves, the session takes no
/// turns; a move nobody finishes is undone after a while, as one aided
/// restarted in the middle of.
#[tokio::test]
async fn continue_frozen_then_undone() {
    let (a, _b, _t) = continue_pair();
    let src = a.start("say 1").await;
    a.wait(&src, IDLE).await;
    let prep = |cid: &str| mv1::PrepareContinueRequest {
        session_id: src.clone(),
        continue_id: cid.into(),
        ..Default::default()
    };
    a.s().prepare_continue(&a.p, &prep("c_frozen")).await.unwrap();
    let e = a.s().send(&a.p, &src, "say 2", &[]).await.unwrap_err();
    assert_eq!(key(&e), "session_continuing", "a message while it moves: {e:?}");
    let proj = a.project_path("demo");
    assert_ne!(refs_under(&proj, "refs/aide/continue/"), "", "no snapshot");
    let idle = Duration::from_secs(15 * 60);
    a.s().sweep_continues(SystemTime::now() + idle - Duration::from_secs(60)).await;
    assert!(a.s().cont_get("c_frozen").is_some(), "undone too soon");
    a.s().sweep_continues(SystemTime::now() + idle + Duration::from_secs(60)).await;
    assert!(a.s().cont_get("c_frozen").is_none() && refs_under(&proj, "refs/aide/continue/").is_empty(), "not undone");
    a.send(&src, "say 2").await;
    a.wait(&src, IDLE).await;

    // aided restarted mid-move: nothing is frozen, the snapshot goes.
    a.s().prepare_continue(&a.p, &prep("c_restart")).await.unwrap();
    a.s().recover_continues().await;
    assert!(
        a.s().cont_get("c_restart").is_none() && refs_under(&proj, "refs/aide/continue/").is_empty(),
        "not undone on restart"
    );
}

/// TestContinueWaitsForTheTurn: a turn in progress is waited for, or
/// interrupted when asked.
#[tokio::test]
async fn continue_waits_for_the_turn() {
    let (a, b, _t) = continue_pair();
    let src = a.start("say 1").await;
    a.wait(&src, IDLE).await;
    a.send(&src, "sleep 700ms\nwrite late.txt late\nsay 2").await;
    a.wait(&src, RUNNING_S).await;
    let (moved, r) = move_session(&a, &b, &src, "c_wait", false, no_tamper).await;
    r.unwrap();
    let moved = moved.unwrap();
    file_is(&b.s().ws_path(&moved.session_id), "late.txt", "late\n");
    assert_eq!(moved.progress.turn_count, 2, "the turn it waited for");

    let src = a.start("say 1").await;
    a.wait(&src, IDLE).await;
    a.send(&src, "sleep 120s\nsay never").await;
    a.wait(&src, RUNNING_S).await;
    let start = std::time::Instant::now();
    move_session(&a, &b, &src, "c_interrupt", true, no_tamper).await.1.unwrap();
    // Not close to either: git alone takes many seconds on a busy Windows.
    assert!(start.elapsed() < Duration::from_secs(60), "waited instead of interrupting");
}

/// TestNormalizeOrigin.
#[test]
fn normalize_origin() {
    for u in [
        "https://example.com/Owner/Repo.git",
        "https://user@example.com/owner/repo",
        "git@example.com:owner/repo.git",
        "ssh://git@example.com:22/owner/repo.git/",
        "example.com:owner/repo",
    ] {
        assert_eq!(crate::continues::normalize_origin(u), "example.com/owner/repo", "{u}");
    }
    assert_eq!(crate::continues::normalize_origin(""), "");
}

/// Removes a loose object of a repository. Git leaves them read-only,
/// which on Windows also keeps them from being removed.
fn remove_object(objects: &Path, oid: &str) {
    let p = objects.join(&oid[..2]).join(&oid[2..]);
    #[cfg(windows)]
    {
        let mut m = std::fs::metadata(&p).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)] // Windows' attribute
        m.set_readonly(false);
        std::fs::set_permissions(&p, m).unwrap();
    }
    std::fs::remove_file(p).unwrap();
}

/// TestRollbackSnapshotReadErrors (工单 #246): a rollback whose snapshot
/// cannot be read says which of the things happened — the snapshot is not
/// in the repository, or it is but its files cannot be read there — never
/// one for another. (Go's first case, a read its caller cancelled, has no
/// caller here that cancels.)
#[tokio::test]
async fn rollback_snapshot_read_errors() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one-246\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write b.txt two-246\nsay 2").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write a.txt three-246\nsay 3").await;
    h.wait(&id, IDLE).await;
    let wt = h.s().ws_path(&id);
    let mut objects = git_in(&wt, &["rev-parse", "--git-common-dir"]);
    if !Path::new(&objects).is_absolute() {
        objects = Path::new(&wt).join(objects).to_string_lossy().into_owned();
    }
    let objects = Path::new(&objects).join("objects");
    let drop_obj = |oid: &str| remove_object(&objects, oid);
    let check = |name: &str, r: Result<()>, k: &str| {
        let e = r.expect_err(name);
        assert!(key(&e) == k && e.code == ErrorCode::FailedPrecondition, "{name}: {e:?}, want {k}");
        assert_eq!(h.n.st.session(&id).unwrap().unwrap().progress.turn_count, 3, "{name}: rolled back all the same");
    };

    // Not found: turn 2's snapshot commit is not in the repository.
    drop_obj(&h.n.st.turn_commit(&id, 2).unwrap());
    check("not found", h.rollback_to(&id, 2).await.map(|_| ()), "checkpoint_not_found");

    // Unavailable: turn 1's commit is there, a file of it is not.
    let first = h.n.st.turn_commit(&id, 1).unwrap();
    drop_obj(&git_in(&wt, &["rev-parse", &format!("{first}:a.txt")]));
    check("unavailable", h.rollback_to(&id, 1).await.map(|_| ()), "checkpoint_unavailable");

    // A diff of that turn reads the same snapshot: the same answer.
    let r = h.s().diff(&h.p, &GetDiffRequest { session_id: id.clone(), turn: 1, ..Default::default() }).await;
    check("diff, unavailable", r.map(|_| ()), "checkpoint_unavailable");
}

/// TestCheckpointsGitMultiTurnAndRollback (#113): per-turn hidden refs
/// under refs/aide/checkpoints/<session>/turn-<N>, the user's branch
/// untouched, untracked non-ignored files included and ignored ones
/// untouched, and files and conversation rolled back together.
#[tokio::test]
async fn checkpoints_git_multi_turn_and_rollback() {
    let h = harness(Limits::default_limits());
    let repo = h.project_path("demo");
    std::fs::write(Path::new(&repo).join(".gitignore"), "*.ignored\n").unwrap();
    git_in(&repo, &["add", ".gitignore"]);
    git_in(&repo, &["commit", "-q", "-m", "add gitignore"]);
    let (head_before, log_before) =
        (git_in(&repo, &["rev-parse", "HEAD"]), git_in(&repo, &["log", "--oneline", "HEAD"]));

    let id = h.start("write a.txt v1\nsay turn1").await;
    h.wait(&id, IDLE).await;
    let ignored = Path::new(&h.s().ws_path(&id)).join("local.ignored");
    std::fs::write(&ignored, "keep-me\n").unwrap();
    h.send(&id, "write b.txt v2\nsay turn2").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "say turn3-no-edits").await;
    h.wait(&id, IDLE).await;
    assert_eq!(git_in(&repo, &["rev-parse", "HEAD"]), head_before, "the user's branch moved");
    assert_eq!(git_in(&repo, &["log", "--oneline", "HEAD"]), log_before, "the user's branch polluted");

    let resp = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    assert!(resp.enabled && resp.disabled_reason.is_empty(), "{resp:?}");
    assert!(resp.can_rollback && resp.rollback_refused_reason.is_empty(), "{resp:?}");
    assert!(
        resp.policy.max_count == DEFAULT_CHECKPOINT_MAX_COUNT
            && resp.policy.max_age_days == DEFAULT_CHECKPOINT_MAX_AGE_DAYS
            && resp.policy.untracked_policy == CHECKPOINT_UNTRACKED_POLICY,
        "policy: {:?}",
        resp.policy
    );
    assert_eq!(resp.checkpoints.len(), 3, "{:?}", resp.checkpoints);
    for (i, cp) in resp.checkpoints.iter().enumerate() {
        let turn = i as u32 + 1;
        assert!(
            cp.turn == turn
                && cp.r#ref == checkpoint_ref_name(&id, turn)
                && !cp.commit.is_empty()
                && cp.created_at.is_set(),
            "cp[{i}]: {cp:?}"
        );
    }
    let changed: Vec<bool> = resp.checkpoints.iter().map(|c| c.changed).collect();
    assert_eq!(changed, [true, true, false]);
    let tree = git_in(&repo, &["ls-tree", "-r", "--name-only", &resp.checkpoints[1].r#ref]);
    assert!(
        tree.contains("a.txt") && tree.contains("b.txt") && !tree.contains("local.ignored"),
        "turn 2's tree:\n{tree}"
    );

    let s = h.rollback_to(&id, 1).await.unwrap();
    assert_eq!(s.progress.turn_count, 1);
    file_is(&h.s().ws_path(&id), "b.txt", "");
    assert_eq!(read_text(&ignored), "keep-me\n", "the ignored file");
    let after = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    assert!(
        after.checkpoints.len() == 1 && after.checkpoints[0].turn == 1,
        "after the rollback: {:?}",
        after.checkpoints
    );
}

/// TestCheckpointsRetentionAndManualClear.
#[tokio::test]
async fn checkpoints_retention_and_manual_clear() {
    let h = harness(Limits::default_limits());
    *h.n.m3_3.checkpoints.lock().unwrap() = CheckpointRetention { max_count: 2, max_age_days: 14 };
    let repo = h.project_path("demo");
    let id = h.start("write c.txt 1\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write c.txt 2\nsay 2").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write c.txt 3\nsay 3").await;
    h.wait(&id, IDLE).await;
    let resp = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    let turns: Vec<u32> = resp.checkpoints.iter().map(|c| c.turn).collect();
    assert_eq!(turns, [2, 3], "retention");

    let (ws, ctx) = (h.s().ws(), Ctx::none());
    let ret = CheckpointRetention { max_count: 20, max_age_days: 1 };
    let removed = ws.prune_checkpoints(&ctx, &repo, &id, ret, SystemTime::now() + Duration::from_secs(48 * 3600)).await;
    assert_eq!(removed.unwrap(), 2, "pruned for their age");

    for t in [2, 3] {
        let c = h.n.st.turn_commit(&id, t).unwrap();
        ws.write_checkpoint(&ctx, &repo, &id, t, &c).await.unwrap();
    }
    let clr = h.s().clear_checkpoints(&h.p, &id, 1).await.unwrap();
    assert_eq!((clr.removed, clr.remaining), (1, 1), "keep_latest=1");
    let clr = h.s().clear_checkpoints(&h.p, &id, 0).await.unwrap();
    assert_eq!((clr.removed, clr.remaining), (1, 0), "keep_latest=0");
    assert!(h.s().list_checkpoints(&h.p, &id).await.unwrap().checkpoints.is_empty());
}

/// TestCheckpointsNonGitAndInPlaceExplicitlyDisabled: a non-git folder
/// and a git one worked in place have no checkpoints, and say why.
#[tokio::test]
async fn checkpoints_non_git_and_in_place_explicitly_disabled() {
    let h = harness(Limits::default_limits());
    let plain = tempfile::tempdir().unwrap();
    h.in_place_project("plain", &plain.path().to_string_lossy());
    let id = h.start_in("plain", "write note.txt hi\nsay ok").await;
    h.wait(&id, IDLE).await;
    let r = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    assert!(!r.enabled && !r.can_rollback && r.disabled_reason.contains("non-git"), "non-git: {r:?}");
    let e = h.s().clear_checkpoints(&h.p, &id, 0).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition);

    let git_dir = tempfile::tempdir().unwrap();
    crate::workspace::tests::test_repo_at(git_dir.path(), &[]);
    h.in_place_project("git-inplace", &git_dir.path().to_string_lossy());
    let id2 = h.start_in("git-inplace", "say hi").await;
    h.wait(&id2, IDLE).await;
    let r = h.s().list_checkpoints(&h.p, &id2).await.unwrap();
    assert!(!r.enabled && !r.can_rollback && r.disabled_reason.contains("in-place"), "in place, git: {r:?}");
}

/// TestCheckpointsAgeIsWriteTime.
#[tokio::test]
async fn checkpoints_age_is_write_time() {
    let h = harness(Limits::default_limits());
    let repo = h.project_path("demo");
    let old = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(30 * 24);
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "old",
        ])
        .current_dir(&repo)
        .env("GIT_COMMITTER_DATE", old.to_string())
        .env("GIT_AUTHOR_DATE", old.to_string())
        .output()
        .unwrap();
    assert!(out.status.success(), "old commit: {out:?}");
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "say two").await;
    h.wait(&id, IDLE).await;
    let list = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    assert_eq!(list.checkpoints.len(), 2, "pruned by the commit's date? {:?}", list.checkpoints);
    for cp in &list.checkpoints {
        let at = cp.created_at.as_option().map(|t| t.seconds).unwrap_or(0);
        let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        assert!(now - at < 3600, "checkpoint {} created at {at}, want now", cp.turn);
    }
    // Written 15 days ago, it is pruned for its age.
    let (ws, ctx) = (h.s().ws(), Ctx::none());
    let c = h.n.st.turn_commit(&id, 1).unwrap();
    let ago = SystemTime::now() - Duration::from_secs(15 * 24 * 3600);
    ws.write_checkpoint_at(&ctx, &repo, &id, 1, &c, ago).await.unwrap();
    let def = h.s().checkpoint_retention();
    // At a turn's end too, once the session itself is that old; the commit
    // of an earlier turn that is gone gets no checkpoint, which git could
    // only stumble over.
    let turn_ends = async |commit: &str, made: bool, created: SystemTime| {
        h.s().write_checkpoint(&repo, &id, 2, commit, made, created).await;
        let cps = ws.list_checkpoints(&ctx, &repo, &id).await.unwrap();
        cps.iter().map(|c| (c.turn, c.commit.clone())).collect::<Vec<_>>()
    };
    let (one, two) = ((1, c.clone()), (2, c.clone()));
    assert_eq!(turn_ends(&c, true, SystemTime::now()).await, [one.clone(), two.clone()], "a new session");
    assert_eq!(turn_ends(&"1".repeat(40), false, SystemTime::now()).await, [one, two.clone()], "a commit gone");
    git_in(&repo, &["fsck", "--no-progress"]);
    assert_eq!(turn_ends(&c, false, ago).await, [two], "an old session");
    ws.write_checkpoint_at(&ctx, &repo, &id, 1, &c, ago).await.unwrap();
    assert_eq!(ws.prune_checkpoints(&ctx, &repo, &id, def, SystemTime::now()).await.unwrap(), 1, "prune");
    // A ref written before checkpoints were tagged has no known age: kept.
    git_in(&repo, &["update-ref", &checkpoint_ref_name(&id, 7), &c]);
    let cps = ws.list_checkpoints(&ctx, &repo, &id).await.unwrap();
    assert!(
        cps.len() == 2 && cps[1].turn == 7 && cps[1].commit == c && cps[1].created_at.is_none(),
        "legacy ref: {cps:?}"
    );
    assert_eq!(ws.prune_checkpoints(&ctx, &repo, &id, def, SystemTime::now()).await.unwrap(), 0, "legacy prune");
}

/// `previewed`: a session of the owner's after its turns, for the tests of
/// a rollback's preview (工单 #310).
struct Previewed {
    h: Harness,
    id: String,
    wt: String,
}

async fn previewed(turns: &[&str]) -> Previewed {
    let mut h = harness(Limits::default_limits());
    h.p = Principal::owner();
    let id = h.start(turns[0]).await;
    h.wait(&id, IDLE).await;
    for m in &turns[1..] {
        h.send(&id, m).await;
        h.wait(&id, IDLE).await;
    }
    let wt = h.s().ws_path(&id);
    Previewed { h, id, wt }
}

impl Previewed {
    fn write(&self, name: &str, text: &str) {
        let p = Path::new(&self.wt).join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn remove(&self, name: &str) {
        let p = Path::new(&self.wt).join(name);
        if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }.unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.wt, args)
    }

    async fn try_preview(&self, turn: u32) -> Result<RollbackPreview> {
        let req = PreviewRollbackRequest { session_id: self.id.clone(), turn, ..Default::default() };
        self.h.s().preview_rollback(&self.h.p, &req).await
    }

    async fn preview(&self, turn: u32) -> RollbackPreview {
        self.try_preview(turn).await.unwrap()
    }

    async fn back(&self, turn: u32, token: &str, delete_new: bool) -> Result<Session> {
        let req = RollbackSessionRequest {
            session_id: self.id.clone(),
            turn,
            preview_token: token.into(),
            delete_new_files: delete_new,
            ..Default::default()
        };
        self.h.s().rollback(&self.h.p, &req).await
    }

    async fn finish(&self, message: &str) {
        self.h.send(&self.id, message).await;
        self.h.wait(&self.id, IDLE).await;
    }

    /// `files`: every file of the worktree and what it holds.
    fn files(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let mut stack = vec![std::path::PathBuf::from(&self.wt)];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let rel = p.strip_prefix(&self.wt).unwrap().to_string_lossy().replace('\\', "/");
                if rel == ".git" {
                    continue;
                }
                let t = e.file_type().unwrap();
                if t.is_symlink() {
                    out.insert(rel, format!("-> {}", std::fs::read_link(&p).unwrap().display()));
                } else if t.is_dir() {
                    stack.push(p);
                } else {
                    out.insert(rel, read_text(&p));
                }
            }
        }
        out
    }
}

fn change_name(f: &RollbackFile) -> String {
    let c = f.change.as_known().map(|c| format!("{c:?}")).unwrap_or_default();
    c.trim_start_matches("ROLLBACK_FILE_CHANGE_").to_lowercase()
}

/// `shown`.
fn shown(files: &[RollbackFile]) -> Vec<String> {
    files
        .iter()
        .map(|f| {
            let mut s = format!("{} {}", change_name(f), f.path);
            if f.uncommitted {
                s += " (uncommitted)";
            }
            if f.in_the_way {
                s += " (in the way)";
            }
            s
        })
        .collect()
}

/// `asPreviewed`: what became of the worktree's files is the preview,
/// item by item, and nothing else.
fn as_previewed(
    p: &RollbackPreview,
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
    delete_new: bool,
) {
    let mut want = BTreeMap::new();
    for f in p.changed.iter().chain(&p.removed) {
        if change_name(f) != "unstaged" {
            want.insert(f.path.clone(), change_name(f));
        }
    }
    if delete_new {
        for f in &p.new_files {
            want.insert(f.path.clone(), change_name(f));
        }
    }
    let mut got = BTreeMap::new();
    for (f, b) in before {
        match after.get(f) {
            None => {
                got.insert(f.clone(), "deleted".to_string());
            }
            Some(a) if a != b => {
                got.insert(f.clone(), "reverted".to_string());
            }
            _ => {}
        }
    }
    for f in after.keys() {
        if !before.contains_key(f) {
            got.insert(f.clone(), "restored".to_string());
        }
    }
    assert_eq!(got, want, "what the rollback did");
}

/// `everyCase`: the worktree in every state a preview tells apart.
async fn every_case() -> Previewed {
    let h = previewed(&[
        "write .gitignore *.log\nwrite a.txt one\nwrite back.txt one\nwrite gone.txt one\nwrite staged.txt one\nwrite same.txt one\nwrite was.txt one\nsay 1",
        "write a.txt two\nwrite b.txt two\nwrite dir/c.txt two\nwrite held.txt two\nwrite edited.txt two\nsay 2",
    ])
    .await;
    h.remove("back.txt");
    h.remove("same.txt");
    h.remove("was.txt");
    h.write("dir/c.txt", "three\n");
    h.git(&["add", "-A"]);
    h.finish("write z.txt three\nsay 3").await;

    h.write("debug.log", "ignored\n");
    h.write("edited.txt", "mine\n"); // tracked, changed since
    h.remove("gone.txt"); // tracked, deleted since
    h.write("staged.txt", "staged\n");
    h.git(&["add", "staged.txt"]);
    h.write("staged.txt", "one\n"); // as the target has it: only the staging is lost
    h.git(&["rm", "-q", "--cached", "held.txt"]);
    h.write("same.txt", "one\n"); // untracked, as the target has it
    h.write("own.txt", "mine\n");
    h.write("deep/er/own.txt", "mine\n");
    h.write("held-not.txt", "x\n");
    h.git(&["add", "held-not.txt"]);
    h
}

/// TestRollbackPreviewIsWhatHappens: a preview lists each file with what
/// becomes of it, and that is what the rollback does, whether or not the
/// owner has the new files deleted too.
#[tokio::test]
async fn rollback_preview_is_what_happens() {
    for delete_new in [false, true] {
        let h = every_case().await;
        let (before, status) = (h.files(), h.git(&["status", "--porcelain"]));
        let p = h.preview(1).await;
        assert_eq!(
            shown(&p.changed),
            [
                "reverted a.txt",
                "deleted b.txt",
                "restored back.txt",
                "deleted dir/c.txt",
                "deleted edited.txt (uncommitted)",
                "restored gone.txt",
                "unstaged staged.txt (uncommitted)",
                "restored was.txt",
                "deleted z.txt"
            ],
            "changed"
        );
        assert_eq!(shown(&p.removed), ["deleted held.txt"], "removed");
        assert_eq!(
            shown(&p.new_files),
            [
                "deleted deep/er/own.txt (uncommitted)",
                "deleted held-not.txt (uncommitted)",
                "deleted own.txt (uncommitted)"
            ],
            "new"
        );
        assert!(
            p.turn == 1
                && p.changed_count == 9
                && p.uncommitted_count == 2
                && p.removed_count == 1
                && p.new_count == 3
                && p.in_the_way_count == 0,
            "counts: {p:?}"
        );
        assert!(h.files() == before && h.git(&["status", "--porcelain"]) == status, "the preview changed the worktree");
        h.back(1, &p.token, delete_new).await.unwrap();
        let after = h.files();
        as_previewed(&p, &before, &after, delete_new);
        assert_eq!(after["debug.log"], "ignored\n", "the ignored file");
        assert_eq!(!Path::new(&h.wt).join("deep").exists(), delete_new, "the folder of a deleted file");
    }
}

/// TestRollbackPreviewGoesStale: whatever changed since the preview stops
/// the rollback, before anything is touched; a new preview goes through.
#[tokio::test]
async fn rollback_preview_goes_stale() {
    let h = every_case().await;
    type Change = Box<dyn Fn(&Previewed)>;
    let cases: Vec<(&str, Change)> = vec![
        ("an untracked file's content, its size kept", Box::new(|h| h.write("own.txt", "MINE\n"))),
        ("a changed file's content", Box::new(|h| h.write("edited.txt", "MINE\n"))),
        ("a file no change was listed for", Box::new(|h| h.write(".gitignore", "*.log\n*.tmp\n"))),
        ("a new file", Box::new(|h| h.write("another.txt", "x\n"))),
        ("what is staged", Box::new(|h| _ = h.git(&["add", "own.txt"]))),
        ("a file gone", Box::new(|h| h.remove("own.txt"))),
        (
            "HEAD",
            Box::new(|h| {
                _ = h.git(&[
                    "-c",
                    "user.name=x",
                    "-c",
                    "user.email=x@example.com",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    "x",
                ])
            }),
        ),
    ];
    for (name, change) in cases {
        let p = h.preview(1).await;
        change(&h);
        let before = h.files();
        let e = h.back(1, &p.token, true).await.unwrap_err();
        assert!(key(&e) == "rollback_preview_stale" && e.code == ErrorCode::FailedPrecondition, "after {name}: {e:?}");
        assert_eq!(h.files(), before, "after {name}: the refused rollback touched files");
    }
    let p = h.preview(1).await;
    assert_eq!(h.preview(1).await.token, p.token, "two previews of the same worktree differ");
    assert_ne!(h.preview(2).await.token, p.token, "previews of two targets have one token");
    let e = h.back(2, &p.token, false).await.unwrap_err();
    assert_eq!(key(&e), "rollback_preview_stale", "to a target not previewed");
    h.back(1, &p.token, false).await.unwrap();
}

/// TestRollbackNewFileInTheWay: a file no snapshot holds, where the target
/// has one, is never overwritten unasked.
#[tokio::test]
async fn rollback_new_file_in_the_way() {
    let h = previewed(&[
        "write a.txt one\nwrite s.txt one\nwrite d/x.txt one\nwrite f one\nwrite i.txt one\nsay 1",
        "say 2",
    ])
    .await;
    for f in ["a.txt", "s.txt", "d", "f", "i.txt"] {
        h.remove(f);
    }
    h.write(".gitignore", "i.txt\nf/ignored\n");
    h.finish("write other.txt x\nsay 3").await;
    h.write("a.txt", "mine\n");
    h.write("s.txt", "mine\n");
    h.git(&["add", "s.txt"]);
    h.write("d", "a file where the target has a folder\n");
    h.write("f/new.txt", "in a folder where the target has a file\n");
    h.write("f/ignored", "mine\n");
    h.write("i.txt", "ignored now, a file of the target's\n");

    let p = h.preview(1).await;
    assert_eq!(
        shown(&p.new_files),
        [
            "reverted a.txt (uncommitted) (in the way)",
            "deleted d (uncommitted) (in the way)",
            "deleted f/ignored (uncommitted) (in the way)",
            "deleted f/new.txt (uncommitted) (in the way)",
            "reverted i.txt (uncommitted) (in the way)",
            "reverted s.txt (uncommitted) (in the way)"
        ],
        "new"
    );
    assert_eq!(
        shown(&p.changed),
        ["deleted .gitignore", "restored d/x.txt", "restored f", "deleted other.txt"],
        "changed"
    );
    assert_eq!(p.in_the_way_count, 6);
    let (before, head) = (h.files(), h.git(&["rev-parse", "HEAD"]));
    for token in [p.token.as_str(), ""] {
        let e = h.back(1, token, false).await.unwrap_err();
        assert!(
            key(&e) == "rollback_files_in_the_way" && crate::text(&e).contains("\"a.txt\" and 5 more"),
            "over files in the way: {e:?}"
        );
    }
    assert!(
        h.files() == before
            && h.git(&["rev-parse", "HEAD"]) == head
            && h.git(&["diff", "--cached", "--name-only"]) == "s.txt",
        "the refused rollback changed something"
    );
    h.back(1, &p.token, true).await.unwrap();
    let after = h.files();
    as_previewed(&p, &before, &after, true);
    assert!(
        after["a.txt"] == "one\n" && after["d/x.txt"] == "one\n" && after["f"] == "one\n" && after["i.txt"] == "one\n",
        "{after:?}"
    );
}

/// TestRollbackLeavesNestedRepositories.
#[tokio::test]
async fn rollback_leaves_nested_repositories() {
    let h = previewed(&["write a one\nsay 1", "say 2"]).await;
    h.remove("a");
    h.finish("write b two\nsay 3").await;
    h.write("nested/k", "mine\n");
    h.git(&["init", "-q", "nested"]);
    assert!(shown(&h.preview(1).await.new_files).is_empty(), "new");
    h.write("a/k", "mine\n");
    h.git(&["init", "-q", "a"]);
    let e = h.try_preview(1).await.unwrap_err();
    assert_eq!(key(&e), "rollback_repository_in_the_way", "over a repository: {e:?}");
    h.remove("a");
    h.back(1, &h.preview(1).await.token, true).await.unwrap();
    let f = h.files();
    assert!(f["nested/k"] == "mine\n" && f["a"] == "one\n", "after the rollback: {f:?}");
}

/// TestRollbackOddNames: names git quotes, and those that look like its
/// options or patterns, are listed as they are and handled exactly.
#[tokio::test]
async fn rollback_odd_names() {
    let mut names = vec!["-rf", "a b.txt", "[a].txt", "中文 名.txt", "空 格/é.txt"];
    if !cfg!(windows) {
        names.extend(["\"q\"\t.txt", ":(glob)**", "new\nline.txt", "*"]);
    }
    names.sort();
    let h = previewed(&["write keep.txt one\nsay 1", "write x.txt two\nsay 2"]).await;
    for n in &names {
        h.write(n, "mine\n");
    }
    for staged in [false, true] {
        if staged {
            h.git(&["add", "-A"]);
        }
        let got: Vec<String> = h.preview(1).await.new_files.iter().map(|f| f.path.clone()).collect();
        assert_eq!(got, names, "new, staged {staged}");
    }
    h.back(1, &h.preview(1).await.token, false).await.unwrap();
    let after = h.files();
    for n in &names {
        assert_eq!(after.get(*n).map(String::as_str), Some("mine\n"), "{n:?}: {after:?}");
    }
    h.finish("write x.txt three\nsay 2").await; // a snapshot holds them now
    let p = h.preview(1).await;
    assert!(p.new_files.is_empty() && p.changed_count as usize == names.len() + 1, "once snapshotted: {p:?}");
    h.git(&["rm", "-q", "-r", "--cached", "."]);
    let p = h.preview(1).await;
    assert!(
        p.removed_count as usize == names.len() + 1 && p.new_files.is_empty(),
        "held by a snapshot, untracked: {p:?}"
    );
    let before = h.files();
    h.back(1, &p.token, false).await.unwrap();
    as_previewed(&p, &before, &h.files(), false);
}

/// TestRollbackPreviewCapped: a long list is cut, its count whole.
#[tokio::test]
async fn rollback_preview_capped() {
    let h = previewed(&["write a.txt one\nsay 1", "write a.txt two\nsay 2"]).await;
    let n = crate::rollbackplan::ROLLBACK_LISTED + 50;
    for i in 0..n {
        h.write(&format!("many/{i:04}.txt"), "mine\n");
    }
    let p = h.preview(1).await;
    assert!(
        p.new_files.len() == crate::rollbackplan::ROLLBACK_LISTED && p.new_count as usize == n,
        "listed {}",
        p.new_files.len()
    );
    h.back(1, &p.token, false).await.unwrap();
    let f = h.files();
    assert!(f.len() >= n && f["many/0249.txt"] == "mine\n", "kept {} files", f.len());
}

/// TestRollbackPreviewRefused.
#[tokio::test]
async fn rollback_preview_refused() {
    let h = previewed(&["write a.txt one-310\nsay 1", "write a.txt two-310\nsay 2"]).await;
    h.write("own.txt", "mine\n");
    h.write("a.txt", "edited\n");
    let p = h.preview(1).await;
    let e = h.back(1, "", true).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "without a preview: {e:?}");
    let client = Principal::client("c_test", aide_identity::pb::Grant::default());
    let req = RollbackSessionRequest {
        session_id: h.id.clone(),
        turn: 1,
        preview_token: p.token.clone(),
        delete_new_files: true,
        ..Default::default()
    };
    let e = h.h.s().rollback(&client, &req).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "an agent: {e:?}");
    let e = h.try_preview(2).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "of the last turn: {e:?}");
    let blob = h.git(&["rev-parse", "HEAD~1:a.txt"]);
    let objects = h.git(&["rev-parse", "--path-format=absolute", "--git-path", "objects"]);
    remove_object(Path::new(&objects), &blob);
    let before = h.files();
    assert_eq!(key(&h.try_preview(1).await.unwrap_err()), "checkpoint_unavailable", "a snapshot that cannot be read");
    assert_eq!(key(&h.back(1, "", false).await.unwrap_err()), "checkpoint_unavailable", "to it");
    assert_eq!(h.files(), before, "the failed rollback changed files");
    h.h.send(&h.id, "sleep 10s").await;
    h.h.wait(&h.id, RUNNING_S).await;
    assert_eq!(key(&h.try_preview(0).await.unwrap_err()), "turn_in_progress", "while a turn runs");
    h.h.s().interrupt_session(&h.h.p, &h.id).unwrap();
    h.h.wait(&h.id, IDLE).await;
}

/// TestReadableInAPartialClone: a partial clone fetches a snapshot's files
/// when the checkout needs them.
#[tokio::test]
async fn readable_in_a_partial_clone() {
    let t = tempfile::tempdir().unwrap();
    let repo = crate::workspace::tests::test_repo_at(&t.path().join("repo"), &[]);
    let clone = t.path().join("clone").to_string_lossy().into_owned();
    git_in(&repo, &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", repo.replace('\\', "/"));
    git_in(&repo, &["clone", "-q", "--no-checkout", "--filter=blob:none", &url, &clone]);
    let ctx = Ctx::none();
    if crate::checkpoints::missing_objects(&ctx, &clone, "HEAD").await.is_empty() {
        return; // git cloned everything
    }
    crate::rollbackplan::readable(&ctx, &clone, "HEAD").await.unwrap();
    git_in(&clone, &["config", "--unset", "remote.origin.promisor"]);
    assert!(crate::rollbackplan::readable(&ctx, &clone, "HEAD").await.is_err(), "missing objects of a whole clone");
}

/// TestRollbackCheckoutFailsMidway: a checkout that fails once it has
/// begun leaves the branch, the files and the turns where they were.
#[cfg(unix)]
#[tokio::test]
async fn rollback_checkout_fails_midway() {
    let h = previewed(&["write a.txt one\nwrite b.txt one\nsay 1", "write a.txt two\nwrite b.txt two\nsay 2"]).await;
    h.write("mine.txt", "mine\n");
    h.write("staged.txt", "staged\n");
    h.git(&["add", "staged.txt"]);
    let t = tempfile::tempdir().unwrap();
    let attrs = t.path().join("attributes");
    std::fs::write(&attrs, "b.txt filter=refuses\n").unwrap();
    h.git(&["config", "core.attributesFile", &attrs.to_string_lossy()]);
    h.git(&["config", "filter.refuses.required", "true"]);
    h.git(&["config", "filter.refuses.clean", "cat"]);
    h.git(&[
        "config",
        "filter.refuses.smudge",
        r#"sh -c 'c=$(cat); case "$c" in one*) exit 1;; esac; printf "%s\n" "$c"'"#,
    ]);
    let (before, head, branch) = (h.files(), h.git(&["rev-parse", "HEAD"]), h.git(&["symbolic-ref", "HEAD"]));
    let p = h.preview(1).await;
    assert!(h.back(1, &p.token, false).await.is_err(), "rolled back all the same");
    assert_eq!(h.files(), before, "files");
    assert!(
        h.git(&["rev-parse", "HEAD"]) == head
            && h.git(&["symbolic-ref", "HEAD"]) == branch
            && h.git(&["rev-parse", &branch]) == head,
        "HEAD moved"
    );
    assert_eq!(h.h.n.st.session(&h.id).unwrap().unwrap().progress.turn_count, 2, "turns");
    // Once it can be written, the rollback goes through.
    h.git(&["config", "filter.refuses.smudge", "cat"]);
    h.back(1, &h.preview(1).await.token, false).await.unwrap();
    let got = h.files();
    assert!(
        got["b.txt"] != before["b.txt"] && got["mine.txt"] == "mine\n" && got["staged.txt"] == "staged\n",
        "after: {got:?}"
    );
}

/// `review`: a session's changes as the owner reads them.
async fn review(h: &Harness, id: &str) -> Result<aide_proto::aide::session::v1::GetDiffResponse> {
    h.s().diff(&Principal::owner(), &GetDiffRequest { session_id: id.into(), ..Default::default() }).await
}

/// `oldRepo`: a test repository, its commit made an hour before.
fn old_repo(t: &tempfile::TempDir, name: &str) -> String {
    let d = t.path().join(name);
    std::fs::create_dir_all(d.join("sub")).unwrap();
    let ds = d.to_string_lossy().into_owned();
    let old = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(1)).to_string();
    let run = |args: &[&str]| {
        let o = std::process::Command::new("git")
            .args(args)
            .current_dir(&ds)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("GIT_AUTHOR_DATE", &old)
            .env("GIT_COMMITTER_DATE", &old)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
    };
    run(&["init", "-q"]);
    std::fs::write(d.join("a.txt"), "a\n").unwrap();
    std::fs::write(d.join("sub").join("b.txt"), "b\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-q", "-m", "init"]);
    ds
}

/// `commitIn`: a file committed some seconds from now: after the
/// session's start, which commit times tell to the second.
fn commit_in(repo: &str, name: &str, text: &str) {
    std::fs::write(Path::new(repo).join(name), text).unwrap();
    git_in(repo, &["add", "--", name]);
    let at = (jiff::Timestamp::now() + jiff::SignedDuration::from_secs(10)).to_string();
    let o = std::process::Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "-q", "-m", name])
        .current_dir(repo)
        .env("GIT_COMMITTER_DATE", at)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
}

/// TestReviewInPlaceSession (工单 #314).
#[tokio::test]
async fn review_in_place_session() {
    let h = harness(Limits::default_limits());
    let t = tempfile::tempdir().unwrap();
    let (repo, other) = (old_repo(&t, "repo"), old_repo(&t, "other"));
    let box_dir = t.path().join("box");
    std::fs::create_dir_all(&box_dir).unwrap();
    let bx = box_dir.to_string_lossy().into_owned();
    h.in_place_project("box", &bx);

    let id = h.start_in("box", "write a.txt hi\nsay done").await;
    h.wait(&id, IDLE).await;
    let e = review(&h, &id).await.unwrap_err();
    assert!(
        key(&e) == "review_not_git" && e.code == ErrorCode::FailedPrecondition && crate::text(&e).contains(&bx),
        "no repository: {e:?}"
    );

    let side = Path::new(&other).join("side.txt").to_string_lossy().into_owned();
    let new = Path::new(&repo).join("改动.txt").to_string_lossy().into_owned();
    h.send(&id, &format!("write {side} s\nwrite {new} new\nsay done")).await;
    h.wait(&id, IDLE).await;
    commit_in(&repo, "committed.txt", "c\n");
    let before = git_in(&repo, &["status", "--porcelain"]);
    let d = review(&h, &id).await.unwrap();
    assert!(
        crate::shown::same_path(&d.repository, &repo)
            && d.other_repositories.len() == 1
            && crate::shown::same_path(&d.other_repositories[0], &other),
        "repository {:?}, others {:?}",
        d.repository,
        d.other_repositories
    );
    assert!(
        d.stat.files_changed == 2
            && d.diff.contains("committed.txt")
            && d.diff.contains("+new")
            && !d.base_commit.is_empty(),
        "changes: {:?}\n{}",
        d.stat,
        d.diff
    );
    assert_eq!(git_in(&repo, &["status", "--porcelain"]), before, "the repository's index changed");
    let again = review(&h, &id).await.unwrap();
    assert_eq!(again.head_commit, d.head_commit, "read again");
    std::fs::write(Path::new(&repo).join("committed.txt"), "changed since\n").unwrap();
    assert_ne!(review(&h, &id).await.unwrap().head_commit, d.head_commit, "changed");

    // Another's session there stays unread to a client.
    let e = h.s().diff(&h.p, &GetDiffRequest { session_id: id.clone(), ..Default::default() }).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition, "a client: {e:?}");

    // The folder gone.
    for d in [&bx, &repo, &other] {
        std::fs::rename(d, format!("{d}-gone")).unwrap();
    }
    assert_eq!(key(&review(&h, &id).await.unwrap_err()), "review_folder_gone");
}

/// TestReviewInPlaceRepository.
#[tokio::test]
async fn review_in_place_repository() {
    let h = harness(Limits::default_limits());
    let t = tempfile::tempdir().unwrap();
    let (repo, other) = (old_repo(&t, "repo"), old_repo(&t, "other"));
    h.in_place_project("app", &repo);
    let side = Path::new(&other).join("side.txt").to_string_lossy().into_owned();
    let id = h.start_in("app", &format!("write feature.txt new\nwrite {side} s\nsay done")).await;
    h.wait(&id, IDLE).await;
    let d = review(&h, &id).await.unwrap();
    assert!(
        crate::shown::same_path(&d.repository, &repo) && d.stat.files_changed == 1 && d.diff.contains("feature.txt"),
        "{d:?}"
    );

    let fresh_dir = t.path().join("fresh");
    std::fs::create_dir_all(&fresh_dir).unwrap();
    let fresh = fresh_dir.to_string_lossy().into_owned();
    h.in_place_project("fresh", &fresh);
    let id = h.start_in("fresh", "write first.txt one\nsay done").await;
    h.wait(&id, IDLE).await;
    git_in(&fresh, &["init", "-q"]);
    let d = review(&h, &id).await.unwrap();
    assert!(d.stat.files_changed == 1 && d.diff.contains("+one"), "no commit yet: {d:?}");
    std::fs::write(fresh_dir.join(".git").join("HEAD"), "nonsense").unwrap();
    assert_eq!(key(&review(&h, &id).await.unwrap_err()), "review_git_failed", "a broken repository");
}

/// TestReviewSeesAChangeOfTheSameMoment: a file changed in the moment the
/// index was written, to the same size, is a change.
#[tokio::test]
async fn review_sees_a_change_of_the_same_moment() {
    let t = tempfile::tempdir().unwrap();
    let repo = old_repo(&t, "repo");
    git_in(&repo, &["config", "core.trustctime", "false"]);
    let (f, idx) = (Path::new(&repo).join("plc.txt"), Path::new(&repo).join(".git").join("index"));
    let at = SystemTime::now() - Duration::from_secs(60);
    let set_time = |p: &Path| std::fs::File::options().write(true).open(p).unwrap().set_modified(at).unwrap();
    std::fs::write(&f, "one\n").unwrap();
    set_time(&f);
    git_in(&repo, &["add", "plc.txt"]);
    git_in(&repo, &["-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "-q", "-m", "plc"]);
    std::fs::write(&f, "two\n").unwrap();
    set_time(&f);
    set_time(&idx);
    let since = SystemTime::now() + Duration::from_secs(3600);
    let d =
        crate::inplacediff::working_tree_diff(&Ctx::none(), &repo, since, &GetDiffRequest::default()).await.unwrap();
    assert!(d.diff.contains("+two"), "{d:?}");
}

/// TestReviewProjectNoLongerGit: a worktree session whose project's git is
/// gone says so, not that a snapshot is missing.
#[tokio::test]
async fn review_project_no_longer_git() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay done").await;
    h.wait(&id, IDLE).await;
    review(&h, &id).await.unwrap();
    let p = h.project_path("demo");
    std::fs::rename(Path::new(&p).join(".git"), Path::new(&p).join("git-gone")).unwrap();
    assert_eq!(key(&review(&h, &id).await.unwrap_err()), "review_not_git");
}

/// TestToolPlaces.
#[test]
fn tool_places() {
    let call = |kind: &str, sum: &str| aide_proto::aide::session::v1::ToolCall {
        kind: kind.into(),
        summary: sum.into(),
        ..Default::default()
    };
    let none: &[&str] = &[];
    for (tc, edits, dirs) in [
        (call("edit", "/w/a b/x.go"), &["/w/a b/x.go"][..], none),
        (call("edit", "/w/x.go, rel/y.go"), &["/w/x.go", "rel/y.go"][..], none),
        (call("edit", "Edit `/w/杂 七/x.go`"), &["/w/杂 七/x.go"][..], none),
        (call("edit", "Editing files"), none, none),
        (call("read", "/w/x.go"), none, none),
        (
            call("shell", r#"cd "/w/a b" && go test ./... ; git -C ../y status; git -c a.b=c log"#),
            none,
            &["/w/a b", "../y"][..],
        ),
        (call("shell", "cd - && cd $HOME && cd ~/x && echo abcd e"), none, none),
        (call("shell", "Set-Location -LiteralPath 'D:\\w'\ncd /d D:\\z"), none, &["D:\\w", "D:\\z"][..]),
        (call("other", r#"{"file_path":"/w/x.go","old_string":"a","new_string":"b"}"#), &["/w/x.go"][..], none),
        (call("other", r#"{"path":"/w/x.go"}"#), none, none),
        (call("other", r#"{"command":"cd sub; ls","workdir":"/w"}"#), none, &["/w", "sub"][..]),
    ] {
        let (e, d) = crate::inplacediff::tool_places(&tc);
        assert!(e == edits && d == dirs, "{} {:?}: {e:?} {d:?}, want {edits:?} {dirs:?}", tc.kind, tc.summary);
    }
}

/// TestBigBinaryDiffIsOnlyItsStat: a big binary's diff is only that it
/// differs; a small one's is its patch; the pages are the whole diff.
#[tokio::test]
async fn big_binary_diff_is_only_its_stat() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().to_string_lossy().into_owned();
    git_in(&dir, &["init", "-q"]);
    let write = |name: &str, b: &[u8]| {
        let p = t.path().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    };
    let noise = |n: usize| {
        let mut x = n as u64 | 1;
        let mut b: Vec<u8> = (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        b[0] = 0; // binary to git
        b
    };
    write("models/weights old.bin", &noise(3 << 20));
    write("readme.txt", b"one\n");
    git_in(&dir, &["add", "-A"]);
    git_in(&dir, &["commit", "-q", "-m", "base"]);
    let from = git_in(&dir, &["rev-parse", "HEAD"]);
    write("models/weights old.bin", &noise(2 << 20));
    write("icon.png", &noise(4 << 10));
    write("readme.txt", b"one\ntwo\n");
    write("data/新.bin", &noise(crate::diffbinary::BIG_BINARY as usize + 1));
    git_in(&dir, &["add", "-A"]);
    git_in(&dir, &["commit", "-q", "-m", "change"]);
    let to = git_in(&dir, &["rev-parse", "HEAD"]);

    let cmds = crate::diffbinary::diff_commands(&Ctx::none(), &dir, &[&from, &to]).await.unwrap();
    let (whole, more) = crate::workspace::git_pages(&dir, 0, MAX_DIFF, &cmds).await.unwrap();
    assert!(!more, "more");
    assert!(whole.len() <= 64 << 10, "the diff of two big binaries is {} bytes", whole.len());
    for want in [
        "+two",
        "diff --git a/icon.png b/icon.png",
        "GIT binary patch",
        "Binary files a/models/weights old.bin and b/models/weights old.bin differ",
    ] {
        assert!(whole.contains(want), "no {want:?} in\n{whole}");
    }
    assert!(
        whole.matches("GIT binary patch").count() == 1 && whole.matches("Binary files ").count() == 2,
        "one binary patch, two big binaries without:\n{whole}"
    );
    assert!(
        whole.contains("新.bin") || whole.contains(r"\346\226\260.bin"),
        "the big binary with a Chinese name:\n{whole}"
    );

    let (mut got, mut off) = (String::new(), 0u64);
    for i in 0.. {
        let (d, more) = crate::workspace::git_pages(&dir, off, 700, &cmds).await.unwrap();
        got += &d;
        off += d.len() as u64;
        if !more {
            break;
        }
        assert!(i < 10000, "no end");
    }
    assert_eq!(got.len(), whole.len(), "the pages");
    assert_eq!(got, whole);
}

/// TestDiffWithoutBigBinaryIsUnchanged.
#[tokio::test]
async fn diff_without_big_binary_is_unchanged() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().to_string_lossy().into_owned();
    git_in(&dir, &["init", "-q"]);
    git_in(&dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
    let from = git_in(&dir, &["rev-parse", "HEAD"]);
    std::fs::write(t.path().join("a.txt"), "a\n").unwrap();
    git_in(&dir, &["add", "-A"]);
    git_in(&dir, &["commit", "-q", "-m", "a"]);
    let to = git_in(&dir, &["rev-parse", "HEAD"]);
    let cmds = crate::diffbinary::diff_commands(&Ctx::none(), &dir, &[&from, &to]).await.unwrap();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].join(" "), format!("diff --binary {from} {to}"));
}

/// TestGoneSessionIsKeyed: a session the machine keeps not is keyed
/// session_not_found (工单 #297 #35).
#[tokio::test]
async fn gone_session_is_keyed() {
    let h = harness(Limits::default_limits());
    let req = aide_proto::aide::session::v1::ListEventsRequest {
        session_id: "s_gone_1".into(),
        limit: 1,
        ..Default::default()
    };
    let e = h.s().list_events(&h.p, &req).await.unwrap_err();
    assert!(
        key(&e) == "session_not_found"
            && e.code == ErrorCode::NotFound
            && crate::text(&e).contains("session s_gone_1 not found"),
        "{e:?}"
    );
}

#[path = "turnback_tests.rs"]
mod turnback_tests;

#[path = "kept_tests.rs"]
mod kept_tests;

/// Antigravity's sessions.
#[path = "antigravity_tests.rs"]
mod antigravity_tests;

/// Who may drive a session, and what it runs with.
#[cfg(unix)]
#[path = "drive_tests.rs"]
mod drive_tests;

/// A side chat beside a session.
#[path = "side_tests.rs"]
mod side_tests;

/// What a machine holds to.
#[path = "guards_tests.rs"]
mod guards_tests;
