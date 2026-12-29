//! M3.6's tests that run sessions with aide-provider's fake agent:
//! batch273_test's receipts and news outbox, receipts277_test,
//! crashnews_test, feed_test's TestWatchResumes and work_test's pulls.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aide_proto::aide::inbox::v1::{Address, Message, SessionNews};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::receipt_recipient::State;
use aide_proto::aide::session::v1::unfinished_reason::Kind as Why;
use aide_proto::aide::session::v1::{
    FailureKind, ReceiptDelivery, Session, SessionEvent, SessionStatus, StartSessionRequest, TurnUnfinished,
};
use buffa::{EnumValue, MessageField};

use crate::machine::{Config, Machine, Providers};
use crate::news::SendError;
use crate::sessions::Limits;
use crate::sessions::Principal;
use crate::store::Project;

const IDLE: SessionStatus = SessionStatus::SESSION_STATUS_IDLE;

/// `postbox`: the post office as the news outbox sees it.
#[derive(Default)]
struct Postbox {
    mu: Mutex<Box_>,
}

#[derive(Default)]
struct Box_ {
    sent: Vec<Message>,
    /// The post office can't be reached (the machine is offline).
    down: bool,
    /// The calls to hand one over.
    tries: usize,
}

impl Postbox {
    fn send(&self, m: Message) -> Result<(), SendError> {
        let mut b = self.mu.lock().unwrap();
        b.tries += 1;
        if b.down {
            return Err(SendError::NotConnected);
        }
        if !b.sent.iter().any(|x| x.message_id == m.message_id) {
            b.sent.push(m); // the post office keeps one message id once
        }
        Ok(())
    }

    fn set_down(&self, down: bool) {
        self.mu.lock().unwrap().down = down;
    }

    fn tries(&self) -> usize {
        self.mu.lock().unwrap().tries
    }

    fn news(&self, id: &str) -> Vec<SessionNews> {
        let b = self.mu.lock().unwrap();
        b.sent.iter().filter_map(|m| m.session_news.as_option()).filter(|n| n.session_id == id).cloned().collect()
    }

    fn sent_text(&self, id: &str, i: usize) -> String {
        let b = self.mu.lock().unwrap();
        let mut it = b.sent.iter().filter(|m| m.session_news.as_option().is_some_and(|n| n.session_id == id));
        it.nth(i).map(|m| m.text.clone()).unwrap_or_default()
    }

    fn last_to(&self) -> String {
        let b = self.mu.lock().unwrap();
        b.sent.last().and_then(|m| m.to.as_option()).map(|a| a.inbox.clone()).unwrap_or_default()
    }

    /// `waitNews`: the news of session id once n of them came.
    async fn wait_news(&self, id: &str, n: usize) -> Vec<SessionNews> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let got = self.news(id);
            if got.len() >= n {
                // No more follow.
                tokio::time::sleep(Duration::from_millis(200)).await;
                let got = self.news(id);
                assert_eq!(got.len(), n, "news of {id}: {got:?}");
                return got;
            }
            assert!(Instant::now() < deadline, "news of {id}: {} of {n}: {got:?}", got.len());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

struct Harness {
    dir: tempfile::TempDir,
    n: Arc<Machine>,
    p: Principal,
    stop: tokio_util::sync::CancellationToken,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.cancel();
        self.n.close();
    }
}

/// `testClient`: a client allowed everything.
fn test_client() -> Principal {
    let g = aide_identity::pb::Grant {
        grant_id: "g_test".into(),
        client_id: "c_test".into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        ..Default::default()
    };
    Principal::client("c_test", g)
}

fn open(dir: &std::path::Path, lim: Limits) -> Arc<Machine> {
    open_with(dir, lim, Vec::new())
}

fn open_with(
    dir: &std::path::Path,
    mut lim: Limits,
    extra: Vec<(&str, Arc<dyn aide_provider::Provider>)>,
) -> Arc<Machine> {
    if lim.idle_process_ttl.is_zero() {
        lim.idle_process_ttl = Duration::from_secs(3600);
    }
    let mut ps = Providers::new();
    ps.insert("fake".into(), Arc::new(aide_provider::fake::Provider));
    for (k, v) in extra {
        ps.insert(k.into(), v);
    }
    let n = Machine::open_for_test(Config {
        data_dir: dir.to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        providers: ps,
        limits: lim,
        ..Default::default()
    })
    .unwrap();
    // The audit log, as Open opens it.
    n.audit.open(&dir.join("audit"), Some(n.key.clone())).unwrap();
    n.shared()
}

