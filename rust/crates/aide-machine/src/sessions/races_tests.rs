//! The session races of 工单 #239, each its own Go file: askedtwice_test,
//! endingask_test, lateask_test, queuedarchive_test, overlapwait_test,
//! pausewall_test, sendctx_test, deletekv_test, deliverfiles_test,
//! startidem_test, streamretired_test, rpcroworder_test, roworder_test,
//! restartqueue_test and restartorder_test. What Go's hooks run is run by
//! the same hooks here; a hook that waits runs on a runtime of several
//! threads.

use std::sync::atomic::{AtomicBool, AtomicUsize};

use aide_provider::{Input, Provider, Question, QuestionItem, Started};
use futures_util::FutureExt as _;

use super::m35::WAITING;
use super::steer_tests::{Answered, pass_on};
use super::*;

/// Waits, on a thread of the runtime, until ok says true.
fn block_until(what: &str, mut ok: impl FnMut() -> bool) {
    tokio::task::block_in_place(|| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ok() {
            assert!(Instant::now() < deadline, "waiting for {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    });
}

/// Runs f to its end from a hook, which can't wait itself.
fn block_on<F: Future>(f: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(f))
}

fn hook(f: impl Fn() + Send + Sync + 'static) -> Option<Hook> {
    Some(Arc::new(f))
}

impl Harness {
    fn live(&self, id: &str) -> Arc<Live> {
        self.s().live(id).unwrap()
    }

    fn status_now(&self, id: &str) -> EnumValue<SessionStatus> {
        self.s().get(&self.p, id).unwrap().status
    }

    fn mark_now(&self, id: &str) {
        let at = self.events(id).last().map_or(0, |e| e.seq);
        self.mark.lock().unwrap().insert(id.into(), at);
    }

    async fn synced(&self) {
        self.s().sync(WriteOp::default()).await.unwrap();
    }
}

/// TestSL04TwoStartsOfWaitingTurnsKeepAskersApart: two starts of the turns
/// waiting messages from other askers wait for (as recover and the status
/// it sets each begin one) start one asker's turn: the second finds it
/// queued, and each asker's message has a turn of its own.
#[tokio::test]
async fn two_starts_of_waiting_turns_keep_askers_apart() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    h.stop_process(&id).await; // as after a restart: the next turn starts an agent process
    let l = h.live(&id);
    let from = |text: &str, by: &str| Message { by: by.into(), ..Message::text(text) };
    l.mu.lock().unwrap().asked = vec![from("say from a", "c_a"), from("say from b", "c_b")];
    let again = Arc::new(AtomicBool::new(false));
    let (s, l2, a) = (h.n.sessions.clone(), l.clone(), again.clone());
    *h.s().queued_hook.lock().unwrap() = hook(move || {
        if !a.swap(true, AtomicOrdering::SeqCst) {
            s.start_asked(&l2).now_or_never().expect("the second start waits");
        }
    });
    h.mark_now(&id);
    h.s().start_asked(&l).await;
    assert!(again.load(AtomicOrdering::SeqCst), "the first start queued nothing");
    *h.s().queued_hook.lock().unwrap() = None;
    wait_for("the waiting messages' turns", || {
        l.mu.lock().unwrap().asked.is_empty() && h.count(&id, is_turn_completed) >= 2 && h.status_now(&id) == IDLE
    })
    .await;
    h.synced().await;
    let users = h.user_texts(&id);
    assert!(
        !users.iter().any(|u| u.contains("from a") && u.contains("from b")),
        "two askers' messages in one turn: {users:?}"
    );
    assert_eq!(h.count(&id, is_turn_completed), 3, "{}", h.dump(&id));
}

/// TestSL02MessageAsAPausedTurnEndsIsNoAnswer: a message that comes as a
/// turn paused on a question is being stopped answers nothing: the question
/// goes with the turn, and the message is not taken as its answer, nor kept
/// spinning once the questions are gone.
#[tokio::test]
async fn message_as_a_paused_turn_ends_is_no_answer() {
    for dropped in [false, true] {
        let h = harness(Limits::default_limits());
        let id = h.start("ask Pick|Which one?|a,b").await;
        h.wait(&id, WAITING).await;
        let l = h.live(&id);
        // As stop_turn leaves it, before its finish_turn runs.
        l.mu.lock().unwrap().finishing = true;
        if dropped {
            h.s().drop_questions(&l); // finish_turn's first step
        }
        let sent = tokio::time::timeout(Duration::from_secs(10), h.s().send(&h.p, &id, "a", &[])).await;
        assert!(sent.is_ok(), "the message spun on a turn with no question left");
        h.synced().await;
        let answered = h
            .resolved(&id)
            .iter()
            .any(|r| r.resolution == aide_proto::aide::session::v1::QuestionResolution::QUESTION_RESOLUTION_ANSWERED);
        assert!(!answered, "the message answered the question of a turn being stopped:\n{}", h.dump(&id));
        let f = Failure::new(FailureKind::FAILURE_KIND_INTERRUPTED, "interrupted");
        let e = aide_provider::Event {
            kind: aide_provider::EventKind::TurnCompleted,
            is_error: true,
            text: f.message.clone(),
            failure: Some(f),
            ..Default::default()
        };
        h.s().finish_turn(&l, e, IDLE).await;
        h.wait(&id, IDLE).await;
    }
}

fn free_question(id: &str, header: &str, text: &str) -> Question {
    let item = QuestionItem {
        id: "q1".into(),
        header: header.into(),
        text: text.into(),
        allow_other: true,
        ..Default::default()
    };
    Question { id: id.into(), items: vec![item] }
}

/// TestSL05LateQuestionOfAnEndedTurnPausesNothing: a question the agent
/// process of an ended turn asks (its event read before the turn ended,
/// handled after) pauses no turn: the session stays idle, with no question
/// waiting.
#[tokio::test]
async fn late_question_of_an_ended_turn_pauses_nothing() {
    let h = harness(Limits::default_limits());
    let id = h.start("ask Pick|Which one?|a,b").await;
    h.wait(&id, WAITING).await;
    let l = h.live(&id);
    let ps = l.mu.lock().unwrap().sess.clone().unwrap();
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    h.s().ask(&l, &ps, free_question("late", "Again", "Which one?")).await;
    h.synced().await;
    let st = l.mu.lock().unwrap();
    assert!(st.row.status == IDLE && st.questions.is_empty(), "{:?}, waiting: {:?}", st.row.status, st.questions);
}

/// TestSL11OverlappingQuestionsShiftTheTurnOnce: questions waiting at the
/// same time take the turn's time once: the turn counts the time no
/// question waited, not each question's wait added up.
#[tokio::test]
async fn overlapping_questions_shift_the_turn_once() {
    let h = harness(Limits::default_limits());
    let id = h.start("ask Pick|Which one?|a,b").await;
    h.wait(&id, WAITING).await;
    let l = h.live(&id);
    let ps = l.mu.lock().unwrap().sess.clone().unwrap();
    h.s().ask(&l, &ps, free_question("second", "Also", "And?")).await;
    let now = SystemTime::now();
    let (started, ids) = {
        let mut st = l.mu.lock().unwrap();
        assert_eq!(st.questions.len(), 2, "questions waiting");
        // The first has waited ten seconds, the second (asked meanwhile)
        // five.
        st.questions[0].since = now - Duration::from_secs(10);
        st.questions[1].since = now - Duration::from_secs(5);
        (st.turn_started, [st.questions[1].q.question_id.clone(), st.questions[0].q.question_id.clone()])
    };
    for q in ids {
        let req = aide_proto::aide::session::v1::AnswerQuestionRequest {
            session_id: id.clone(),
            question_id: q,
            decline: true,
            ..Default::default()
        };
        h.s().answer_question(&Principal::owner(), &req).await.unwrap();
    }
    let shift = l.mu.lock().unwrap().turn_started.duration_since(started).unwrap();
    let most = Duration::from_secs(10) + SystemTime::now().duration_since(now).unwrap();
    assert!(
        shift >= Duration::from_secs(10) && shift <= most,
        "the turn's start moved {shift:?} for ten seconds of questions"
    );
}

/// TestSL03ArchiveAsAMessageIsQueuedKeepsIt: a message taken for a new
/// agent process is queued at once: an archive that comes before its turn
/// starts finds a turn in progress, and does not drop the message its
/// sender was told was taken.
#[tokio::test]
async fn archive_as_a_message_is_queued_keeps_it() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    h.stop_process(&id).await; // the next message starts a new agent process
    let refused = Arc::new(StdMutex::new(None));
    let (s, p, i, r) = (h.n.sessions.clone(), h.p.clone(), id.clone(), refused.clone());
    *h.s().queued_hook.lock().unwrap() = hook(move || {
        // A refusal comes at once; what goes on to archive waits.
        *r.lock().unwrap() = Some(s.archive(&p, &i).now_or_never().is_some_and(|x| x.is_err()));
    });
    h.send(&id, "say two").await;
    *h.s().queued_hook.lock().unwrap() = None;
    assert_eq!(*refused.lock().unwrap(), Some(true), "archived with the message it had just taken queued");
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).turn, 2, "the message's turn did not run:\n{}", h.dump(&id));
}

