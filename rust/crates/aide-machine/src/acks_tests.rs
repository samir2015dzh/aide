//! What a receipt's acknowledgement by the agent that asked for the turn
//! stands for: receiptack_test.go; and DSH sessions tidied after their
//! work, once it was read back: dshtidy_test.go. And TestReceiptWaitingIsShown.

use std::time::SystemTime;

use aide_identity::pb::Grant;
use aide_proto::aide::session::v1::MarkSessionSeenRequest;

use super::*;
use crate::defaults::DSH_AGENT;
use crate::dshattach::{DshAttacher, dsh_attached_key};
use crate::dshbridge::session_id;
use crate::dshtidy::{DSH_ARCHIVE_AFTER, DSH_SHELL_PREFIX, DSH_SHELLS_NOTED, NEWS_RESULT_CHARS};
use crate::sessions::tests_m16::{dsh_home_is, start_fake_bridge};

const RUNNING: SessionStatus = SessionStatus::SESSION_STATUS_RUNNING;
const LATER: Duration = Duration::from_secs(11 * 60);

/// `postOffice`: stands in for what the post office says of messages.
#[derive(Default)]
struct PostOffice {
    states: Mutex<HashMap<String, String>>,
    asked: Mutex<usize>,
}

impl PostOffice {
    fn set(&self, id: &str, state: &str) {
        self.states.lock().unwrap().insert(id.into(), state.into());
    }

    fn times(&self) -> usize {
        *self.asked.lock().unwrap()
    }
}

/// `ackHarness`: the harness's agent (c_test) is the personal agent label
/// names (a coding agent's name for one that is not).
fn ack_harness(label: &str, extra: Vec<(&str, Arc<dyn aide_provider::Provider>)>) -> (Harness, Arc<PostOffice>) {
    let (h, _) = news_harness_extra(Limits::default_limits(), extra);
    h.set_grants(vec![Grant {
        grant_id: "g_test".into(),
        client_id: "c_test".into(),
        client_label: label.into(),
        machine_ids: vec!["*".into()],
        ..Default::default()
    }]);
    let po = Arc::new(PostOffice::default());
    let p = po.clone();
    *h.n.acks.states.lock().unwrap() = Some(Arc::new(move |ids: Vec<String>| {
        *p.asked.lock().unwrap() += 1;
        let known = p.states.lock().unwrap();
        let got = ids.into_iter().map(|id| (id.clone(), known.get(&id).cloned().unwrap_or_default())).collect();
        Box::pin(async move { Ok(got) })
    }));
    (h, po)
}

impl Harness {
    /// `tick`: asks the post office now, as if every receipt were due.
    async fn tick(&self) {
        self.n.acks.all_due();
        self.n.receipt_ack_tick(SystemTime::now()).await;
    }

    /// The id of the message of turn's receipt, once it is sent.
    async fn receipt_of(&self, id: &str, turn: u32) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let s = self.n.sessions.get(&Principal::owner(), id).unwrap();
            if s.receipt.turn == turn && s.receipt.recipients.iter().any(|r| r.state == State::STATE_SENT) {
                return s.receipt.recipients[0].message_id.clone();
            }
            assert!(Instant::now() < deadline, "turn {turn}'s receipt: {:?}", s.receipt);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The session's last turn ended with a result the owner did not see.
    fn unseen(&self, id: &str) -> bool {
        let s = self.n.sessions.get(&Principal::owner(), id).unwrap();
        s.status == IDLE && s.progress.turn_count > s.seen.turns
    }

    /// Asked after, still.
    fn asked_after(&self, id: &str) -> bool {
        self.n.acks.waits(id)
    }

    /// `archivedAfter`: runs the look for sessions read back as if d had
    /// passed, and tells whether id is archived.
    async fn archived_after(&self, id: &str, d: Duration) -> bool {
        self.n.archive_read_back_dsh(SystemTime::now() + d).await;
        self.n.sessions.live(id).is_none()
    }