/// The outbox hands news to pb, retrying every 10 ms.
fn post_to(n: &Machine, pb: &Arc<Postbox>) {
    let pb = pb.clone();
    *n.m3_6.news_out.send.lock().unwrap() = Some(Arc::new(move |m| {
        let r = pb.send(m);
        Box::pin(async move { r })
    }));
    *n.m3_6.news_out.retry.lock().unwrap() = Some(Arc::new(|_| Duration::from_millis(10)));
}

/// `newsHarnessWith`.
fn news_harness_with(lim: Limits) -> (Harness, Arc<Postbox>) {
    news_harness_extra(lim, Vec::new())
}

fn news_harness_extra(lim: Limits, extra: Vec<(&str, Arc<dyn aide_provider::Provider>)>) -> (Harness, Arc<Postbox>) {
    let dir = tempfile::tempdir().unwrap();
    let n = open_with(dir.path(), lim, extra);
    *n.sessions.janitor_every.lock().unwrap() = Duration::from_millis(20);
    let stop = tokio_util::sync::CancellationToken::new();
    tokio::spawn(n.sessions.clone().janitor(stop.clone()));
    let demo = dir.path().join("demo");
    crate::workspace::tests::test_repo_at(&demo, &[]);
    n.st.put_project(&Project {
        id: "demo".into(),
        path: demo.to_string_lossy().into_owned(),
        default_base_ref: "HEAD".into(),
        ..Default::default()
    })
    .unwrap();
    let pb = Arc::new(Postbox::default());
    post_to(&n, &pb);
    pr_is(
        &n,
        aide_proto::aide::session::v1::SessionPullRequest {
            repo: "acme/widgets".into(),
            url: "https://github.com/acme/widgets/pull/7".into(),
            number: 7,
            ..Default::default()
        },
    );
    (Harness { dir, n, p: test_client(), stop }, pb)
}

fn news_harness() -> (Harness, Arc<Postbox>) {
    news_harness_with(Limits::default_limits())
}

fn pr_is(n: &Machine, pr: aide_proto::aide::session::v1::SessionPullRequest) {
    *n.m3_6.receipt_pr.lock().unwrap() = Some(Arc::new(move |_| {
        let pr = pr.clone();
        Box::pin(async move { Ok(pr) })
    }));
}

fn reason_kinds(u: Option<&TurnUnfinished>) -> Vec<Why> {
    u.map(|u| u.reasons.iter().filter_map(|r| r.kind.as_known()).collect()).unwrap_or_default()
}

impl Harness {
    async fn start_req(&self, req: StartSessionRequest) -> Session {
        self.n.sessions.start(&self.p, &req).await.unwrap()
    }

    async fn start(&self, prompt: &str) -> String {
        self.start_agent("fake", prompt).await
    }

