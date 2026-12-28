//! M3.6's tests that run sessions with aide-provider's fake agent:
//! batch273_test's receipts and news outbox, receipts277_test, and
//! crashnews_test. A worktree is a plain folder here until M3.4, so a
//! session has no branch of its own and its receipt looks up no pull
//! request: what Go checks of the branch and the pull request (and the
//! receipt of one expected) waits for M3.4's worktrees.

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
use buffa::MessageField;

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

fn open(dir: &std::path::Path, mut lim: Limits) -> Arc<Machine> {
    if lim.idle_process_ttl.is_zero() {
        lim.idle_process_ttl = Duration::from_secs(3600);
    }
    let mut ps = Providers::new();
    ps.insert("fake".into(), Arc::new(aide_provider::fake::Provider));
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
    let dir = tempfile::tempdir().unwrap();
    let n = open(dir.path(), lim);
    *n.sessions.janitor_every.lock().unwrap() = Duration::from_millis(20);
    let stop = tokio_util::sync::CancellationToken::new();
    tokio::spawn(n.sessions.clone().janitor(stop.clone()));
    let demo = dir.path().join("demo");
    std::fs::create_dir_all(&demo).unwrap();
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
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "fake".into(),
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
            && n.output_check.is_unset(),
        "receipt of a turn done: {n:?}"
    );
    let text = pb.sent_text(&id, 0);
    assert!(text.starts_with(&format!("Turn 1 of session {id} finished.")), "{text}");

    h.send(&id, "fail the build broke").await;
    h.wait_turns(&id, 2, IDLE).await;
    let n = pb.wait_news(&id, 2).await.remove(1);
    assert!(
        n.kind == "failure" && n.turn == 2 && n.failure.to_i32() != 0 && n.ended_at.is_set(),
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
/// receipt to be kept before its store closes. The lookup is the test's,
/// with no branch to look for until M3.4: it holds the news work open.
#[tokio::test(flavor = "multi_thread")]
async fn closing_waits_for_the_receipt() {
    let (h, pb) = news_harness();
    pb.set_down(true);
    let id = h.start("say done").await;
    h.wait_turns(&id, 1, IDLE).await;
    // Under way: the receipt waits on its tries (every 10 ms, three).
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

/// `TestExpectPullRequest` (工单 #277), the part with no branch: a
/// session that works with no branch of its own has no pull request to
/// look for, and its receipt is not taken for work done when one was
/// expected. With a branch (M3.4) Go checks the lookup too.
#[tokio::test(flavor = "multi_thread")]
async fn expect_pull_request_kept() {
    let (h, _pb) = news_harness();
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