    /// Waits until turn n of a session ended, whoever may see it.
    async fn ended(&self, id: &str, n: u32) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let s = self.n.sessions.get(&Principal::owner(), id).unwrap();
            if s.status == IDLE && self.turns_done(id) >= n {
                return;
            }
            assert!(Instant::now() < deadline, "still at work: {:?}", s.status);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// TestReceiptAcknowledgedCountsAsSeen (工单 #285 ①): a turn the owner's
/// personal agent asked for, whose receipt it took, read and acknowledged
/// handled, is no new result for the owner to open; a receipt only taken,
/// or held for the owner, still is; so is the next turn's, until that one
/// is acknowledged too.
#[tokio::test(flavor = "multi_thread")]
async fn receipt_acknowledged_counts_as_seen() {
    let (h, po) = ack_harness("Muse", vec![]);
    let owner = Principal::owner();
    let id = h.start("say 合并链跑完了").await;
    h.ended(&id, 1).await;
    let msg = h.receipt_of(&id, 1).await;
    let was = h.n.sessions.get(&owner, &id).unwrap();
    assert!(h.unseen(&id), "before the agent read it");
    for s in ["waiting", "taken", "held"] {
        po.set(&msg, s);
        h.tick().await;
        assert!(h.unseen(&id), "receipt {s}");
    }
    assert_eq!(po.times(), 3);
    po.set(&msg, "handled");
    h.tick().await;
    let s = h.n.sessions.get(&owner, &id).unwrap();
    assert!(!h.unseen(&id) && s.seen.turns == 1, "acknowledged handled: seen {:?}", s.seen);
    assert_eq!(s.receipt.recipients[0].state, State::STATE_HANDLED);
    assert_eq!(s.updated_at, was.updated_at, "not activity");
    assert_eq!(h.n.st.session(&id).unwrap().unwrap().seen.turns, 1, "stored seen");
    let asked = po.times();
    h.tick().await;
    assert_eq!(po.times(), asked, "asked again after it was handled");

    // The next turn is new again (the red line): until its own receipt is.
    h.send(&id, "say 再跑一轮").await;
    h.ended(&id, 2).await;
    let next = h.receipt_of(&id, 2).await;
    assert_ne!(next, msg);
    h.tick().await;
    assert!(h.unseen(&id), "turn 2 not acknowledged");
    po.set(&next, "handled");
    h.tick().await;
    let s = h.n.sessions.get(&owner, &id).unwrap();
    assert!(!h.unseen(&id) && s.seen.turns == 2, "turn 2 acknowledged: {:?}", s.seen);
}

/// TestReceiptAcknowledgedOnlyByPersonalAsker: what the agent's
/// acknowledgement does not stand for: a coding agent's (not the owner's
/// personal agent), a refused receipt, a session the owner opened meanwhile
/// (nothing more to ask), a turn that failed.
#[tokio::test(flavor = "multi_thread")]
async fn receipt_acknowledged_only_by_personal_asker() {
    // (the agent, the prompt, what the post office says)
    for (label, prompt, state) in [
        ("DSH on work-pc", "say 好了", "handled"),
        ("Muse", "say 好了", "refused"),
        ("Muse", "say 好了", ""), // opened by the owner
        ("Muse", "fail 出错了", "handled"),
    ] {
        let (h, po) = ack_harness(label, vec![]);
        let id = h.start(prompt).await;
        h.ended(&id, 1).await;
        let msg = h.receipt_of(&id, 1).await;
        if state.is_empty() {
            let req = MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
            h.n.sessions.mark_seen(&Principal::owner(), &req).await.unwrap();
        } else {
            po.set(&msg, state);
        }
        h.tick().await;
        let what = format!("{label}, {prompt}, {state:?}");
        assert!(!h.asked_after(&id), "still asked after: {what}");
        if label != "Muse" || state.is_empty() {
            assert_eq!(po.times(), 0, "asked: {what}");
        }
        if !state.is_empty() {
            let seen = h.n.sessions.get(&Principal::owner(), &id).unwrap().seen.turns;
            assert_eq!(seen, 0, "seen: {what}");
        }
    }
}

/// TestReceiptAckAfterRestart: after a restart, the sessions with a result
/// not opened are asked after again (their receipts were waited on before it).
#[tokio::test(flavor = "multi_thread")]
async fn receipt_ack_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let demo = dir.path().join("demo");
    crate::workspace::tests::test_repo_at(&demo, &[]);
    let n = open(dir.path(), Limits::default_limits());
    let path = demo.to_string_lossy().into_owned();
    n.st.put_project(&Project { id: "demo".into(), path, default_base_ref: "HEAD".into(), ..Default::default() })
        .unwrap();
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "say one".into(),
        ..Default::default()
    };
    let id = n.sessions.start(&test_client(), &req).await.unwrap().session_id;
    let deadline = Instant::now() + Duration::from_secs(30);
    while n.sessions.get(&test_client(), &id).unwrap().status != IDLE {
        assert!(Instant::now() < deadline, "never idle");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    n.shutdown().await;
    drop(n);
    let n = open(dir.path(), Limits::default_limits());
    n.sessions.recover().unwrap();
    n.await_unseen_receipts();
    assert!(n.acks.waits(&id), "not asked after again");
    n.shutdown().await;
}