    async fn start_agent(&self, agent: &str, prompt: &str) -> String {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: agent.into(),
            prompt: prompt.into(),
            ..Default::default()
        };
        self.start_req(req).await.session_id
    }

    async fn send(&self, id: &str, text: &str) {
        self.n.sessions.send(&self.p, id, text, &[]).await.unwrap();
    }

    fn get(&self, id: &str) -> Session {
        self.n.sessions.get(&self.p, id).unwrap()
    }

    fn events(&self, id: &str) -> Vec<SessionEvent> {
        self.n.st.events(id, 0, 1_000_000).unwrap()
    }

    fn turns_done(&self, id: &str) -> u32 {
        self.events(id).iter().filter(|e| matches!(e.kind, Some(Kind::TurnCompleted(_)))).count() as u32
    }

    /// `wait`: until session id has n turns ended and is status.
    async fn wait_turns(&self, id: &str, n: u32, status: SessionStatus) -> Session {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let s = self.get(id);
            if s.status == status && self.turns_done(id) >= n {
                return s;
            }
            assert!(Instant::now() < deadline, "session {id} is {:?} after {} turns", s.status, self.turns_done(id));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_status(&self, id: &str, status: SessionStatus) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.get(id).status != status {
            assert!(Instant::now() < deadline, "session {id} never {status:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// `waitReceipt`: the session's receipt record once all its
    /// recipients are state.
    async fn wait_receipt(&self, id: &str, state: State) -> ReceiptDelivery {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let r = self.get(id).receipt.as_option().cloned();
            if let Some(r) = &r
                && !r.recipients.is_empty()
                && r.recipients.iter().all(|x| x.state == state)
            {
                return r.clone();
            }
            assert!(Instant::now() < deadline, "receipt never {state:?}: {r:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn audit_text(&self) -> String {
        let mut out = String::new();
        if let Ok(rd) = std::fs::read_dir(self.dir.path().join("audit")) {
            for e in rd.flatten() {
                out += &std::fs::read_to_string(e.path()).unwrap_or_default();
            }
        }
        out
    }

    fn set_grants(&self, gs: Vec<aide_identity::pb::Grant>) {
        self.n.mu.lock().unwrap().grants = gs;
    }
}

/// `TestTurnReceipts` (工单 #273): each turn's end is one receipt in the
/// starter's inbox, with how it ended (done, failed or interrupted) and
/// when; also while the starter follows the session, where a question is
/// not written.
#[tokio::test(flavor = "multi_thread")]
async fn turn_receipts() {
    let (h, pb) = news_harness();
    let id = h.start("say all done").await;
    h.wait_turns(&id, 1, IDLE).await;
    let n = pb.wait_news(&id, 1).await.remove(0);
    assert!(
        n.kind == "turn_done"
            && n.turn == 1
            && n.result == "all done"
            && n.ended_at.is_set()
            && !n.branch.is_empty()
            && n.repo == "acme/widgets"
            && n.pull_request_url == "https://github.com/acme/widgets/pull/7"
            && n.output_check.is_unset(),
        "receipt of a turn done: {n:?}"
    );
    let ended = crate::rooms::time_of(&n.ended_at);
    assert!(ended.elapsed().is_ok_and(|d| d < Duration::from_secs(60)), "ended at {ended:?}");
    let text = pb.sent_text(&id, 0);
    assert!(
        text.contains(&format!("Branch: {}", n.branch))
            && text.contains("Pull request: https://github.com/acme/widgets/pull/7"),
        "{text}"
    );
    assert!(text.starts_with(&format!("Turn 1 of session {id} finished.")), "{text}");

    h.send(&id, "fail the build broke").await;
    h.wait_turns(&id, 2, IDLE).await;
    let n = pb.wait_news(&id, 2).await.remove(1);
    assert!(
        n.kind == "failure" && n.turn == 2 && n.failure.to_i32() != 0 && n.ended_at.is_set() && !n.branch.is_empty(),
        "receipt of a failed turn: {n:?}"
    );

    h.send(&id, "say half way\nsleep 20s").await;
    h.wait_status(&id, SessionStatus::SESSION_STATUS_RUNNING).await;
    h.n.sessions.interrupt_session(&h.p, &id).unwrap();
    h.wait_turns(&id, 3, IDLE).await;
    let n = pb.wait_news(&id, 3).await.remove(2);
    assert!(
        n.kind == "interrupted"
            && n.turn == 3
            && n.failure == FailureKind::FAILURE_KIND_INTERRUPTED
            && n.ended_at.is_set(),
        "receipt of an interrupted turn: {n:?}"
    );

    // Following the session (an open --wait): the receipt still comes; a
    // question does not.
    let (tx, mut rx) = crate::services_m15::Sender::channel();
    let (s, p) = (h.n.sessions.clone(), h.p.clone());
    let req = aide_proto::aide::session::v1::StreamEventsRequest {
        session_id: id.clone(),
        follow: true,
        ..Default::default()
    };
    let follow = tokio::spawn(async move { s.stream(&p, &req, &tx).await });
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    crate::sessions::tests_m16::wait_for("the follower", || h.n.sessions.following(&id, "c_test")).await;
    h.send(&id, "ask Color|Which color?|Red,Blue").await;
    h.wait_status(&id, SessionStatus::SESSION_STATUS_WAITING_INPUT).await;
    let no = aide_proto::aide::session::v1::AnswerQuestionRequest {
        session_id: id.clone(),
        decline: true,
        ..Default::default()
    };
    h.n.sessions.answer_question(&h.p, &no).await.unwrap();
    h.wait_turns(&id, 4, IDLE).await;
    let n = pb.wait_news(&id, 4).await.remove(3);
    assert!(n.kind == "turn_done" && n.turn == 4, "receipt while following, and no question's: {n:?}");
    follow.abort();
}

/// `TestReceiptWaitsForThePostOffice` (工单 #273): a receipt written while
/// the post office can't be reached is kept, and handed over once the
/// machine is connected again; one the owner's contacts don't know is
/// dropped with an audit record.
#[tokio::test(flavor = "multi_thread")]
async fn receipt_waits_for_the_post_office() {
    let (h, pb) = news_harness();
    pb.set_down(true);
    let id = h.start("say offline").await;
    h.wait_turns(&id, 1, IDLE).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.n.waiting_news().len() != 1 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let w = h.n.waiting_news();
    assert!(w.len() == 1 && w[0].session_news.as_option().unwrap().kind == "turn_done", "outbox: {w:?}");
    // Three tries, then it waits: the receipt says so.
    let r = h.wait_receipt(&id, State::STATE_WAITING).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut r = r;
    while !r.recipients[0].reason.contains("can't be reached") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
        r = h.wait_receipt(&id, State::STATE_WAITING).await;
    }
    assert!(r.recipients[0].reason.contains("can't be reached"), "waiting: {r:?}");
    assert!(pb.tries() >= 3);
    assert!(pb.news(&id).is_empty() && h.n.waiting_news().len() == 1, "sent while offline");
    pb.set_down(false);
    h.n.send_waiting_news().await; // connected again
    let got = pb.news(&id);
    assert!(got.len() == 1 && got[0].result == "offline", "after reconnecting: {got:?}");
    assert!(h.n.waiting_news().is_empty());
    h.wait_receipt(&id, State::STATE_SENT).await;
    h.n.send_waiting_news().await;
    assert_eq!(pb.news(&id).len(), 1, "sent twice");

    // Refused for good: dropped and audited.
    *h.n.m3_6.news_out.send.lock().unwrap() =
        Some(Arc::new(|_| Box::pin(async { Err(SendError::NotContact("c_x".into())) })));
    h.send(&id, "say nobody").await;
    h.wait_turns(&id, 2, IDLE).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.audit_text().contains("\"session.news\"") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let a = h.audit_text();
    assert!(a.contains("\"session.news\"") && a.contains("\"drop\""), "audit: {a}");
    assert!(h.n.waiting_news().is_empty(), "a refused receipt stays");
}

/// `TestNewsOutboxSurvivesARestart`: what waits is in the machine's store.
#[tokio::test(flavor = "multi_thread")]
async fn news_outbox_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let n = open(dir.path(), Limits::default_limits());
    *n.m3_6.news_out.send.lock().unwrap() = Some(Arc::new(|_| Box::pin(async { Err(SendError::NotConnected) })));
    *n.m3_6.news_out.retry.lock().unwrap() = Some(Arc::new(|_| Duration::from_millis(1)));
    let m = Message {
        message_id: "msg_01jzzzzzzzzzzzzzzzzzzzzzzz".into(),
        to: MessageField::some(Address { inbox: "c_x".into(), ..Default::default() }),
        session_news: MessageField::some(SessionNews {
            kind: "turn_done".into(),
            session_id: "s_x".into(),
            ..Default::default()
        }),
        sent_at: MessageField::some(crate::checks::timestamp(std::time::SystemTime::now())),
        ..Default::default()
    };
    n.send_news(m.clone(), "s_x").await;
    n.close();
    drop(n);
    let n = open(dir.path(), Limits::default_limits());
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    *n.m3_6.news_out.send.lock().unwrap() = Some(Arc::new(move |m: Message| {
        g.lock().unwrap().push(m.message_id);
        Box::pin(async { Ok(()) })
    }));
    n.send_waiting_news().await;
    assert_eq!(*got.lock().unwrap(), vec![m.message_id.clone()], "after a restart");
    n.close();
}

/// `TestClosingWaitsForTheReceipt` (工单 #273): a machine closing stops
/// the pull request lookup of a receipt under way and waits for the
/// receipt to be kept before its store closes.
#[tokio::test(flavor = "multi_thread")]
async fn closing_waits_for_the_receipt() {
    let (h, pb) = news_harness();
    let (looking, mut is_looking) = tokio::sync::mpsc::unbounded_channel();
    *h.n.m3_6.receipt_pr.lock().unwrap() = Some(Arc::new(move |_| {
        let _ = looking.send(());
        Box::pin(std::future::pending()) // until it is stopped
    }));
    pb.set_down(true);
    let id = h.start("say done").await;
    let look = tokio::time::timeout(Duration::from_secs(30), is_looking.recv()).await;
    look.expect("no pull request lookup for the receipt");
    let closed = {
        let n = h.n.clone();
        tokio::spawn(async move {
            n.link.stop.cancel();
            n.m3_6.news_out.close().await;
        })
    };
    tokio::time::timeout(Duration::from_secs(5), closed).await.expect("closing waits for the news").unwrap();
    let w = h.n.waiting_news();
    assert!(
        w.len() == 1 && w[0].session_news.as_option().unwrap().session_id == id,
        "the receipt kept for the next start: {w:?}"
    );
    assert!(h.n.m3_6.news_out.begin().is_none(), "news work starts after the machine closed");
}

/// `TestUnfinishedTurnReceipt` (工单 #277): a session that ends its turn
/// with work still running in the background, and says so, writes its
/// dispatcher a receipt that is not one of work done; the turn it begins
/// by itself when the work ends writes one of work done.
#[tokio::test(flavor = "multi_thread")]
async fn unfinished_turn_receipt() {
    let (h, pb) = news_harness();
    let id = h
        .start("say 采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。\nbackground 800ms 采集端分支任务")
        .await;
    h.wait_turns(&id, 1, IDLE).await;
    let n = pb.wait_news(&id, 1).await.remove(0);
    assert!(n.kind == "turn_unfinished" && n.turn == 1, "receipt of a turn whose work goes on: {n:?}");
    let u = n.unfinished.as_option();
    assert_eq!(reason_kinds(u), vec![Why::KIND_BACKGROUND, Why::KIND_SAYS_UNFINISHED], "why: {u:?}");
    let u = u.unwrap();
    assert_eq!(u.reasons[0].detail, "采集端分支任务");
    assert!(u.reasons[1].detail.contains("还在跑"), "its words: {:?}", u.reasons[1].detail);
    let text = pb.sent_text(&id, 0);
    assert!(
        text.starts_with(&format!("Turn 1 of session {id} ended, but its work is NOT finished:"))
            && text.contains("采集端分支任务"),
        "receipt text: {text}"
    );
    let r = h.wait_receipt(&id, State::STATE_SENT).await;
    assert!(
        r.turn == 1
            && r.kind == "turn_unfinished"
            && r.recipients[0].inbox == "c_test"
            && !r.recipients[0].message_id.is_empty(),
        "receipt record: {r:?}"
    );
    let s = h.get(&id);
    let su = s.unfinished.as_option();
    assert!(su.is_some_and(|u| u.turn == 1 && u.reasons.len() == 2), "session's unfinished: {su:?}");

    // The work ends; the turn it began by itself is done.
    h.wait_turns(&id, 2, IDLE).await;
    let n = pb.wait_news(&id, 2).await.remove(1);
    assert!(n.kind == "turn_done" && n.turn == 2 && n.unfinished.is_unset(), "receipt of the woken turn: {n:?}");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut s = h.get(&id);
    while !(s.unfinished.is_unset() && s.receipt.as_option().is_some_and(|r| r.turn == 2)) && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s = h.get(&id);
    }
    let r = s.receipt.as_option().cloned().unwrap_or_default();
    assert!(
        s.unfinished.is_unset() && r.turn == 2 && r.kind == "turn_done",
        "after work done: {:?} {r:?}",
        s.unfinished
    );
}