/// TestM01PauseEndsByTheWallClock: a pause until a time ends at that time
/// by the wall clock, though its timer runs late (the computer slept): a
/// session starts once the time is past, and the status shows the agent
/// resumed.
#[tokio::test]
async fn pause_ends_by_the_wall_clock() {
    use aide_identity::pb::SetAgentPaused;
    let h = harness(Limits::default_limits());
    let at = SystemTime::now() + BIG;
    let c = SetAgentPaused {
        agent: "fake".into(),
        paused: true,
        resume_at: MessageField::some(crate::checks::timestamp(at)),
        ..Default::default()
    };
    h.n.set_agent_paused(&c).unwrap();
    // The hour went by while the computer slept: the time is past, its
    // timer still has the hour to go.
    h.n.pause_until_for_test("fake", SystemTime::now() - Duration::from_secs(60));
    let id = h.start("say hello").await;
    h.wait(&id, IDLE).await;
    let a = h.n.status().agents.into_iter().find(|a| a.name == "fake").unwrap();
    assert!(!a.pause.is_set() && a.auto_resumed_at.is_set(), "pause {:?}, resumed {:?}", a.pause, a.auto_resumed_at);
}

/// `slowSendCtx`: the fake agent whose send takes a while, saying as one is
/// under way.
struct SlowSend(tokio::sync::mpsc::Sender<()>);

