//! steer_test.go: messages sent while a turn runs, which go into it or
//! wait for the next one, as their sender chose (工单 #302).

use aide_proto::aide::session::v1::{SendMode, SteerSupport};
use aide_provider::{Input, Provider, Started, Steerer};

use super::m35::WAITING;
use super::*;

pub(super) const STEER: SendMode = SendMode::SEND_MODE_STEER;
pub(super) const QUEUE: SendMode = SendMode::SEND_MODE_QUEUE;
pub(super) const UNSAID: SendMode = SendMode::SEND_MODE_UNSPECIFIED;

/// `noSteer`: the fake agent without mid-turn input, like ACP agents.
pub(super) struct NoSteer;

struct NoSteerSession(Arc<dyn aide_provider::Session>);

/// What an async method of the trait gives, as async_trait writes it: it
/// does not reach into the macro below.
pub(super) type Answered<'t> =
    std::pin::Pin<Box<dyn Future<Output = std::result::Result<(), aide_provider::Error>> + Send + 't>>;

/// The parts of a session that a wrapper of one passes on.
macro_rules! pass_on {
    () => {
        pass_on!(but pgid);
        fn pgid(&self) -> i32 {
            self.0.pgid()
        }
    };
    (but pgid) => {
        fn answer<'a, 'b, 't>(&'a self, id: &'b str, r: aide_provider::Reply) -> Answered<'t>
        where
            'a: 't,
            'b: 't,
            Self: 't,
        {
            self.0.answer(id, r)
        }
        fn interrupt<'a, 't>(&'a self) -> Answered<'t>
        where
            'a: 't,
            Self: 't,
        {
            self.0.interrupt()
        }
        fn close<'a, 't>(&'a self) -> Answered<'t>
        where
            'a: 't,
            Self: 't,
        {
            self.0.close()
        }
        fn done(&self) -> aide_provider::Done {
            self.0.done()
        }
        fn err(&self) -> Option<aide_provider::Error> {
            self.0.err()
        }
        fn last_activity(&self) -> Option<SystemTime> {
            self.0.last_activity()
        }
        fn diagnose(&self) -> aide_provider::Diagnosis {
            self.0.diagnose()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    };
}
pub(super) use pass_on;

#[async_trait::async_trait]
impl aide_provider::Session for NoSteerSession {
    async fn send(&self, input: Input) -> std::result::Result<(), aide_provider::Error> {
        self.0.send(input).await
    }
    async fn steer(&self, _input: Input) -> std::result::Result<(), aide_provider::Error> {
        Err(aide_provider::Error::new("takes input only between turns"))
    }
    pass_on!();
}

#[async_trait::async_trait]
impl Provider for NoSteer {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        let s = aide_provider::fake::Provider.start(spec).await?;
        Ok(Started { session: Arc::new(NoSteerSession(s.session)), events: s.events })
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn no_steer() -> Vec<(&'static str, Arc<dyn Provider>)> {
    vec![("nosteer", Arc::new(NoSteer))]
}

/// `ownerHarness`: a harness whose client is the owner.
pub(super) fn owner_harness(extra: Vec<(&str, Arc<dyn Provider>)>) -> Harness {
    let mut h = harness_with(Limits::default_limits(), extra);
    h.p = Principal::owner();
    h
}

fn route_name(r: EnumValue<MessageRoute>) -> String {
    use buffa::Enumeration as _;
    r.as_known().map_or("?", |r| r.proto_name()).trim_start_matches("MESSAGE_ROUTE_").to_string()
}

/// `queuedText`: what waits for the next turn, as "<route>: <text>".
fn queued_text(s: &Session) -> String {
    let out: Vec<String> = s.queued_messages.iter().map(|q| format!("{}: {}", route_name(q.route), q.text)).collect();
    out.join(" | ")
}

impl Harness {
    /// `ownerTurn`: a session of the owner's with agent, whose first turn
    /// runs prompt after it said "one".
    async fn owner_turn(&self, agent: &str, prompt: &str) -> String {
        let id = self.start_agent(agent, &format!("say one\n{prompt}")).await;
        self.said(&id, "one").await;
        id
    }

    /// `sendAs`: sends text into the session as mode says; its id is the
    /// text.
    async fn send_as(&self, id: &str, text: &str, mode: SendMode) -> Session {
        let req = SendMessageRequest {
            session_id: id.into(),
            text: text.into(),
            client_message_id: text.into(),
            mode: mode.into(),
            ..Default::default()
        };
        self.s().send_with_request(&self.p, &req).await.unwrap()
    }

    /// `routes`: the session's user messages after its first, in order, as
    /// "<turn> <route>: <text>".
    fn routes(&self, id: &str) -> String {
        let all: Vec<String> = self
            .events(id)
            .iter()
            .filter_map(|e| match &e.kind {
                Some(Kind::UserMessage(u)) => {
                    Some(format!("{} {}: {}", e.turn_id, route_name(u.route), u.text.replace("\n\n", "+")))
                }
                _ => None,
            })
            .collect();
        all[1..].join(" | ")
    }
}

fn idles(st: &[EnumValue<SessionStatus>]) -> usize {
    st.iter().filter(|s| **s == IDLE).count()
}

/// TestSendWhileRunningSteersTheTurn: a message sent while the agent works
/// joins the running turn.
#[tokio::test]
async fn send_while_running_steers_the_turn() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one\nsleep 1s\nsay two").await;
    h.said(&id, "one").await;
    h.send_now(&id, "write steered.txt from the steer\nsay steered").await;
    let sess = h.wait(&id, IDLE).await;
    let (completed, statuses) = h.turns(&id);
    assert!(
        completed.len() == 1
            && completed[0].turn == 1
            && completed[0].result == "steered"
            && completed[0].diff_stat.files_changed == 1,
        "turns: {completed:?}\n{}",
        h.dump(&id)
    );
    assert!(idles(&statuses) == 1 && sess.progress.turn_count == 1, "statuses {statuses:?}, session {sess:?}");
    let users = h.user_texts(&id);
    assert!(users.len() == 2 && users[1].starts_with("write steered.txt"), "user messages: {users:?}");
}

/// TestSendWhileRunningQueuesNextTurn: an agent that cannot take input
/// mid-turn (ACP) gets the message as the next turn, with no idle in
/// between: a caller waiting for idle gets the answer to its message.
#[tokio::test]
async fn send_while_running_queues_next_turn() {
    let h = harness_with(Limits::default_limits(), no_steer());
    // Time for both messages, on a slow runner too.
    let id = h.start_agent("nosteer", "say one\nsleep 3s\nsay first").await;
    h.said(&id, "one").await;
    h.send_now(&id, "say second").await;
    h.send_now(&id, "say third").await;
    let sess = h.wait(&id, IDLE).await;
    let (completed, statuses) = h.turns(&id);
    assert!(
        completed.len() == 2
            && completed[0].result == "first"
            && completed[1].turn == 2
            && completed[1].result == "third",
        "turns: {completed:?}\n{}",
        h.dump(&id)
    );
    assert!(idles(&statuses) == 1 && sess.progress.turn_count == 2, "an idle between the turns: {statuses:?}");
    let users = h.user_texts(&id);
    assert!(
        users.iter().any(|u| u.contains("say second\n\nsay third")),
        "both messages are the second turn's prompt: {users:?}"
    );
}

/// TestSendWhileQueuedJoinsThePrompt: messages sent before the session
/// starts join its first prompt.
#[tokio::test]
async fn send_while_queued_joins_the_prompt() {
    let h = harness(Limits { max_concurrent: 1, idle_process_ttl: BIG, ..Default::default() });
    let busy = h.start("sleep 1s\nsay busy").await;
    let id = h.start("say queued").await;
    assert_eq!(h.s().get(&h.p, &id).unwrap().status, SessionStatus::SESSION_STATUS_QUEUED);
    h.send_now(&id, "say extra").await;
    h.wait(&busy, IDLE).await;
    h.wait(&id, IDLE).await;
    let (completed, _) = h.turns(&id);
    assert!(completed.len() == 1 && completed[0].result == "extra", "turns: {completed:?}\n{}", h.dump(&id));
}

/// TestFailedTurnDropsFollowUps: a failed turn takes the messages waiting
/// for it along, and says so.
#[tokio::test]
async fn failed_turn_drops_follow_ups() {
    let h = harness_with(Limits::default_limits(), no_steer());
    let id = h.start_agent("nosteer", "say one\nsleep 1s\nfail boom").await;
    h.said(&id, "one").await;
    h.send_now(&id, "say never").await;
    h.wait(&id, IDLE).await;
    let (completed, _) = h.turns(&id);
    let told = h
        .events(&id)
        .iter()
        .filter_map(error_of)
        .any(|e| e.message.contains("1 message(s) sent during the turn were not delivered"));
    assert!(completed.len() == 1 && completed[0].is_error && told, "turns: {completed:?}\n{}", h.dump(&id));
    h.send(&id, "say again").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(tc.result == "again" && tc.turn == 2, "turn: {tc:?}");
}

/// TestSendModeSteerGoesPastTheQueue: the owner chooses per message: one
/// sent for the next turn waits, in sight, though the agent would take it
/// now; one steered goes into the running turn past those waiting, which
/// keep their order and are the next turn's prompt.
#[tokio::test]
async fn send_mode_steer_goes_past_the_queue() {
    let h = owner_harness(Vec::new());
    let id = h.owner_turn("fake", "sleep 3s\nsay first").await;
    let got = h.send_as(&id, "say A", QUEUE).await;
    assert_eq!((queued_text(&got).as_str(), got.steer), ("QUEUED: say A", SteerSupport::STEER_SUPPORT_YES.into()));
    h.send_as(&id, "say B", QUEUE).await;
    h.send_as(&id, "say now", STEER).await;
    let got = h.send_as(&id, "say C", QUEUE).await;
    assert_eq!(queued_text(&got), "QUEUED: say A | QUEUED: say B | QUEUED: say C");
    let got = h.send_as(&id, "say A", QUEUE).await; // a resend is the same message
    assert_eq!(got.queued_messages.len(), 3, "after a resend: {:?}", queued_text(&got));
    let sess = h.wait(&id, IDLE).await;
    assert_eq!(h.routes(&id), "1 STEERED: say now | 2 QUEUED: say A+say B+say C", "{}", h.dump(&id));
    let (completed, _) = h.turns(&id);
    assert!(completed.len() == 2 && completed[0].result == "now" && completed[1].result == "C", "turns: {completed:?}");
    assert!(
        sess.queued_messages.is_empty() && sess.steer == SteerSupport::STEER_SUPPORT_UNSPECIFIED,
        "once idle: queued {:?}, steer {:?}",
        queued_text(&sess),
        sess.steer
    );
}

/// TestSendModeSteerFails: a steer the agent does not take waits for the
/// next turn and says so, in the answer to the send, to its resend, and in
/// the conversation: whether its agent never takes one, or this turn does
/// not.
#[tokio::test]
async fn send_mode_steer_fails() {
    for (agent, want) in
        [("nosteer", SteerSupport::STEER_SUPPORT_AGENT_CANNOT), ("fake", SteerSupport::STEER_SUPPORT_YES)]
    {
        let h = owner_harness(no_steer());
        let id = h.start_agent(agent, "refuse-steer\nsay one\nsleep 3s\nsay first").await;
        h.said(&id, "one").await;
        for _ in 0..2 {
            // Sent, and sent again.
            let got = h.send_as(&id, "say two", STEER).await;
            assert_eq!((queued_text(&got).as_str(), got.steer), ("STEER_FAILED: say two", want.into()), "{agent}");
        }
        let got = h.send_as(&id, "say three", UNSAID).await;
        assert_eq!(queued_text(&got), "STEER_FAILED: say two | QUEUED: say three", "{agent}");
        h.wait(&id, IDLE).await;
        assert_eq!(h.routes(&id), "2 STEER_FAILED: say two+say three", "{agent}\n{}", h.dump(&id));
        // The turn it was for is over: a turn of its own, said so.
        h.send_as(&id, "say late", STEER).await;
        wait_for("the late one's turn", || h.events(&id).iter().filter_map(turn_of).any(|t| t.turn == 3)).await;
        let got = h.routes(&id);
        assert!(got.ends_with("| 3 STEER_FAILED: say late"), "{agent}: user messages {got:?}");
    }
}

/// TestSendModeWhilePreparing: sent while the agent starts, one for the
/// next turn is not put into the turn that begins, though the others are.
#[tokio::test]
async fn send_mode_while_preparing() {
    let h = owner_harness(Vec::new());
    let go_on = h.rec.hold();
    let id = h.start("sleep 1s\nsay one").await;
    h.wait(&id, SessionStatus::SESSION_STATUS_PREPARING).await;
    h.send_as(&id, "say next", QUEUE).await;
    let got = h.send_as(&id, "say also", UNSAID).await;
    assert_eq!(queued_text(&got), "QUEUED: say next");
    go_on.send_replace(true);
    h.wait(&id, IDLE).await;
    assert_eq!(h.routes(&id), "1 STEERED: say also | 2 QUEUED: say next", "{}", h.dump(&id));
}

/// TestSendModeQueueAnswersNoQuestion: one for the next turn does not
/// answer the running one's question.
#[tokio::test]
async fn send_mode_queue_answers_no_question() {
    let h = owner_harness(Vec::new());
    let id = h.owner_turn("fake", "ask Pick|Which?|red,blue").await;
    h.wait(&id, WAITING).await;
    let got = h.send_as(&id, "say later", QUEUE).await;
    assert!(
        queued_text(&got) == "QUEUED: say later" && got.progress.pending_question.is_set(),
        "queued {:?}, question {:?}",
        queued_text(&got),
        got.progress.pending_question
    );
    h.send_as(&id, "blue", UNSAID).await;
    h.said(&id, "answer: blue").await;
    h.said(&id, "later").await;
    assert_eq!(h.routes(&id), "2 QUEUED: say later");
}

/// TestSteerIntoAnothersTurn: the owner's message to a turn an agent asked
/// for has a turn of its own: the session says so before (steer) and while
/// it waits, also after a restart of aided.
#[tokio::test]
async fn steer_into_anothers_turn() {
    let h = owner_harness(Vec::new());
    let id = h.owner_turn("fake", "say first").await;
    h.wait(&id, IDLE).await;
    let agent = Principal::client(
        "c_other",
        Grant {
            project_ids: vec!["*".into()],
            agents: vec!["*".into()],
            task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
            ..Default::default()
        },
    );
    let rec = MessageReceived { message_id: "msg_1".into(), text: "do two".into(), ..Default::default() };
    h.s().deliver_message(&agent, &id, "", "say two\nsleep 2s\nsay done", rec, &[], false).await.unwrap();
    h.said(&id, "two").await;
    let got = h.send_as(&id, "say mine", STEER).await;
    assert_eq!(
        (queued_text(&got).as_str(), got.steer),
        ("STEER_FAILED: say mine", SteerSupport::STEER_SUPPORT_OTHERS_TURN.into())
    );
    let ms = h.s().load_asked(&id);
    assert!(ms.len() == 1 && ms[0].route == MessageRoute::MESSAGE_ROUTE_STEER_FAILED, "stored: {ms:?}");
    h.said(&id, "mine").await;
    assert_eq!(h.routes(&id), "3 STEER_FAILED: say mine");
}

/// `steerLog`: the fake agent noting what its sessions are steered, as it
/// comes.
#[derive(Clone, Default)]
struct SteerLog(Arc<StdMutex<Vec<String>>>);

struct SteerLogSession(Arc<dyn aide_provider::Session>, SteerLog);

impl Steerer for SteerLogSession {
    fn can_steer(&self) -> bool {
        true
    }
}

#[async_trait::async_trait]
impl aide_provider::Session for SteerLogSession {
    async fn send(&self, input: Input) -> std::result::Result<(), aide_provider::Error> {
        self.0.send(input).await
    }
    async fn steer(&self, input: Input) -> std::result::Result<(), aide_provider::Error> {
        let text = input.text.clone();
        let res = self.0.steer(input).await;
        let wait = text.len() % 3;
        self.1.0.lock().unwrap().push(text);
        tokio::time::sleep(Duration::from_millis(wait as u64)).await; // its answer takes a while
        res
    }
    fn as_steerer(&self) -> Option<&dyn Steerer> {
        Some(self)
    }
    pass_on!();
}

#[async_trait::async_trait]
impl Provider for SteerLog {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        let s = aide_provider::fake::Provider.start(spec).await?;
        Ok(Started { session: Arc::new(SteerLogSession(s.session, self.clone())), events: s.events })
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestSteersAreRecordedInOrder: messages steered at the same time from
/// two devices are in the conversation in the order the agent got them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steers_are_recorded_in_order() {
    let log = SteerLog::default();
    let h = Arc::new(owner_harness(vec![("logged", Arc::new(log.clone()))]));
    let id = h.owner_turn("logged", "sleep 5s\nsay first").await;
    let sends: Vec<_> = (1..=12)
        .map(|i| {
            let (h, id) = (h.clone(), id.clone());
            tokio::spawn(async move {
                h.send_as(&id, &format!("say {}", "x".repeat(i)), STEER).await;
            })
        })
        .collect();
    for s in sends {
        s.await.unwrap();
    }
    h.wait(&id, IDLE).await;
    let got = log.0.lock().unwrap().clone();
    assert_eq!(got.len(), 12);
    assert_eq!(h.user_texts(&id)[1..], got, "recorded, and as the agent got them");
}

/// TestInterruptDropsWhatWaits: interrupting is neither way: the turn ends
/// and what waited for the next one is not sent, as before there was a
/// choice, said in the conversation and gone from what waits.
#[tokio::test]
async fn interrupt_drops_what_waits() {
    let h = owner_harness(Vec::new());
    let id = h.owner_turn("fake", "sleep 60s\nsay first").await;
    h.send_as(&id, "say A", QUEUE).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    let sess = h.wait(&id, IDLE).await;
    assert!(sess.queued_messages.is_empty(), "still waiting: {:?}", queued_text(&sess));
    wait_for("the dropped message told", || {
        h.events(&id).iter().filter_map(error_of).any(|e| e.message.contains("not delivered"))
    })
    .await;
    assert_eq!(h.routes(&id), "");
}