/// `TestDoneTurnReceiptUnchanged` (工单 #277).
#[tokio::test(flavor = "multi_thread")]
async fn done_turn_receipt_unchanged() {
    let (h, pb) = news_harness();
    let id = h.start("say all done: tests pass, PR opened").await;
    h.wait_turns(&id, 1, IDLE).await;
    let n = pb.wait_news(&id, 1).await.remove(0);
    assert!(n.kind == "turn_done" && n.unfinished.is_unset(), "a turn done: {n:?}");
    h.wait_receipt(&id, State::STATE_SENT).await;
    assert!(h.get(&id).unfinished.is_unset());
}

/// `TestBackgroundStoppedIsWritten` (工单 #277): work left in the
/// background that stops with the process will never wake the session:
/// its dispatcher is written, and the session says its work is not done.
#[tokio::test(flavor = "multi_thread")]
async fn background_stopped_is_written() {
    let mut lim = Limits::default_limits();
    lim.idle_process_ttl = Duration::from_millis(50);
    lim.background_process_ttl = Duration::from_millis(300);
    let (h, pb) = news_harness_with(lim);
    let id = h.start("say set the check up\nbackground 1h verify at 21:00").await;
    h.wait_turns(&id, 1, IDLE).await;
    let got = pb.wait_news(&id, 2).await;
    assert!(got[0].kind == "turn_unfinished" && got[1].kind == "background_stopped", "news: {got:?}");
    let u = got[1].unfinished.as_option().unwrap();
    assert!(
        u.reasons.len() == 1
            && u.reasons[0].kind == Why::KIND_BACKGROUND_STOPPED
            && u.reasons[0].detail == "verify at 21:00"
            && u.turn == 1,
        "why: {u:?}"
    );
    let text = pb.sent_text(&id, 1);
    assert!(
        text.contains("will not go on by itself") && text.contains(&format!("aide message send --to {id}")),
        "text: {text}"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut s = h.get(&id);
    while s.unfinished.as_option().is_none_or(|u| u.reasons.len() != 1) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s = h.get(&id);
    }
    assert_eq!(reason_kinds(s.unfinished.as_option()), vec![Why::KIND_BACKGROUND_STOPPED]);
}

