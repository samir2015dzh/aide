//! rollback_test.go, rollbacklock_test.go, and what checkpoints_test.go
//! and rollbackplan_test.go keep of agents that can't roll back, ACP ones
//! and a restart (a child of tests_m33, for its helpers).

use super::*;
use crate::customagents::tests::fake_acp;

/// TestRollbackToAnEarlierTurn: rolling back puts the worktree and branch
/// where the turn left them, forgets the later turns (leaving a RolledBack
/// event after them), and the next turn starts a fresh agent conversation
/// that is told so.
#[tokio::test]
async fn rollback_to_an_earlier_turn() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write b.txt two\nsay 2").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write a.txt changed\nwrite c.txt three\nsay 3").await;
    h.wait(&id, IDLE).await;
    let first = h.n.st.turn_commit(&id, 1).unwrap();
    assert!(!first.is_empty(), "turn 1's commit");
    let third = h.n.st.turn_commit(&id, 3).unwrap();
    let starts = h.rec.count();
    let seen = MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
    h.s().mark_seen(&Principal::owner(), &seen).await.unwrap();

    let sess = h.rollback_to(&id, 1).await.unwrap();
    assert!(
        sess.status == IDLE
            && sess.progress.turn_count == 1
            && sess.provider_session_ref.is_empty()
            && sess.result == "1",
        "after the rollback: {sess:?}"
    );
    // The session's changes are turn 1's again, as Aide counts them from its base.
    let wt = h.s().ws_path(&id);
    let base = h.n.st.session(&id).unwrap().unwrap().base_commit;
    let want = crate::workspace::diff_stat(&wt, &base, &first).await.unwrap();
    let d = &sess.progress.diff_stat;
    assert_eq!(
        (d.files_changed, d.insertions, d.deletions),
        (want.files_changed, want.insertions, want.deletions),
        "diff stat"
    );
    assert_eq!(d.files_changed, 1, "a.txt alone");
    file_is(&wt, "a.txt", "one\n");
    file_is(&wt, "b.txt", "");
    file_is(&wt, "c.txt", "");
    let head = crate::workspace::resolve_ref(&Ctx::none(), &wt, &format!("refs/heads/{}", sess.branch)).await;
    assert_eq!(head.unwrap(), first, "the branch");
    assert_eq!(sess.seen.turns, 1, "seen after the rollback");
    assert_eq!(h.n.st.turn_commit(&id, 2).unwrap(), "", "turn 2 is still recorded");
    h.s().sync(crate::writer::WriteOp::default()).await.unwrap();
    let evs = h.events(&id);
    let rb = evs.iter().rev().find_map(|e| match &e.kind {
        Some(Kind::RolledBack(r)) => Some(r.clone()),
        _ => None,
    });
    let rb = rb.expect("a rolled back event");
    assert!(
        rb.turn == 1 && rb.last_turn == 3 && rb.commit == first && rb.discarded_commit == third && rb.by == "c_test",
        "rolled back event: {rb:?}"
    );

    h.send(&id, "write d.txt four\nsay 4").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.rec.count(), starts + 1, "starts");
    let spec = h.rec.spec(-1);
    assert!(
        spec.resume_ref.is_empty()
            && spec.prompt.contains("rolled back to the end of turn 1: turns 2 to 3 were discarded"),
        "the next turn's start: resume {:?}, prompt {:?}",
        spec.resume_ref,
        spec.prompt
    );
    let tc = h.last_turn(&id);
    assert!(tc.turn == 2 && !tc.is_error, "the next turn: {tc:?}");
    file_is(&wt, "d.txt", "four\n");
    h.stop_process(&id).await; // the next turn resumes the conversation, untold
    h.send(&id, "say 5").await;
    h.wait(&id, IDLE).await;
    let spec = h.rec.spec(-1);
    assert!(
        !spec.resume_ref.is_empty() && !spec.prompt.contains("rolled back"),
        "turn 3's start: resume {:?}, prompt {:?}",
        spec.resume_ref,
        spec.prompt
    );
}