/// TestReceiptWaitingIsShown (工单 #277): a receipt the post office can't
/// take yet is waiting on the machine, and the session says so; once
/// delivered, sent.
#[tokio::test(flavor = "multi_thread")]
async fn receipt_waiting_is_shown() {
    let (h, pb) = news_harness();
    pb.set_down(true);
    let id = h.start("say offline").await;
    h.wait_turns(&id, 1, IDLE).await;
    // Waiting from when it is written; after its three tries, saying why.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let r = h.wait_receipt(&id, State::STATE_WAITING).await;
        if r.recipients[0].reason.contains("can't be reached") {
            break;
        }
        assert!(Instant::now() < deadline, "waiting: {r:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    pb.set_down(false);
    h.n.send_waiting_news().await;
    h.wait_receipt(&id, State::STATE_SENT).await;
}

/// `dshHarness`: the harness's agent is the owner's personal agent Muse,
/// and sessions run DSH (scripted).
fn dsh_harness(dsh: Arc<dyn aide_provider::Provider>) -> (Harness, Arc<PostOffice>) {
    assert!(LATER > DSH_ARCHIVE_AFTER);
    ack_harness("Muse", vec![(DSH_AGENT, dsh)])
}

fn archive_reason(h: &Harness, id: &str) -> String {
    let why = |e: &SessionEvent| match &e.kind {
        Some(Kind::Status(s)) if s.status == SessionStatus::SESSION_STATUS_ARCHIVED => Some(s.reason.clone()),
        _ => None,
    };
    h.events(id).iter().rev().find_map(why).unwrap_or_default()
}

/// TestArchiveDSHReadBack (工单 #317, 口径 1): a DSH session an agent
/// dispatched is archived once the agent has acknowledged its last turn's
/// receipt, and a while passed for it to go on; never before, in Aide and
/// (noted for the plugin) in DSH Desktop, its record kept. Brought back, it
/// stays until its next turn is read back.
#[tokio::test(flavor = "multi_thread")]
async fn archive_dsh_read_back() {
    let (h, po) = dsh_harness(Arc::new(aide_provider::fake::Provider));
    let owner = Principal::owner();
    let id = h.start_agent(DSH_AGENT, "say 做完了").await;
    h.ended(&id, 1).await;
    let msg = h.receipt_of(&id, 1).await;
    for s in ["waiting", "taken", "held"] {
        po.set(&msg, s);
        h.tick().await;
        assert!(!h.archived_after(&id, LATER).await, "archived with its receipt {s}");
    }
    // The owner opens it first: the receipt is still waited for.
    let req = MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
    h.n.sessions.mark_seen(&owner, &req).await.unwrap();
    po.set(&msg, "handled");
    h.tick().await;
    let soon = Duration::from_secs(60);
    assert!(!h.archived_after(&id, soon).await, "archived a minute after it was read back: no time to go on");
    let r = h.n.sessions.get(&owner, &id).unwrap().provider_session_ref;
    assert!(h.archived_after(&id, LATER).await, "not archived after its result was read back");
    let note = h.n.st.get(&crate::dsharchive::dsh_archive_key(&r)).unwrap();
    assert_eq!(note.as_deref(), Some(&b"1"[..]), "not noted for DSH Desktop");
    assert!(archive_reason(&h, &id).contains("by Aide"), "archived, it says: {:?}", archive_reason(&h, &id));
    assert_eq!(h.n.sessions.get(&owner, &id).unwrap().result, "做完了", "its record");

    // The owner brings it back: it stays, until its next turn is read back.
    h.n.sessions.unarchive(&owner, &id).await.unwrap();
    assert!(!h.archived_after(&id, LATER).await, "archived again after the owner brought it back");
    h.send(&id, "say 再来一轮").await;
    h.ended(&id, 2).await;
    let next = h.receipt_of(&id, 2).await;
    assert!(!h.archived_after(&id, LATER).await, "archived on the turn before's receipt");
    po.set(&next, "handled");
    h.tick().await;
    assert!(h.archived_after(&id, LATER).await, "not archived after its next turn was read back");
}

/// TestArchiveDSHLongAndInterrupted: a result longer than its receipt
/// carries is read back only once the agent fetched it whole; an
/// interrupted turn's receipt counts.
#[tokio::test(flavor = "multi_thread")]
async fn archive_dsh_long_and_interrupted() {
    let (h, po) = dsh_harness(Arc::new(aide_provider::fake::Provider));
    let handled = async |id: &str| {
        po.set(&h.receipt_of(id, 1).await, "handled");
        h.tick().await;
    };
    let long = h.start_agent(DSH_AGENT, &format!("say {}", "长".repeat(NEWS_RESULT_CHARS + 1))).await;
    h.ended(&long, 1).await;
    handled(&long).await;
    let mut other = test_client();
    other.client_id = "c_other".into();
    h.n.sessions.get(&Principal::owner(), &long).unwrap();
    let _ = h.n.sessions.get(&other, &long); // refused, or not: no read of the asker's
    assert!(
        !h.archived_after(&long, LATER).await,
        "archived with only the start of its result read by the agent that asked"
    );
    h.get(&long);
    assert!(h.archived_after(&long, LATER).await, "not archived with its whole result read");

    let cut = h.start_agent(DSH_AGENT, "hang").await;
    h.wait_status(&cut, RUNNING).await;
    h.n.sessions.interrupt_session(&h.p, &cut).unwrap();
    h.ended(&cut, 1).await;
    assert!(!h.archived_after(&cut, LATER).await, "archived before its receipt was acknowledged");
    handled(&cut).await;
    let seen = h.n.sessions.get(&Principal::owner(), &cut).unwrap().seen.turns;
    assert_eq!(seen, 0, "an interrupted turn counted as seen by the owner");
    assert!(h.archived_after(&cut, LATER).await, "an interrupted one whose receipt was acknowledged is not archived");
}

/// TestArchiveDSHReadBackNot: what stays in the list: one the owner
/// started, one of another agent's, one whose turn failed, one the owner
/// pinned or has a draft in, one with work left, and one at work again.
#[tokio::test(flavor = "multi_thread")]
async fn archive_dsh_read_back_not() {
    let (h, po) = dsh_harness(Arc::new(aide_provider::fake::Provider));
    let started = async |agent: &str, prompt: &str| {
        let id = h.start_agent(agent, prompt).await;
        h.ended(&id, 1).await;
        po.set(&h.receipt_of(&id, 1).await, "handled");
        h.tick().await;
        id
    };
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: DSH_AGENT.into(),
        prompt: "say 我自己的".into(),
        ..Default::default()
    };
    let own = h.n.sessions.start(&Principal::owner(), &req).await.unwrap().session_id;
    h.ended(&own, 1).await;
    let mut keep = vec![
        ("the owner's", own),
        ("another agent's", started("fake", "say 好了").await),
        ("failed", started(DSH_AGENT, "fail 出错了").await),
    ];
    for what in ["pinned", "with draft", "unfinished"] {
        let id = started(DSH_AGENT, "say 好了").await;
        h.n.sessions.edit_meta(&id, |m| {
            match what {
                "pinned" => m.pinned = true,
                "with draft" => {
                    m.draft = Some(crate::sessionmeta::DraftMeta { text: "x".into(), ..Default::default() })
                }
                _ => m.unfinished = Some(crate::sessionmeta::UnfinishedMeta { turn: 1, ..Default::default() }),
            }
            true
        });
        keep.push((what, id));
    }
    let waiting = started(DSH_AGENT, "say 好了").await;
    h.n.sessions.live(&waiting).unwrap().mu.lock().unwrap().pending = crate::message::Message::text("还没发出去");
    keep.push(("with a message to send", waiting));
    let busy = started(DSH_AGENT, "say 好了").await;
    h.send(&busy, "hang").await;
    h.wait_status(&busy, RUNNING).await;
    keep.push(("at work again", busy));
    let plain = started(DSH_AGENT, "say 好了").await;
    for (what, id) in &keep {
        assert!(!h.archived_after(id, LATER).await, "archived: {what}");
    }
    assert!(h.n.sessions.live(&plain).is_none(), "one with nothing to keep it stayed");
}