/// `TestReceiptFollowsTheAgent` (工单 #277): the agent that started the
/// session connected again (a client of its own); its receipt goes to the
/// new client, and the session says so. One that can go nowhere is
/// dropped, and the session says that too.
#[tokio::test(flavor = "multi_thread")]
async fn receipt_follows_the_agent() {
    let (h, pb) = news_harness();
    let id = h.start("say first").await;
    h.wait_turns(&id, 1, IDLE).await;
    pb.wait_news(&id, 1).await;

    // It connects again: the old client is no contact any more.
    h.set_grants(vec![aide_identity::pb::Grant {
        grant_id: "g_new".into(),
        client_id: "c_new".into(),
        machine_ids: vec!["*".into()],
        replaces_client_ids: vec!["c_test".into()],
        ..Default::default()
    }]);
    let p2 = pb.clone();
    *h.n.m3_6.news_out.send.lock().unwrap() = Some(Arc::new(move |m: Message| {
        let to = m.to.as_option().map(|a| a.inbox.clone()).unwrap_or_default();
        let r = if to != "c_new" { Err(SendError::NotContact(to)) } else { p2.send(m) };
        Box::pin(async move { r })
    }));
    h.send(&id, "say second").await;
    h.wait_turns(&id, 2, IDLE).await;
    let n = pb.wait_news(&id, 2).await.remove(1);
    assert_eq!(n.turn, 2, "second receipt: {n:?}");
    assert_eq!(pb.last_to(), "c_new");
    let r = h.wait_receipt(&id, State::STATE_SENT).await;
    let x = &r.recipients[0];
    assert!(x.inbox == "c_new" && x.redirected_from == "c_test" && r.turn == 2, "receipt record: {r:?}");

    // Waiting in the outbox for the old client: sent to the new one once
    // it can be.
    let m = Message {
        message_id: "msg_01jyyyyyyyyyyyyyyyyyyyyyyy".into(),
        to: MessageField::some(Address { inbox: "c_test".into(), ..Default::default() }),
        session_news: MessageField::some(SessionNews {
            kind: "turn_done".into(),
            session_id: "s_gone".into(),
            ..Default::default()
        }),
        sent_at: x.at.clone(),
        ..Default::default()
    };
    h.n.st.set_proto(&format!("{}{}", crate::newsoutbox::NEWS_OUTBOX_PREFIX, m.message_id), &m).unwrap();
    h.n.send_waiting_news().await;
    assert!(h.n.waiting_news().is_empty(), "still waiting");

    // Nowhere to go: dropped, and the session says why.
    h.set_grants(Vec::new());
    h.send(&id, "say third").await;
    h.wait_turns(&id, 3, IDLE).await;
    let r = h.wait_receipt(&id, State::STATE_DROPPED).await;
    assert!(r.turn == 3 && r.recipients[0].reason.contains("not among the owner's contacts"), "dropped: {r:?}");
}