/// TestRollbackToAMessage: a rollback can name its turn by the message that
/// began it (工单 #248): the message's event seq, which no rollback
/// renumbers as it does turns, so a page that has not caught up with a
/// rollback made elsewhere cannot roll back to another turn of that number.
#[tokio::test]
async fn rollback_to_a_message() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write b.txt two\nsay 2").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write c.txt three\nsay 3").await;
    h.wait(&id, IDLE).await;
    let prompts = || -> Vec<u64> {
        let evs = h.events(&id);
        evs.iter().filter(|e| matches!(e.kind, Some(Kind::UserMessage(_)))).map(|e| e.seq).collect()
    };
    let by = async |turn: u32, message_seq: u64| {
        let req = RollbackSessionRequest { session_id: id.clone(), turn, message_seq, ..Default::default() };
        h.s().rollback(&h.p, &req).await
    };
    let old = prompts();
    assert_eq!(old.len(), 3, "prompts: {old:?}");
    let e = by(1, old[1]).await.expect_err("a turn and a message");
    assert_eq!(e.code, ErrorCode::InvalidArgument, "a turn and a message: {e:?}");
    let e = by(0, old[1] - 1).await.expect_err("an event that is not a message");
    assert_eq!((key(&e).as_str(), e.code), ("target_missing", ErrorCode::FailedPrecondition), "{e:?}");
    let e = by(0, 1 << 40).await.expect_err("no such event");
    assert_eq!(key(&e), "target_missing", "{e:?}");

    // Before turn 3's prompt: turns 1 and 2 stay.
    assert_eq!(by(0, old[2]).await.unwrap().progress.turn_count, 2, "before turn 3's prompt");
    let e = by(0, old[2]).await.expect_err("a message whose turn was discarded");
    assert_eq!(key(&e), "target_missing", "{e:?}");

    // Turn 3 again, by another prompt: the old one still names nothing, the new one its turn.
    h.send(&id, "write d.txt four\nsay 4").await;
    h.wait(&id, IDLE).await;
    let now = prompts();
    let e = by(0, old[2]).await.expect_err("the discarded prompt after the turn's number came back");
    assert_eq!(key(&e), "target_missing", "{e:?}");
    assert_eq!(by(0, *now.last().unwrap()).await.unwrap().progress.turn_count, 2, "before the new turn 3's prompt");
    file_is(&h.s().ws_path(&id), "d.txt", "");
    // Before turn 1's prompt: every turn.
    assert_eq!(by(0, old[0]).await.unwrap().progress.turn_count, 0, "before the first prompt");
}

/// TestS07SlowRollbackDoesNotStallSessions: a rollback whose git is slow (a
/// big repository, a busy disk, git's own lock) does not hold the session's
/// lock meanwhile: the session reads, and every call that looks at all
/// sessions, go on (工单 #239 S-07).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_rollback_does_not_stall_sessions() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write a.txt two\nsay 2").await;
    h.wait(&id, IDLE).await;
    let l = h.s().live(&id).unwrap();
    // Every git process slot taken: the rollback's git waits.
    let slots = crate::workspace::all_git_slots().await;
    let (n, p, sid) = (h.n.clone(), h.p.clone(), id.clone());
    let back = tokio::spawn(async move {
        let req = RollbackSessionRequest { session_id: sid, turn: 1, ..Default::default() };
        n.sessions.rollback(&p, &req).await
    });
    let (l2, held) = (l.clone(), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let held2 = held.clone();
    let holding = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            if l2.mu.lock().unwrap().rollback.is_some() {
                held2.store(true, AtomicOrdering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    wait_for("the rollback under way", || held.load(AtomicOrdering::SeqCst)).await;
    holding.join().unwrap();
    let (n, p, sid) = (h.n.clone(), h.p.clone(), id.clone());
    let answered = tokio::task::spawn_blocking(move || {
        n.sessions.active_for("c_test");
        n.sessions.get(&p, &sid).unwrap();
    });
    let got = tokio::time::timeout(Duration::from_secs(10), answered).await;
    assert!(!back.is_finished(), "the rollback's git did not wait");
    drop(slots);
    got.expect("the sessions waited for the rollback's git").unwrap();
    back.await.unwrap().unwrap();
    assert_eq!(h.wait(&id, IDLE).await.progress.turn_count, 1, "after the rollback");
    h.send(&id, "say 3").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.turn == 2, "next turn: {tc:?}");
}

/// TestSL12RollbackRefusedWhileWarming: a rollback waits for no
/// prompt-cache warmup: it is refused while one runs, as an archive is,
/// instead of resetting the worktree and closing the agent process under it
/// (工单 #239 S-L12).
#[tokio::test]
async fn rollback_refused_while_warming() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write a.txt two\nsay 2").await;
    h.wait(&id, IDLE).await;
    let l = h.s().live(&id).unwrap();
    let (_tx, rx) = tokio::sync::watch::channel(false);
    {
        let mut st = l.mu.lock().unwrap();
        (st.warming, st.warm_done) = (true, Some(rx)); // as exec_warm_cache marks it
    }
    let e = h.rollback_to(&id, 1).await.expect_err("rolled back during a warmup");
    assert_eq!(key(&e), "turn_in_progress", "{e:?}");
    {
        let mut st = l.mu.lock().unwrap();
        (st.warming, st.warm_done) = (false, None);
    }
    h.rollback_to(&id, 1).await.unwrap();
}