struct SlowSendSession(Arc<dyn aide_provider::Session>, tokio::sync::mpsc::Sender<()>);

#[async_trait::async_trait]
impl aide_provider::Session for SlowSendSession {
    async fn send(&self, input: Input) -> std::result::Result<(), aide_provider::Error> {
        let _ = self.1.try_send(());
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.0.send(input).await
    }
    async fn steer(&self, input: Input) -> std::result::Result<(), aide_provider::Error> {
        self.0.steer(input).await
    }
    pass_on!();
}

#[async_trait::async_trait]
impl Provider for SlowSend {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        let s = aide_provider::fake::Provider.start(spec).await?;
        Ok(Started { session: Arc::new(SlowSendSession(s.session, self.0.clone())), events: s.events })
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestS06CallerGoneDuringSendKeepsTheTurn: a caller that goes away while
/// its message is handed to the agent does not crash the turn the message
/// started: the session keeps it going.
#[tokio::test]
async fn caller_gone_during_send_keeps_the_turn() {
    let (tx, mut sending) = tokio::sync::mpsc::channel(1);
    let h = harness_with(Limits::default_limits(), vec![("slow", Arc::new(SlowSend(tx)))]);
    let id = h.start_agent("slow", "say one").await;
    h.wait(&id, IDLE).await;
    h.mark_now(&id);
    tokio::select! {
        r = h.s().send(&h.p, &id, "say two", &[]) => panic!("sent before the agent took it: {r:?}"),
        _ = sending.recv() => {} // the caller's connection drops
    }
    let sess = h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.result == "two" && !sess.progress.last_failure.is_set(), "turn {tc:?}\n{}", h.dump(&id));
}