/// `TestExpectPullRequest` (工单 #277): a session started expecting a pull
/// request whose branch has none ends its turn unfinished; with one, done.
#[tokio::test(flavor = "multi_thread")]
async fn expect_pull_request_kept() {
    let (h, pb) = news_harness();
    let pr = |url: &str, number: i32| aide_proto::aide::session::v1::SessionPullRequest {
        repo: "acme/widgets".into(),
        url: url.into(),
        number,
        none: url.is_empty(),
        ..Default::default()
    };
    pr_is(&h.n, pr("", 0));
    let s = h
        .start_req(StartSessionRequest {
            project_id: "demo".into(),
            agent: "fake".into(),
            prompt: "say pushed".into(),
            expect_pull_request: true,
            ..Default::default()
        })
        .await;
    assert!(s.expect_pull_request, "not kept as started");
    assert!(h.n.sessions.expects_pull_request(&s.session_id));
    let id = s.session_id;
    h.wait_turns(&id, 1, IDLE).await;
    let n = pb.wait_news(&id, 1).await.remove(0);
    let u = n.unfinished.as_option();
    assert!(
        n.kind == "turn_unfinished"
            && reason_kinds(u) == [Why::KIND_NO_PULL_REQUEST]
            && !n.branch.is_empty()
            && u.unwrap().reasons[0].detail == n.branch,
        "no pull request: {n:?}"
    );
    pr_is(&h.n, pr("https://github.com/acme/widgets/pull/9", 9));
    h.send(&id, "say opened").await;
    h.wait_turns(&id, 2, IDLE).await;
    let n = pb.wait_news(&id, 2).await.remove(1);
    assert!(n.kind == "turn_done" && !n.pull_request_url.is_empty(), "with a pull request: {n:?}");
}