/// TestRollbackKeepsACrashedTurnsFiles: aided goes down during turn 3, so
/// its files are never snapshotted: a rollback keeps those it made, and the
/// next turn's fresh conversation is told of them.
#[tokio::test]
async fn rollback_keeps_a_crashed_turns_files() {
    let mut h = previewed(&["write a.txt one\nsay 1", "write b.txt two\nsay 2"]).await;
    let id = h.id.clone();
    h.h.send(&id, "write new/c.txt three\nwrite staged.txt four\nwrite b.txt five\nsleep 60s").await;
    h.h.wait(&id, RUNNING_S).await;
    let b = Path::new(&h.wt).join("b.txt");
    wait_for("the turn's files", || std::fs::read_to_string(&b).is_ok_and(|t| t == "five\n")).await;
    h.git(&["add", "staged.txt"]);
    // The machine stops as it is, a turn running, and opens again.
    h.h.stop.cancel();
    h.h.n.shutdown().await;
    let dir = h.h._dir.path().to_path_buf();
    (h.h.n, h.h.stop) = open_at(&dir, Limits::default_limits(), h.h.rec.clone(), Vec::new());
    h.h.s().recover().unwrap();
    h.h.wait(&id, CRASHED).await;

    let p = h.preview(1).await;
    assert_eq!(shown(&p.changed), ["deleted b.txt (uncommitted)"], "changed");
    assert!(p.removed.is_empty(), "removed: {:?}", p.removed);
    assert_eq!(shown(&p.new_files), ["deleted new/c.txt (uncommitted)", "deleted staged.txt (uncommitted)"], "new");
    let before = h.files();
    h.back(1, "", false).await.unwrap(); // as an app without previews asks
    let after = h.files();
    as_previewed(&p, &before, &after, false);
    assert!(
        after["new/c.txt"] == "three\n" && after["staged.txt"] == "four\n" && after["a.txt"] == "one\n",
        "after the rollback: {after:?}"
    );
    let status = h.git(&["status", "--porcelain", "-uall"]);
    assert_eq!(status.lines().collect::<Vec<_>>(), ["?? new/c.txt", "?? staged.txt"], "git status");
    // The next turn's fresh conversation is told of them.
    h.finish("say 2").await;
    let prompt = h.h.rec.spec(-1).prompt;
    assert!(prompt.contains("untracked files made since, which were kept"), "the next turn's start: {prompt:?}");
}