/// TestSL10DeleteForgetsWaitingMessages: deleting a session removes what
/// the store kept of its messages that waited for a turn of their own, as
/// of its other per-session entries.
#[tokio::test]
async fn delete_forgets_waiting_messages() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    let l = h.live(&id);
    {
        let mut st = l.mu.lock().unwrap();
        st.asked = vec![Message { by: "c_other".into(), ..Message::text("from another agent") }];
        h.s().save_asked(&mut st, &id); // as deliver_message stores one during a turn
        st.asked.clear();
        h.s().save_asked(&mut st, &id); // and its turn took it
    }
    assert!(h.n.st.get(&asked_key(&id)).unwrap().is_some(), "nothing stored");
    h.s().delete(&Principal::owner(), &id).await.unwrap();
    let left = h.n.st.get(&asked_key(&id)).unwrap();
    assert!(left.is_none(), "kept after the delete: {left:?}");
}

/// TestSL08UntakenDeliveryKeepsNoFiles: an agent's message the session does
/// not take keeps none of its files, as a message sent by a client does
/// not; nor is the client's id kept, so that it may send again.
#[tokio::test]
async fn untaken_delivery_keeps_no_files() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    let l = h.live(&id);
    let (rolled, rx) = tokio::sync::watch::channel(false);
    l.mu.lock().unwrap().rollback = Some(rx); // a rollback under way: the message waits for it
    let pic = [Attachment { name: "pic.png".into(), data: png(), ..Default::default() }];
    let short = Duration::from_millis(50); // its caller gives up
    let rec = MessageReceived { message_id: "msg_1".into(), text: "see".into(), ..Default::default() };
    let r = crate::call::cut_after(short, h.s().deliver_message(&h.p, &id, "", "see", rec, &pic, false)).await;
    assert!(r.is_err(), "delivered");
    assert_eq!(h.attachment_dirs(&id), 0, "an untaken message left attachments");
    let r = crate::call::cut_after(short, h.s().send_with_id(&h.p, &id, "see", &pic, "cm_1", 1)).await;
    assert!(r.is_err(), "sent");
    assert_eq!(h.attachment_dirs(&id), 0, "an untaken message left attachments");
    assert!(!h.n.st.reserve_sent_message(&h.p.id(), &id, "cm_1", 1).unwrap(), "a resend would be told it was taken");
    l.mu.lock().unwrap().rollback = None;
    drop(rolled);
}

/// A call whose caller goes away as it is made goes on to its end, as Go's
/// handlers do: the session it starts is stored whole and started.
#[tokio::test]
async fn call_outlives_its_caller() {
    let h = harness(Limits::default_limits());
    let (n, p) = (h.n.clone(), h.p.clone());
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "say one".into(),
        title: "Named".into(),
        ..Default::default()
    };
    let gone = crate::call::outlives(async move { n.rpc_start_session(p, req).await }).now_or_never();
    assert!(gone.is_none(), "started at once");
    wait_for("the session's turn", || {
        h.s().all_live().first().is_some_and(|l| h.count(&l.id, is_turn_completed) == 1 && h.status_now(&l.id) == IDLE)
    })
    .await;
}

/// `gatedInfo`: the fake agent whose checks wait until four of them are
/// there, or a while passed.
struct GatedInfo(Arc<tokio::sync::Semaphore>, Arc<Recorder>);

#[async_trait::async_trait]
impl Provider for GatedInfo {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        self.0.add_permits(1);
        let all = tokio::time::timeout(Duration::from_millis(500), self.0.acquire_many(4)).await;
        drop(all);
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        self.1.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestS03OverlappingStartsWithOneKeyMakeOneSession: starts with one
/// idempotency key that overlap (a client's retry after a timeout, while
/// the first is still being made) make one session: the later ones wait for
/// the first and get its session. They are held where the start checks the
/// agent, between the key's check and its store.
#[tokio::test]
async fn overlapping_starts_with_one_key_make_one_session() {
    let rec = Arc::new(Recorder::default());
    let gated = GatedInfo(Arc::new(tokio::sync::Semaphore::new(0)), rec.clone());
    let h = harness_with(Limits::default_limits(), vec![("gated", Arc::new(gated))]);
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "gated".into(),
        prompt: "say one".into(),
        idempotency_key: "k".into(),
        ..Default::default()
    };
    let start = || async { h.s().start(&h.p, &req).await.unwrap().session_id };
    let (a, b, c, d) = tokio::join!(start(), start(), start(), start());
    assert!(a == b && a == c && a == d, "one key, sessions {a} {b} {c} {d}");
    h.wait(&a, IDLE).await;
    assert_eq!(rec.count(), 1, "agents started");
}