/// `TestSaysUnfinished`: the words of a reply that say its work goes on,
/// and those that only seem to.
#[test]
fn says_unfinished() {
    for (reply, says) in [
        ("采集端与主系统两个分支任务还在跑，待收拢后跑验证、开成对 PR。", true),
        ("已派出两个子任务，等它们跑完后再合并。", true),
        ("测试还没跑完，稍后再汇报结果。", true),
        ("PR 尚未开，分支已推送。", true),
        ("The two branch agents are still running; I'll open the PRs once they finish.", true),
        ("Waiting for the build to finish before I verify.", true),
        ("The migration is running in the background.", true),
        ("All done. Tests pass, PR #12 is open.", false),
        ("全部完成：测试通过，已开 PR。", false),
        ("没有还在跑的任务，全部收拢完毕。", false),
        ("No task is still running.", false),
        ("Nothing is still in progress; all merged.", false),
        ("", false),
    ] {
        let got = crate::receipts277::says_unfinished(reply);
        assert_eq!(!got.is_empty(), says, "{reply:?}: says {got:?}");
    }
    let long = "前文。".repeat(3000) + "最后：子任务还在跑。";
    assert_eq!(crate::receipts277::says_unfinished(&long), "最后：子任务还在跑。", "the end of a long reply");
}

/// `newsRecipients`: the asker and the creator, agents only, once, each
/// where it is now.
#[test]
fn news_recipients_follow_successors() {
    let s = crate::sessions::NoticeSession {
        id: "s_1".into(),
        created_by: "c_a".into(),
        asker: "c_b".into(),
        asker_conv: "x".into(),
        ..Default::default()
    };
    let next = HashMap::from([("c_b".to_string(), "c_c".to_string())]);
    let to = crate::receipts277::news_recipients(&s, &next);
    assert_eq!(to.len(), 2);
    assert!(to[0].asker && to[0].addr.inbox == "c_c" && to[0].redirected_from == "c_b" && to[0].addr.session == "x");
    assert!(!to[1].asker && to[1].addr.inbox == "c_a");
    let owner =
        crate::sessions::NoticeSession { created_by: "u_owner".into(), asker: "u_owner".into(), ..Default::default() };
    assert!(crate::receipts277::news_recipients(&owner, &HashMap::new()).is_empty(), "the owner is no agent");
}

/// `firstWatch`: the first message of a Watch with req, as the owner.
async fn first_watch(
    n: &Arc<Machine>,
    req: aide_proto::aide::machine::v1::WatchRequest,
) -> aide_proto::aide::machine::v1::WatchResponse {
    let (tx, mut rx) = crate::services_m15::Sender::channel();
    let w = tokio::spawn(n.clone().rpc_watch(Principal::owner(), req, tx));
    let m = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("no first message").unwrap().unwrap();
    w.abort();
    m
}

fn ids(list: &[Session]) -> Vec<String> {
    let mut out: Vec<String> = list.iter().map(|s| s.session_id.clone()).collect();
    out.sort();
    out
}

/// `TestWatchResumes`: a watcher that reconnects gets only what changed
/// since its token, a deletion included, and nothing when nothing changed;
/// after this machine started again its token is refused, and the fresh
/// start says what was deleted since the watcher's last message.
#[tokio::test(flavor = "multi_thread")]
async fn watch_resumes() {
    use aide_proto::aide::machine::v1::WatchRequest;
    use aide_proto::aide::session::v1::SessionView;
    let (h, _pb) = news_harness();
    let first = h.start("say one").await;
    h.wait_turns(&first, 1, IDLE).await;

    let fresh = first_watch(
        &h.n,
        WatchRequest { view: EnumValue::from(SessionView::SESSION_VIEW_BASIC), ..Default::default() },
    )
    .await;
    assert!(
        fresh.reset
            && ids(&fresh.sessions) == vec![first.clone()]
            && fresh.status.is_set()
            && fresh.projects.len() == 1
            && fresh.resume_token.len() == 16,
        "fresh start: {fresh:?}"
    );
    assert!(fresh.sessions[0].result.is_empty(), "BASIC carries the reply");

    let second = h.start("say two").await;
    h.wait_turns(&second, 1, IDLE).await;
    h.n.sessions.delete(&Principal::owner(), &first).await.unwrap();
    let resumed = first_watch(
        &h.n,
        WatchRequest { resume_token: fresh.resume_token.clone(), held_at: fresh.sent_at.clone(), ..Default::default() },
    )
    .await;
    assert!(
        !resumed.reset
            && ids(&resumed.sessions) == vec![second.clone()]
            && resumed.deleted_session_ids == vec![first.clone()],
        "resumed: {} {:?} {:?}",
        resumed.reset,
        ids(&resumed.sessions),
        resumed.deleted_session_ids
    );
    let again =
        first_watch(&h.n, WatchRequest { resume_token: resumed.resume_token.clone(), ..Default::default() }).await;
    assert!(
        !again.reset && again.sessions.is_empty() && again.deleted_session_ids.is_empty(),
        "resumed with nothing changed: {again:?}"
    );

    *h.n.m3_6.changes.lock().unwrap() = Arc::new(crate::feed::ChangeLog::new()); // as after aided started again
    let restarted = first_watch(
        &h.n,
        WatchRequest { resume_token: again.resume_token.clone(), held_at: fresh.sent_at.clone(), ..Default::default() },
    )
    .await;
    assert!(
        restarted.reset
            && ids(&restarted.sessions) == vec![second.clone()]
            && restarted.deleted_session_ids == vec![first.clone()],
        "after a restart: {} {:?} {:?}",
        restarted.reset,
        ids(&restarted.sessions),
        restarted.deleted_session_ids
    );
}