/// `noRollbackProvider`: the fake agent, saying it can't roll back a
/// conversation.
struct NoRollback(&'static str);

#[async_trait::async_trait]
impl aide_provider::Provider for NoRollback {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_rollbacker(&self) -> Option<&dyn aide_provider::ConversationRollbacker> {
        Some(self)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl aide_provider::ConversationRollbacker for NoRollback {
    fn can_rollback_conversation(&self) -> (bool, String) {
        (false, self.0.into())
    }
}

/// TestCheckpointsRefusedWhenProviderCannotRollback: neither the files nor
/// the turns are touched for an agent that can't roll back.
#[tokio::test]
async fn checkpoints_refused_when_provider_cannot_rollback() {
    let fake = NoRollback("provider does not support conversation rollback; refusing file-only rollback");
    let h = harness_with(Limits::default_limits(), vec![("fake", Arc::new(fake))]);
    let id = h.start("write f.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write f.txt two\nsay 2").await;
    h.wait(&id, IDLE).await;

    let list = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    assert!(
        list.enabled && !list.can_rollback && list.rollback_refused_reason.contains("conversation rollback"),
        "{list:?}"
    );
    let e = h.rollback_to(&id, 1).await.expect_err("rolled back");
    assert!(
        e.code == ErrorCode::FailedPrecondition && crate::text(&e).contains("conversation rollback"),
        "refused with {e:?}"
    );
    file_is(&h.s().ws_path(&id), "f.txt", "two\n");
    assert_eq!(h.n.st.session(&id).unwrap().unwrap().progress.turn_count, 2);
}

/// The agent "gem", an ACP one, its conversations kept in state.
fn gem(state: &Path) -> Arc<dyn aide_provider::Provider> {
    let agent = aide_provider::acp::Agent {
        name: "gem".into(),
        command: "fakeacp".into(),
        args: vec!["acp".into()],
        env: vec![format!("FAKE_ACP_STATE={}", state.display())],
        ..Default::default()
    };
    let mut p = aide_provider::acp::Provider::new(agent, "");
    p.binary = fake_acp();
    Arc::new(p)
}

/// TestCheckpointsACPWorktreeRollback: an ACP agent's session in a worktree
/// rolls back too, its next turn a fresh conversation; in place, the place
/// explains the refusal and not the agent.
#[tokio::test]
async fn checkpoints_acp_worktree_rollback() {
    let state = tempfile::tempdir().unwrap();
    let h = harness_with(
        Limits::default_limits(),
        vec![("gem", gem(state.path())), ("fake", Arc::new(NoRollback("agent reason")))],
    );
    let id = h.start_agent("gem", "write a.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "write b.txt two\nsay 2").await;
    h.wait(&id, IDLE).await;
    let list = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    assert!(
        list.enabled && list.can_rollback && list.rollback_refused_reason.is_empty() && list.checkpoints.len() == 2,
        "ACP worktree checkpoints: {list:?}"
    );
    let sess = h.rollback_to(&id, 1).await.unwrap();
    assert!(sess.progress.turn_count == 1 && sess.provider_session_ref.is_empty(), "after the rollback: {sess:?}");
    file_is(&h.s().ws_path(&id), "b.txt", "");
    // The next turn is a fresh agent conversation (fakeacp counts its turns).
    h.send(&id, "history").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "history: 1 turns", "the turn after the rollback");
    h.s().archive(&h.p, &id).await.unwrap();

    // In place: the in-place reason, not the agent's, explains the refusal.
    let live = tempfile::tempdir().unwrap();
    crate::workspace::tests::test_repo_at(live.path(), &[]);
    h.in_place_project("live", &live.path().to_string_lossy());
    let id = h.start_in("live", "say hi").await;
    h.wait(&id, IDLE).await;
    let list = h.s().list_checkpoints(&h.p, &id).await.unwrap();
    assert!(!list.can_rollback && list.rollback_refused_reason.contains("in-place"), "in place: {list:?}");
}

/// TestCheckpointsACPApplyPatchRollback: a turn that patched files (added,
/// updated, deleted and moved ones) is undone whole, whatever kind of tool
/// the agent says its patch was.
#[tokio::test]
async fn checkpoints_acp_apply_patch_rollback() {
    let state = tempfile::tempdir().unwrap();
    let h = harness_with(Limits::default_limits(), vec![("gem", gem(state.path()))]);
    for kind in ["edit", "other"] {
        let first = "write keep.txt old\nwrite gone.txt bye\nwrite from.txt moved\nsay 1";
        let id = h.start_agent("gem", first).await;
        h.wait(&id, IDLE).await;
        let patch = format!(
            "patch {kind} add added.txt hello ;; update keep.txt new ;; delete gone.txt ;; move from.txt sub/to.txt\nsay 2"
        );
        h.send(&id, &patch).await;
        h.wait(&id, IDLE).await;
        let wt = h.s().ws_path(&id);
        // The patch was applied (else the rollback would prove nothing).
        for (name, want) in [
            ("added.txt", "hello\n"),
            ("keep.txt", "new\n"),
            ("gone.txt", ""),
            ("from.txt", ""),
            ("sub/to.txt", "moved\n"),
        ] {
            file_is(&wt, name, want);
        }
        let list = h.s().list_checkpoints(&h.p, &id).await.unwrap();
        assert!(list.can_rollback && list.checkpoints.len() == 2, "{kind}: {list:?}");
        assert!(list.checkpoints.iter().any(|c| c.turn == 2 && c.changed), "{kind}: the patch's turn: {list:?}");
        h.rollback_to(&id, 1).await.unwrap();
        for (name, want) in [
            ("added.txt", ""),
            ("keep.txt", "old\n"),
            ("gone.txt", "bye\n"),
            ("from.txt", "moved\n"),
            ("sub/to.txt", ""),
        ] {
            file_is(&wt, name, want);
        }
        h.s().archive(&h.p, &id).await.unwrap();
    }
}
