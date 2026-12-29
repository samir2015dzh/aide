//! weaknet_test.go: a message sent again over a bad network is one
//! message (工单 #115). TestReserveSentMessagePersistsAcrossStoreReopen
//! is in store/tests.rs.

use super::m35::WAITING;
use super::*;

impl Harness {
    async fn send_id(&self, id: &str, text: &str, atts: &[Attachment], cmid: &str, seq: u64) -> Session {
        let at = self.events(id).last().map_or(0, |e| e.seq);
        self.mark.lock().unwrap().insert(id.into(), at);
        self.s().send_with_id(&self.p, id, text, atts, cmid, seq).await.unwrap()
    }

    /// `userMessagesWith`: the session's user messages that carry the
    /// client_message_id cmid.
    fn user_messages_with(&self, id: &str, cmid: &str) -> Vec<String> {
        self.events(id)
            .iter()
            .filter_map(|e| match &e.kind {
                Some(Kind::UserMessage(u)) if u.client_message_ids.iter().any(|c| c == cmid) => Some(u.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// `attachmentDirs`: the directories new_message made for the session.
    pub(super) fn attachment_dirs(&self, id: &str) -> usize {
        std::fs::read_dir(self.s().attachments_dir(id))
            .map(|d| d.flatten().filter(|e| e.path().is_dir()).count())
            .unwrap_or(0)
    }
}

/// TestSendWithIDDeduplicatesWeakNetworkResend.
#[tokio::test]
async fn send_with_id_deduplicates_weak_network_resend() {
    let h = harness(Limits::default());
    let id = h.start("say first").await;
    h.wait(&id, IDLE).await;
    let seconds = |h: &Harness| h.user_texts(&id).iter().filter(|t| *t == "say second").count();
    h.send_id(&id, "say second", &[], "msg-001", 1).await;
    h.wait(&id, IDLE).await;
    assert_eq!(seconds(&h), 1);
    // The client timed out before the answer reached it, and sends again.
    let sess = h.s().send_with_id(&h.p, &id, "say second", &[], "msg-001", 1).await.unwrap();
    assert!(sess.session_id == id && sess.status == IDLE, "{sess:?}");
    h.s().sync(WriteOp::default()).await.unwrap();
    assert_eq!(seconds(&h), 1, "a resend made another message");
    assert_eq!(h.count(&id, is_turn_started), 2, "a resend began a turn");
    // Another id is another message.
    h.send_id(&id, "say third", &[], "msg-002", 2).await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.user_texts(&id), ["say first", "say second", "say third"]);
}

/// TestStreamReconnectCatchUpNoGapNoDuplicate: a client that was away
/// reads what it missed after the last event it got, all of it and
/// nothing twice.
#[tokio::test]
async fn stream_reconnect_catch_up_no_gap_no_duplicate() {
    async fn read(h: &Harness, id: &str, after: u64) -> Vec<SessionEvent> {
        let (tx, mut rx) = crate::services_m15::Sender::channel();
        let (s, p) = (h.n.sessions.clone(), h.p.clone());
        let req = StreamEventsRequest { session_id: id.into(), after_seq: after, ..Default::default() };
        let run = tokio::spawn(async move { s.stream(&p, &req, &tx).await });
        let mut out = Vec::new();
        while let Some(e) = rx.recv().await {
            out.push(e.unwrap());
        }
        run.await.unwrap().unwrap();
        out
    }
    let h = harness(Limits::default());
    let id = h.start("say alpha").await;
    h.wait(&id, IDLE).await;
    let mut got = read(&h, &id, 0).await;
    assert!(!got.is_empty(), "no events of turn 1");
    let last = got.last().unwrap().seq;
    // The client is away while turns 2 and 3 run.
    h.send_id(&id, "say beta", &[], "cmid-2", 2).await;
    h.wait(&id, IDLE).await;
    h.send_id(&id, "say gamma", &[], "cmid-3", 3).await;
    h.wait(&id, IDLE).await;
    let missed = read(&h, &id, last).await;
    assert!(!missed.is_empty(), "nothing after event {last}");
    got.extend(missed);
    let seqs = |evs: &[SessionEvent]| evs.iter().map(|e| e.seq).collect::<Vec<_>>();
    assert_eq!(seqs(&got), seqs(&h.events(&id)));
}

/// TestResendWithAttachmentsRecordsOneMessageAndOneDir: the user message a
/// send records names its client_message_id, so the sender's outbox knows
/// it arrived although the recorded text differs (here: the attached files
/// listed after it); a resend of it saves no second copy of its files.
#[tokio::test]
async fn resend_with_attachments_records_one_message_and_one_dir() {
    let h = harness(Limits::default());
    let id = h.start("say first").await;
    h.wait(&id, IDLE).await;
    let atts = [Attachment { name: "notes.txt".into(), data: b"some notes\n".to_vec(), ..Default::default() }];
    for _ in 0..2 {
        h.s().send_with_id(&h.p, &id, "say second", &atts, "cmid-att", 1).await.unwrap();
        h.wait(&id, IDLE).await;
    }
    let got = h.user_messages_with(&id, "cmid-att");
    assert_eq!(got.len(), 1, "user messages with the id\n{}", h.dump(&id));
    assert!(got[0].starts_with("say second\n\n[Aide] Attached files"), "recorded text: {:?}", got[0]);
    assert_eq!(h.attachment_dirs(&id), 1, "attachment dirs after a resend");
}

/// TestAnswerBySendEchoesClientMessageID: a message sent while the agent
/// waits answers its question: the QuestionResolved it records names the
/// send's client_message_id (no user message is recorded for it).
#[tokio::test]
async fn answer_by_send_echoes_client_message_id() {
    let h = harness(Limits::default_limits());
    let id = h.start("ask Color|Which color?|Red,Blue").await;
    h.wait(&id, WAITING).await;
    h.s().send_with_id(&h.p, &id, "red", &[], "cmid-answer", 1).await.unwrap();
    h.wait(&id, IDLE).await;
    let r = h.resolved(&id);
    assert!(r.len() == 1 && r[0].client_message_ids == ["cmid-answer"], "resolved: {r:?}");
}

/// TestConcurrentResendWaitsForFirstOutcome: a resend that comes while the
/// first send of the same id is still being delivered waits for it: when
/// the first fails, the resend is not told it was delivered, it delivers
/// the message itself.
#[tokio::test]
async fn concurrent_resend_waits_for_first_outcome() {
    let h = harness(Limits::default());
    let id = h.start("say first").await;
    h.wait(&id, IDLE).await;

    // The first send: it holds the id and has reserved it, then fails.
    let key = format!("{}\0{id}\0cmid-race", h.p.id());
    let first = h.s().hold_send(&key).await.unwrap();
    assert!(!h.n.st.reserve_sent_message(&h.p.id(), &id, "cmid-race", 1).unwrap());
    let at = h.events(&id).last().unwrap().seq;
    h.mark.lock().unwrap().insert(id.clone(), at);
    let resend = {
        let (n, p, id) = (h.n.clone(), h.p.clone(), id.clone());
        tokio::spawn(async move { n.sessions.send_with_id(&p, &id, "say second", &[], "cmid-race", 1).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!resend.is_finished(), "the resend returned while the first was in flight");
    h.n.st.forget_sent_message(&h.p.id(), &id, "cmid-race");
    drop(first);
    resend.await.unwrap().expect("the resend, after the first failed");
    h.wait(&id, IDLE).await;
    assert_eq!(h.user_messages_with(&id, "cmid-race").len(), 1, "{}", h.dump(&id));

    // Waiting is cut short by the caller with an error a client retries.
    let _first = h.s().hold_send(&key).await.unwrap();
    let call = {
        let (n, p, id) = (h.n.clone(), h.p.clone(), id.clone());
        async move { n.sessions.send_with_id(&p, &id, "say third", &[], "cmid-race", 1).await }
    };
    let e = crate::call::cut_after(Duration::from_millis(50), call).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::Unavailable, "the resend while in flight, cut short: {e:?}");
}

/// TestClientMessageIDIsBounded.
#[tokio::test]
async fn client_message_id_is_bounded() {
    let h = harness(Limits::default());
    let id = h.start("say first").await;
    h.wait(&id, IDLE).await;
    let long = "x".repeat(MAX_CLIENT_MESSAGE_ID + 1);
    let e = h.s().send_with_id(&h.p, &id, "say second", &[], &long, 1).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "over-long client_message_id: {e:?}");
}