/// `failsToStart`: DSH making a session under the id it is given, whose
/// start then fails.
#[derive(Default)]
struct FailsToStart(Mutex<String>);

#[async_trait::async_trait]
impl aide_provider::Provider for FailsToStart {
    fn name(&self) -> String {
        DSH_AGENT.into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> Result<aide_provider::Started, aide_provider::Error> {
        *self.0.lock().unwrap() = spec.new_ref;
        Err(aide_provider::Error::new("model not offered"))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestDiscardDSHShells (工单 #317, 口径 2): each DSH session Aide makes is
/// noted before DSH makes it, also when its start fails; the plugin is
/// asked to delete them, and refuses one that got a message. Only ids Aide
/// made are ever asked about.
#[tokio::test(flavor = "multi_thread")]
async fn shells_of_dsh_sessions_discarded() {
    let bad = Arc::new(FailsToStart::default());
    let (h, _) = dsh_harness(bad.clone());
    let home = h.dir.path().join("dsh");
    std::fs::create_dir_all(&home).unwrap();
    dsh_home_is(&h.n, &home);
    let fb = start_fake_bridge(&home);
    let st = &h.n.st;
    let notes = || {
        let kv = st.with_prefix(DSH_SHELL_PREFIX).unwrap();
        let mut out: Vec<String> = kv.into_keys().map(|k| k[DSH_SHELL_PREFIX.len()..].to_string()).collect();
        out.sort();
        out
    };
    let key = |r: &str| format!("{DSH_SHELL_PREFIX}{r}");

    // A start that fails after DSH made the session leaves its id noted.
    let id = h.start_agent(DSH_AGENT, "say 好").await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while crate::sessions::turn_busy(h.get(&id).status) {
        assert!(Instant::now() < deadline, "still at work");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let made = session_id(&bad.0.lock().unwrap());
    assert!(notes().contains(&made), "noted {:?}, want {made}", notes());
    for r in notes() {
        st.delete(&key(&r)).unwrap();
    }

    // One from before there were notes; one a session of Aide's still has.
    st.delete(DSH_SHELLS_NOTED).unwrap();
    let l = h.n.sessions.live(&id).unwrap();
    l.mu.lock().unwrap().row.provider_ref = "r_old".into();
    h.n.sessions.store_row(&l, false);
    h.n.sessions.sync(Default::default()).await.unwrap();
    for r in ["r_used", "r_busy", "r_gone"] {
        st.set(&key(r), b"1000").unwrap();
    }
    h.n.sessions.note_dsh_shell(DSH_AGENT, "r_new", true); // on its way: DSH doesn't have it yet
    h.n.sessions.note_dsh_shell("claude", "r_claude", true);
    fb.set(|d| {
        d.discard_err = [("r_used", "used"), ("r_busy", "busy"), ("r_gone", "not-found"), ("r_new", "not-found")]
            .map(|(r, c)| (r.to_string(), c.to_string()))
            .into()
    });
    let discarded = || fb.mu.lock().unwrap().discarded.clone();
    let dial = async || crate::dshbridge::dial_bridge(&home.to_string_lossy(), Duration::from_secs(20)).await.unwrap();
    let mut a = DshAttacher::default();
    h.n.discard_dsh_shells(&mut dial().await, &mut a).await; // an older plugin
    assert!(discarded().is_empty() && notes().len() == 4, "asked {:?}, notes {:?}", discarded(), notes());
    fb.set(|d| d.features.get_or_insert_default().push("discard".into()));
    let mut b = dial().await;
    h.n.discard_dsh_shells(&mut b, &mut a).await;
    assert_eq!(discarded(), ["r_old"]);
    assert_eq!(notes(), ["r_busy", "r_new"]);
    assert_eq!(l.mu.lock().unwrap().row.provider_ref, "", "the session goes on in the deleted DSH session");
    let placed = st.get(&dsh_attached_key("r_old")).unwrap();
    assert!(placed.is_some(), "a deleted session would be given its place in the sidebar again");

    // DSH Desktop restarted: it has it open no more.
    fb.set(|d| _ = d.discard_err.remove("r_busy"));
    h.n.discard_dsh_shells(&mut b, &mut a).await;
    assert_eq!(discarded().len(), 1, "asked before the minute: {:?}", discarded());
    a.discard_later.clear();
    h.n.discard_dsh_shells(&mut b, &mut a).await;
    assert_eq!(discarded(), ["r_old", "r_busy"]);
    assert_eq!(notes(), ["r_new"]);
}

/// `turnEnded`: the messages from the post office a session's turn took are
/// acknowledged handled once it ends, not before.
#[tokio::test(flavor = "multi_thread")]
async fn taken_messages_handled_once_the_turn_ends() {
    let (h, _) = ack_harness("Muse", vec![]);
    let id = h.start("say one").await;
    h.ended(&id, 1).await;
    h.n.handed_to_turn(&id, "msg_taken");
    assert!(h.n.chains.acked.lock().unwrap().is_empty());
    h.n.sessions.send(&h.p, &id, "say two", &[]).await.unwrap();
    h.ended(&id, 2).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.n.chains.acked.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "never acknowledged");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*h.n.chains.acked.lock().unwrap(), [("msg_taken".to_string(), "handled")]);
    assert!(h.n.handed(&id).is_empty());
}
