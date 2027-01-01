//! What waits when aided restarts and what comes of it.

use std::sync::atomic::AtomicBool;

use aide_proto::aide::session::v1::ForkSessionRequest;

use super::steer_tests::NoSteer;
#[cfg(unix)]
use super::steer_tests::{Answered, pass_on};
use super::*;

/// A machine kept in a folder, opened again as aided starts again.
struct Kept {
    dir: tempfile::TempDir,
    n: Arc<Machine>,
    stop: tokio_util::sync::CancellationToken,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.stop.cancel();
        self.n.close();
    }
}

impl Kept {
    /// One with project "demo" and the agent fake.
    fn new(lim: Limits, fake: Arc<dyn aide_provider::Provider>) -> Kept {
        let dir = tempfile::tempdir().unwrap();
        let demo = dir.path().join("demo");
        crate::workspace::tests::test_repo_at(&demo, &[]);
        let (n, stop) = open_at(dir.path(), lim, Arc::new(Recorder::default()), vec![("fake", fake)]);
        let path = demo.to_string_lossy().into_owned();
        n.st.put_project(&Project { id: "demo".into(), path, default_base_ref: "HEAD".into(), ..Default::default() })
            .unwrap();
        Kept { dir, n, stop }
    }

    fn repo(&self) -> String {
        self.dir.path().join("demo").to_string_lossy().into_owned()
    }

    /// aided restarts: the machine closes, and another opens on its store.
    async fn restart(&mut self, lim: Limits, fake: Arc<dyn aide_provider::Provider>) {
        self.stop.cancel();
        self.n.shutdown().await;
        (self.n, self.stop) = open_at(self.dir.path(), lim, Arc::new(Recorder::default()), vec![("fake", fake)]);
        self.n.sessions.recover().unwrap();
    }

    /// The sessions wait queued for memory (`memoryLow`) while low says so.
    fn memory_low(&self, low: Arc<AtomicBool>) {
        *self.n.sessions.memory_low.lock().unwrap() =
            Some(Arc::new(move || (low.load(AtomicOrdering::SeqCst), "test".into())));
    }

    async fn start(&self, prompt: &str) -> String {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "fake".into(),
            prompt: prompt.into(),
            idempotency_key: "k1".into(),
            ..Default::default()
        };
        self.n.sessions.start(&test_client(), &req).await.unwrap().session_id
    }

    async fn send(&self, id: &str, text: &str, cmid: &str) {
        self.n.sessions.send_with_id(&test_client(), id, text, &[], cmid, 1).await.unwrap();
    }

    fn status(&self, id: &str) -> EnumValue<SessionStatus> {
        self.n.sessions.get(&test_client(), id).unwrap().status
    }

    async fn wait(&self, id: &str, want: SessionStatus) {
        wait_for(&format!("{want:?}"), || self.status(id) == want).await;
    }

    fn events(&self, id: &str) -> Vec<SessionEvent> {
        self.n.st.events(id, 0, 1_000_000).unwrap()
    }

    /// What the agent said, once it said at least n things and is idle.
    async fn said(&self, id: &str, n: usize) -> Vec<String> {
        wait_for("the turn after the restart", || messages(&self.events(id)).len() >= n && self.status(id) == IDLE)
            .await;
        messages(&self.events(id))
    }

    /// Whether the session said a message was not delivered.
    fn undelivered_told(&self, id: &str) -> bool {
        self.events(id).iter().filter_map(error_of).any(|e| e.message.contains("not delivered because aided restarted"))
    }
}