/// TestSL07FollowOfAJustArchivedSessionEnds: a follow stream that finds a
/// session live as it is being archived, and subscribes after the archive's
/// status went out, ends with what is stored (its archived status last): it
/// does not wait on a session that sends nothing more.
#[tokio::test]
async fn follow_of_a_just_archived_session_ends() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    let l = h.live(&id);
    h.s().archive(&h.p, &id).await.unwrap();
    // As the stream found it: live, before the archive retired it.
    h.s().mu.lock().unwrap().insert(id.clone(), l.clone());
    let mut rx = follow(&h, &id, false);
    let mut last = EnumValue::from(0);
    let mut retired = false;
    let ended = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(e) = rx.recv().await {
            if !retired {
                h.s().mu.lock().unwrap().remove(&id);
                retired = true;
            }
            if let Some(st) = status_of(&e.unwrap()) {
                last = st;
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the stream waits on an archived session");
    assert_eq!(last, ARCHIVED, "the last status");
}

/// `modal`: the fake agent offering a session mode, its own default.
struct Modal;

#[async_trait::async_trait]
impl Provider for Modal {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        let mut i = aide_provider::fake::Provider.discover(c).await;
        i.modes = vec![aide_provider::Mode { id: "plan".into(), name: "Plan".into() }];
        i.own.mode = "plan".into();
        i
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestSL06RowChangedAsTheSessionIsArchivedStaysArchived: a rename, a mode
/// change or what the owner saw, stored as the session is archived, does
/// not store the session's row as it was before: the store keeps it
/// archived, and aided starting again does not bring it back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_changed_as_the_session_is_archived_stays_archived() {
    let owner = Principal::owner();
    for rpc in ["rename", "mode", "seen"] {
        let h = harness_with(Limits::default_limits(), vec![("modal", Arc::new(Modal))]);
        let id = h.start_agent("modal", "say one").await;
        h.wait(&id, IDLE).await;
        h.stop_process(&id).await; // a mode is changed without a running agent
        let fired = Arc::new(AtomicBool::new(false));
        let (s, i, f) = (h.n.sessions.clone(), id.clone(), fired.clone());
        *h.s().storing_hook.lock().unwrap() = hook(move || {
            if !f.swap(true, AtomicOrdering::SeqCst) {
                block_on(s.archive(&Principal::owner(), &i)).unwrap();
            }
        });
        let res = match rpc {
            "rename" => h.s().rename(&owner, &id, "renamed").await,
            "mode" => h.s().set_mode(&owner, &id, "plan").await,
            _ => {
                let req = MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
                h.s().mark_seen(&owner, &req).await
            }
        };
        assert!(fired.load(AtomicOrdering::SeqCst), "the {rpc} stored nothing");
        h.synced().await;
        let r = h.n.st.session(&id).unwrap().unwrap();
        assert_eq!(r.status, ARCHIVED, "stored after the {rpc} ({res:?})");
        assert!(rpc != "rename" || res.is_ok() && r.title == "renamed", "rename: {res:?}, stored {:?}", r.title);
    }
}

/// TestSL06DiffStatStoresNoOlderRow: the row a diff stat refresh stores is
/// the session's as it is when stored, in order with its events: a copy
/// taken before an event that changed the row is not stored after it,
/// putting the stored row back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diff_stat_stores_no_older_row() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    let l = h.live(&id);
    wait_for("the turn's own refresh", || !l.mu.lock().unwrap().stat_running).await;
    h.synced().await;
    let emitted = Arc::new(AtomicBool::new(false));
    // The refresh runs on threads of its own: the test's may be held by
    // the janitor, waiting for the sessions the test holds.
    let own = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let emit = {
        let held = h.s().mu.lock().unwrap(); // the refresh is held before it stores: it looks for the live session
        {
            let _in = own.enter();
            h.s().refresh_diff_stat(&l);
        }
        block_until("the refresh to take its copy", || !l.mu.lock().unwrap().stat_running);
        l.mu.lock().unwrap().row.title = "newer".into();
        let (s, l2, done) = (h.n.sessions.clone(), l.clone(), emitted.clone());
        let emit = std::thread::spawn(move || {
            s.emit(&l2, event(Kind::Error(Box::new(ErrorEvent { message: "a change".into(), ..Default::default() }))));
            done.store(true, AtomicOrdering::SeqCst);
        });
        block_until("the event, or the refresh holding the event order", || {
            emitted.load(AtomicOrdering::SeqCst) || l.emit_mu.try_lock().is_err()
        });
        drop(held);
        emit
    };
    tokio::task::block_in_place(|| emit.join().unwrap());
    wait_for("the event order let go", || l.emit_mu.try_lock().is_ok()).await;
    h.synced().await;
    tokio::time::sleep(Duration::from_millis(50)).await; // a refresh that stored late
    h.synced().await;
    assert_eq!(h.n.st.session(&id).unwrap().unwrap().title, "newer");
    own.shutdown_background();
}