/// `TestWorkCounted`, its pulls (its counts: kept_tests' work_counted): the sessions as they ran are counted, the
/// machine's Watch says where the counts are, the owner pulls them and
/// another agent pulls none.
#[tokio::test(flavor = "multi_thread")]
async fn work_counted_and_pulled() {
    use aide_proto::aide::machine::v1::{PullWorkRequest, WatchRequest};
    let (h, _pb) = news_harness();
    for p in ["say one", "say two"] {
        let id = h.start(p).await;
        h.wait_turns(&id, 1, IDLE).await;
    }
    h.n.sessions.sync(crate::writer::WriteOp::default()).await.unwrap();
    let w = first_watch(&h.n, WatchRequest::default()).await;
    assert!(
        w.work_seq != 0 && w.work_seq as i64 == h.n.st.work_seq(),
        "watch's work seq {} at {}",
        w.work_seq,
        h.n.st.work_seq()
    );
    let owner = h.n.sessions.pull_work(&Principal::owner(), &PullWorkRequest::default()).unwrap();
    assert!(
        owner.sessions.len() == 2
            && owner.keys.len() == 1
            && owner.keys[0].client == "c_test"
            && owner.keys[0].agent == "fake",
        "the owner pulls: {owner:?}"
    );
    let other = Principal::client(
        "c_other",
        aide_identity::pb::Grant { grant_id: "g_other".into(), project_ids: vec!["*".into()], ..Default::default() },
    );
    let res = h.n.sessions.pull_work(&other, &PullWorkRequest::default()).unwrap();
    assert!(res.sessions.is_empty() && res.keys.is_empty(), "another agent pulls: {res:?}");
}

/// `startTrouble`'s part here: the fake agent whose next starts fail.
#[derive(Default)]
struct Flaky {
    fails: Mutex<usize>,
}

#[async_trait::async_trait]
impl aide_provider::Provider for Flaky {
    fn name(&self) -> String {
        "flaky".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> Result<aide_provider::Started, aide_provider::Error> {
        {
            let mut f = self.fails.lock().unwrap();
            if *f > 0 {
                *f -= 1;
                return Err(aide_provider::Error::new(
                    "codex thread/resume: thread 01a1 already has an active writer (code -32600)",
                ));
            }
        }
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `TestCrashNews`: a start the agent refuses, and a turn whose agent
/// crashes, are news of a failure, each once.
#[tokio::test(flavor = "multi_thread")]
async fn crash_news() {
    const CRASHED: SessionStatus = SessionStatus::SESSION_STATUS_CRASHED;
    let flaky = Arc::new(Flaky::default());
    *flaky.fails.lock().unwrap() = 1;
    let (h, pb) = news_harness_extra(Limits::default_limits(), vec![("flaky", flaky.clone())]);
    // told: the n-th news, and none after it.
    let told = async |id: &str, n: usize| {
        let got = pb.wait_news(id, n).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let got2 = pb.news(id);
        assert_eq!(got2.len(), n, "{} news, want {n}: {got:?}", got2.len());
        got2[n - 1].clone()
    };
    let start_failed = |n: &SessionNews| {
        assert!(
            n.kind == "failure"
                && n.failure == FailureKind::FAILURE_KIND_START_FAILED
                && n.failure_message.contains("already has an active writer"),
            "news of the failed start: {n:?}"
        );
    };
    let wait_crashed = async |id: &str| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while h.get(id).status != CRASHED {
            assert!(Instant::now() < deadline, "never crashed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    let id = h.start_agent("flaky", "say one").await;
    wait_crashed(&id).await;
    start_failed(&told(&id, 1).await);

    *flaky.fails.lock().unwrap() = 1;
    h.send(&id, "say two").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    wait_crashed(&id).await;
    start_failed(&told(&id, 2).await);

    h.send(&id, "crash").await;
    let n = told(&id, 3).await;
    assert!(
        n.kind == "failure"
            && n.failure == FailureKind::FAILURE_KIND_AGENT_CRASHED
            && !n.failure_message.is_empty()
            && n.turn == 1,
        "news of the crashed turn: {n:?}"
    );
}

#[path = "acks_tests.rs"]
mod acks_tests;