/// TestS02UnstartedTurnOutlastsRestart: a session's first prompt, and a
/// message sent while it waited to start, outlast a restart of aided that
/// came before its agent got them: the turn starts again after the restart,
/// and a retry of the start or a resend of the message is the same one, not
/// lost.
#[tokio::test]
async fn unstarted_turn_outlasts_restart() {
    for queued in [true, false] {
        let rec = Arc::new(Recorder::default());
        if !queued {
            rec.set(0, None, true); // the agent never comes up
        }
        let mut k = Kept::new(Limits::default_limits(), rec);
        if queued {
            k.memory_low(Arc::new(AtomicBool::new(true)));
        }
        let id = k.start("say one").await;
        let want = if queued { SessionStatus::SESSION_STATUS_QUEUED } else { SessionStatus::SESSION_STATUS_PREPARING };
        k.wait(&id, want).await;
        k.send(&id, "say two", "m2").await;

        let rec = Arc::new(Recorder::default());
        k.restart(Limits::default_limits(), rec.clone()).await;
        assert_eq!(k.start("say one").await, id, "the start retried");
        k.send(&id, "say two", "m2").await;
        let said = k.said(&id, 1).await;
        let users: Vec<String> = k
            .events(&id)
            .iter()
            .filter_map(|e| match &e.kind {
                Some(Kind::UserMessage(u)) => Some(u.text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(said, ["one", "two"], "queued {queued}: users {users:?}");
        // One prompt, as before the agent started.
        assert_eq!(users, ["say one\n\nsay two"], "queued {queued}");
        assert_eq!(rec.count(), 1, "queued {queued}: starts after the restart");
    }
}

/// TestS02MessageDuringTurnResendableAfterRestart: a message that waited
/// for the turn under way when aided restarted is not delivered, as when
/// that turn fails: the session says so, and a resend of it is taken.
#[tokio::test]
async fn message_during_turn_resendable_after_restart() {
    let mut k = Kept::new(Limits::default_limits(), Arc::new(NoSteer));
    let id = k.start("hang").await;
    k.wait(&id, SessionStatus::SESSION_STATUS_RUNNING).await;
    k.send(&id, "say two", "m2").await;
    k.restart(Limits::default_limits(), Arc::new(NoSteer)).await;
    k.send(&id, "say two", "m2").await;
    assert_eq!(k.said(&id, 1).await, ["two"]);
    assert!(k.undelivered_told(&id), "not told: {:?}", k.events(&id));
}

/// TestS02MessageJoiningARetryResendableAfterRestart: a message that
/// started a turn's retry after a rate limit, taken while the retry waited
/// to start, is not lost when aided restarts before the retry ran: the
/// session says so, and a resend of it is taken.
#[tokio::test]
async fn message_joining_a_retry_resendable_after_restart() {
    let lim = retry_limits(BIG);
    let mut k = Kept::new(lim, Arc::new(Recorder::default()));
    let low = Arc::new(AtomicBool::new(false));
    k.memory_low(low.clone());
    let id = k.start(&format!("fail-times 1 {CAPACITY}")).await;
    let l = k.n.sessions.live(&id).unwrap();
    wait_for("a turn waiting to retry", || l.mu.lock().unwrap().retry_timer.is_some()).await;
    low.store(true, AtomicOrdering::SeqCst); // the retry waits queued
    k.send(&id, "say two", "m2").await;
    k.wait(&id, SessionStatus::SESSION_STATUS_QUEUED).await;
    k.restart(lim, Arc::new(Recorder::default())).await;
    k.send(&id, "say two", "m2").await;
    assert_eq!(k.said(&id, 1).await, ["two"]);
    assert!(k.undelivered_told(&id), "not told: {:?}", k.events(&id));
}

/// TestS02RecoverCleansStaleUnrecordedWorktree: if aided stops or crashes
/// after the worktree and branch are on disk but before the row says so,
/// recover cleans them and the session starts, instead of failing with
/// "file exists" (工单 #253).
#[tokio::test]
async fn recover_cleans_stale_unrecorded_worktree() {
    let mut k = Kept::new(Limits::default_limits(), Arc::new(Recorder::default()));
    k.memory_low(Arc::new(AtomicBool::new(true))); // held queued, so its branch stays unsaid
    let id = k.start("say ok").await;
    k.wait(&id, SessionStatus::SESSION_STATUS_QUEUED).await;
    k.n.sessions.ws().create(&crate::workspace::Ctx::default(), &k.repo(), "HEAD", &id).await.unwrap();
    k.restart(Limits::default_limits(), Arc::new(Recorder::default())).await;
    assert_eq!(k.said(&id, 1).await, ["ok"]);
}

/// TestS02ForkWaitingToStartOutlastsRestart: a fork waiting to start when
/// aided restarts starts after the restart as a fork still: its agent is
/// told what it branches from, as it would have been.
#[tokio::test]
async fn fork_waiting_to_start_outlasts_restart() {
    let mut k = Kept::new(Limits::default_limits(), Arc::new(Recorder::default()));
    let src = k.start("say one").await;
    k.wait(&src, IDLE).await;
    k.memory_low(Arc::new(AtomicBool::new(true))); // the fork waits queued
    let req =
        ForkSessionRequest { session_id: src.clone(), turn: 1, prompt: "say forked".into(), ..Default::default() };
    let id = k.n.sessions.fork(&test_client(), &req).await.unwrap().session_id;
    let rec = Arc::new(Recorder::default());
    k.restart(Limits::default_limits(), rec.clone()).await;
    wait_for("the fork's first turn", || rec.count() > 0 && k.status(&id) == IDLE).await;
    let p = rec.spec(0).prompt;
    assert!(
        p.contains(&format!("a fork of session {src}")) && p.ends_with("say forked"),
        "the fork's agent was given {p:?}"
    );
}

fn information(text: &str) -> MessageReceived {
    MessageReceived { message_id: format!("msg_{text}"), text: text.into(), ..Default::default() }
}

/// TestS02InformationWaitingOutlastsRestart: a message for information
/// only, waiting for the next turn, outlasts a restart of aided: the next
/// turn after it still takes it. Deleted, the session keeps none.
#[tokio::test]
async fn information_waiting_outlasts_restart() {
    let mut k = Kept::new(Limits::default_limits(), Arc::new(Recorder::default()));
    let id = k.start("say one").await;
    k.wait(&id, IDLE).await;
    let noted = information("say noted");
    let (_, d) = k.n.sessions.deliver_message(&test_client(), &id, "", "say noted", noted, &[], true).await.unwrap();
    assert_eq!(d, "queued");
    k.restart(Limits::default_limits(), Arc::new(Recorder::default())).await;
    k.n.sessions.send(&test_client(), &id, "say done", &[]).await.unwrap();
    assert_eq!(k.said(&id, 3).await, ["one", "noted", "done"]);
    k.n.sessions.delete(&Principal::owner(), &id).await.unwrap();
    let left = k.n.st.get(&fyi_key(&id)).unwrap();
    assert!(left.is_none(), "kept after the delete: {left:?}");
}

/// TestFYIWaitsForTheNextTurn: a message for information only starts no
/// turn: it waits, and the next turn, whoever's, takes it, as that turn's
/// asker's: the agent, still running, is given both.
#[tokio::test]
async fn fyi_waits_for_the_next_turn() {
    let h = harness(Limits::default_limits());
    let id = h.start("say hi").await;
    h.wait(&id, IDLE).await;
    let deliver = async |text: &str, fyi: bool| {
        h.s().deliver_message(&h.p, &id, "", text, information(text), &[], fyi).await.unwrap().1
    };
    assert_eq!(deliver("say noted", true).await, "queued");
    h.s().sync(WriteOp::default()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.last_status(&id) == IDLE && h.count(&id, is_turn_started) == 1, "an fyi started a turn");
    let l = h.s().live(&id).unwrap();
    assert_eq!(l.mu.lock().unwrap().fyi.len(), 1, "fyi waiting");
    let at = h.events(&id).last().unwrap().seq;
    h.mark.lock().unwrap().insert(id.clone(), at);
    assert_eq!(deliver("say done", false).await, "turn");
    h.wait(&id, IDLE).await;
    assert_eq!(messages(&h.events(&id)), ["hi", "noted", "done"]);
    let st = l.mu.lock().unwrap();
    assert!(st.fyi.is_empty() && st.asker == h.p.id(), "after the next turn: {:?}, asker {:?}", st.fyi, st.asker);
}

/// The fake agent whose processes are said to be of group pid.
#[cfg(unix)]
struct PidAgent(i32);

#[cfg(unix)]
struct PidSession(Arc<dyn aide_provider::Session>, i32);

#[cfg(unix)]
#[async_trait::async_trait]
impl aide_provider::Session for PidSession {
    async fn send(&self, input: aide_provider::Input) -> std::result::Result<(), aide_provider::Error> {
        self.0.send(input).await
    }
    async fn steer(&self, input: aide_provider::Input) -> std::result::Result<(), aide_provider::Error> {
        self.0.steer(input).await
    }
    fn pgid(&self) -> i32 {
        self.1
    }
    pass_on!(but pgid);
}

#[cfg(unix)]
#[async_trait::async_trait]
impl aide_provider::Provider for PidAgent {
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
        let s = aide_provider::fake::Provider.start(spec).await?;
        Ok(aide_provider::Started { session: Arc::new(PidSession(s.session, self.0)), events: s.events })
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// What the owner put off outlives a restart of aided: due at once when its
/// time passed meanwhile, else when it comes.
#[tokio::test]
async fn put_off_outlasts_restart() {
    let fake = || Arc::new(Recorder::default());
    let mut k = Kept::new(Limits::default_limits(), fake());
    let id = k.start("say one").await;
    k.wait(&id, IDLE).await;
    let later = |k: &Kept| k.n.sessions.get(&test_client(), &id).unwrap().later;

    put_off(&k.n, &id, Duration::from_millis(100));
    k.n.sessions.stop_laters(); // as aided ends
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!later(&k).due);
    k.restart(Limits::default_limits(), fake()).await;
    assert!(later(&k).due, "its time passed while aided was off");

    put_off(&k.n, &id, Duration::from_secs(2));
    k.restart(Limits::default_limits(), fake()).await;
    assert!(later(&k).is_set(), "not kept over the restart");
    wait_for("due after the restart", || later(&k).due).await;
}

/// A process of this user unrelated to any session, leading a group of its
/// own as a terminal's shell does; stopped when dropped.
#[cfg(unix)]
struct Bystander(std::process::Child);

#[cfg(unix)]
impl Drop for Bystander {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// TestS01RecoverSparesProcessesOfEndedAgents: an agent process that ended
/// (let go while idle, or stopped as aided shut down) is no longer the
/// session's: aided starting again kills nothing by its number, which
/// another process may have by then, and the stored row forgets it, as it
/// does one stored by an aided that kept it (工单 #239 S-01).
#[cfg(unix)]
#[tokio::test]
async fn recover_spares_processes_of_ended_agents() {
    use std::os::unix::process::CommandExt as _;
    for how in ["idle", "shutdown", "legacy row"] {
        let mut other = Bystander(std::process::Command::new("sleep").arg("300").process_group(0).spawn().unwrap());
        let pid = other.0.id() as i32;
        let mut lim = Limits::default_limits();
        if how == "idle" {
            lim.idle_process_ttl = Duration::from_millis(50);
        }
        let mut k = Kept::new(lim, Arc::new(PidAgent(pid)));
        let id = k.start("say one").await;
        k.wait(&id, IDLE).await;
        if how == "idle" {
            let l = k.n.sessions.live(&id).unwrap();
            wait_for("the idle process to go", || l.mu.lock().unwrap().sess.is_none()).await;
        }
        if how == "legacy row" {
            k.stop.cancel();
            k.n.sessions.close_processes().await;
            k.n.sessions.sync(crate::writer::WriteOp::default()).await.unwrap();
            let mut r = k.n.st.session(&id).unwrap().unwrap();
            (r.pgid, r.pgid_start) = (pid.into(), 0);
            k.n.st.with_db(|db| crate::store::put_session(db, &r)).unwrap();
        }
        k.restart(lim, Arc::new(PidAgent(pid))).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            other.0.try_wait().unwrap().is_none(),
            "{how}: recovery killed an unrelated process with the ended agent's number"
        );
        k.n.sessions.sync(crate::writer::WriteOp::default()).await.unwrap();
        assert_eq!(k.n.st.session(&id).unwrap().unwrap().pgid, 0, "{how}: the stored process group");
    }
}