/// The interrupt a hook sends session id, waiting until it ended the turn.
fn interrupt_and_wait(s: &Arc<Sessions>, p: &Principal, l: &Arc<Live>) {
    s.interrupt_session(p, &l.id).unwrap();
    block_until("the interrupt to end the turn", || l.mu.lock().unwrap().row.status == IDLE);
}

/// TestSL03InterruptAsATurnIsRequeuedStopsIt: an interrupt that comes as a
/// turn is queued to start again (its retry after a rate limit, or its
/// re-run in a fresh agent session) stops it: the turn ends once,
/// interrupted, and does not run again over the interrupt.
///
/// TestInterruptAsDispatchStartsARequeuedTurnStopsIt: so does one that
/// comes as dispatch takes the requeued turn to start (it found it queued,
/// and made it preparing), before an agent starts, and no empty turn runs
/// over it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupt_as_a_turn_is_requeued_stops_it() {
    for (retry, dispatching) in [(true, false), (false, false), (true, true), (false, true)] {
        let what = format!("retry {retry}, as dispatch takes it {dispatching}");
        let h = harness(retry_limits(BIG));
        let id = if retry {
            let id = h.start(&format!("fail-times 1 {CAPACITY}")).await;
            h.wait_retry(&id).await;
            id
        } else {
            let id = h.start("say one").await;
            h.wait(&id, IDLE).await;
            h.stop_process(&id).await;
            id
        };
        // The fresh re-run is the second start: the message's, whose resume
        // is refused, the first.
        let fire_at = if retry { 1 } else { 2 };
        let l = h.live(&id);
        let starts = h.rec.count();
        let (calls, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let (s, p, l2, c, d) = (h.n.sessions.clone(), h.p.clone(), l.clone(), calls.clone(), done.clone());
        if dispatching {
            *h.s().preparing_hook.lock().unwrap() = Some(Arc::new(move |sid: &str| {
                if sid == l2.id && c.fetch_add(1, AtomicOrdering::SeqCst) + 1 == fire_at {
                    // dispatch holds its lock here: the interrupt only marks
                    // the start stopped, and prepare ends it.
                    s.interrupt_session(&p, sid).unwrap();
                    d.store(true, AtomicOrdering::SeqCst);
                }
            }));
        } else {
            *h.s().queued_hook.lock().unwrap() = hook(move || {
                if c.fetch_add(1, AtomicOrdering::SeqCst) + 1 == fire_at {
                    interrupt_and_wait(&s, &p, &l2);
                    d.store(true, AtomicOrdering::SeqCst);
                }
            });
        }
        // The turn before may be dispatching still, and would take the one
        // queued again before the interrupt comes: kept from it until then,
        // once the message's own start, if any, is dispatched.
        let held = (!dispatching).then(|| {
            let (s, d, c, l, (tx, rx)) =
                (h.n.sessions.clone(), done.clone(), calls.clone(), l.clone(), std::sync::mpsc::channel());
            let t = std::thread::spawn(move || {
                block_until("the start", || {
                    retry || c.load(AtomicOrdering::SeqCst) > 0 && l.mu.lock().unwrap().row.status != QUEUED
                });
                let _g = s.dispatch_mu.lock().unwrap();
                let _ = tx.send(());
                block_until("the interrupt", || d.load(AtomicOrdering::SeqCst));
            });
            if retry {
                rx.recv().unwrap();
            }
            t
        });
        // The first starts the retry now.
        h.send(&id, if retry { "say two" } else { "refuse-resume\nsay resumed" }).await;
        wait_for("the interrupt as the turn is queued again", || done.load(AtomicOrdering::SeqCst)).await;
        if let Some(t) = held {
            t.join().unwrap();
        }
        h.wait(&id, IDLE).await;
        // What goes on past the interrupt: the requeue, a start.
        wait_for("the starts to end", || h.s().preparing.is_empty()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.wait(&id, IDLE).await;
        h.synced().await;
        let (ran, ended) = (h.rec.count() - starts, h.count(&id, is_turn_completed));
        // The retry never starts; the fresh re-run neither, after the start
        // whose resume was refused.
        let want = if retry { (0, 1) } else { (1, 2) };
        assert_eq!((ran, ended), want, "{what}: starts and turns completed\n{}", h.dump(&id));
        assert_eq!(h.last_status(&id), IDLE, "{what}");
    }
}

/// TestRestartJoinedMessageRecordedBeforeTheInterrupt239: a message that
/// joins a turn being restarted (the one that starts its retry after a rate
/// limit, or one that comes while the retry waits to start) is recorded in
/// that turn, before an interrupt that comes right then ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_joined_message_recorded_before_the_interrupt() {
    for retry in [true, false] {
        let h = harness(retry_limits(BIG));
        let id = h.start(&format!("fail-times 1 {CAPACITY}")).await;
        h.wait_retry(&id).await;
        let l = h.live(&id);
        let fired = Arc::new(AtomicBool::new(false));
        let (s, p, l2, f) = (h.n.sessions.clone(), h.p.clone(), l.clone(), fired.clone());
        let interrupt = hook(move || {
            if !f.swap(true, AtomicOrdering::SeqCst) {
                interrupt_and_wait(&s, &p, &l2);
            }
        });
        let text = if retry { "say two" } else { "say three" };
        if retry {
            *h.s().queued_hook.lock().unwrap() = interrupt;
        } else {
            *h.s().joining_hook.lock().unwrap() = interrupt;
            let sent = AtomicBool::new(false);
            let (s, p, i) = (h.n.sessions.clone(), h.p.clone(), id.clone());
            // The retry is queued: a message joins it.
            *h.s().queued_hook.lock().unwrap() = hook(move || {
                if !sent.swap(true, AtomicOrdering::SeqCst) {
                    block_on(s.send(&p, &i, "say three", &[])).unwrap();
                }
            });
        }
        h.send(&id, "say two").await; // it starts the retry now
        assert!(fired.load(AtomicOrdering::SeqCst), "the interrupt never came");
        h.wait(&id, IDLE).await;
        h.synced().await;
        let evs = h.events(&id);
        let msg = evs
            .iter()
            .filter(|e| matches!(&e.kind, Some(Kind::UserMessage(u)) if u.text.contains(text)))
            .map(|e| e.seq)
            .next_back();
        let done = evs.iter().find(|e| is_turn_completed(e)).map(|e| e.seq);
        assert!(
            msg.is_some() && done.is_some() && msg < done,
            "{text:?} recorded at {msg:?}, the interrupted turn completed at {done:?}:\n{}",
            h.dump(&id)
        );
        assert_eq!(h.count(&id, is_turn_completed), 1, "{}", h.dump(&id));
    }
}
