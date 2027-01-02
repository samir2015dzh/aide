//! The session kernel's core. The live sessions,
//! who may do what with them, starting one, listing them, taking messages
//! (into a turn, the next one, or a turn of their own) and the queue that
//! keeps them across a restart, and starting the next turn.
//!
//! # The concurrency model
//!
//! Go's, kept lock for lock, with std mutexes (the store is synchronous):
//!
//! - [`Sessions::mu`] is Go's `Sessions.mu` with the `live` map it guards:
//!   `id → Arc<Live>`, the sessions not archived.
//! - Each [`Live`] has three locks, as Go's `live`:
//!   - `steer_mu`, taken first: one message at a time into the running turn
//!     (工单 #302). A tokio mutex, the one lock held across an `.await`
//!     (the agent's steer).
//!   - `emit_mu`: orders a session's events into the writer, so its
//!     sequence numbers go in order; held while an event is numbered and
//!     queued, and while a row is stored in order with them.
//!   - `mu`, taken last: [`LiveState`], the row and the turn's state.
//!
//!   The order is `steer_mu` → `emit_mu` → `mu`, never the other way. A
//!   caller holding `mu` that needs `emit_mu` lets `mu` go first (take's
//!   `ordered`).
//! - `Sessions::mu` is held with a session's `mu` only as Go holds them
//!   (`active_for`): `Sessions::mu`, then `mu`. Everything else copies the
//!   live sessions out of the map and lets the map go before it locks one.
//! - No std mutex is held across an `.await`. What Go does while it holds
//!   a lock is synchronous here; where Go waits (a start of the same key,
//!   a worktree being reset, the agent taking a message), the lock is let
//!   go first, as Go lets it go.
//! - Go's goroutines are tokio tasks ([`go`]): a turn's events (one task
//!   per live session, M1.6's prepare and event loop), a start of the
//!   messages that waited (start_asked), the send of a turn's prompt,
//!   which a caller that goes away does not cut short (Go's
//!   `context.WithoutCancel`).
//! - Go's `ctx` is the call's (call.rs): a call whose client went away
//!   goes on, and stops waiting where Go returns `ctx.Err()`.
//! - The counts per status are atomics, as Go's.
//!
//! M1.5's part (turns stopped, archive, rollback's entry points, what the
//! owner has seen, the event stream, dispatch) and M1.6's (a turn's events
//! and statuses, the rows stored in order with them, its start, its event
//! loop and its end, the janitor) are in the files of `sessions/`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, SystemTime};

use aide_identity::pb::{Grant, TaskVisibility, Workspace};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::FailureKind;
use aide_proto::aide::session::v1::{
    AgentControl, AttachmentInfo, ErrorEvent, ListSessionsRequest, MessageReceived, MessageRoute, QueuedMessage,
    SendMessageRequest, SendMode, Session, SessionEvent, SessionProgress, SessionRescued, SessionStatus,
    StartSessionRequest, SteerSupport, TurnStarted,
};
use aide_provider::{Failure, Info, Problem, Provider};
use buffa::{EnumValue, Message as _, MessageField};
use connectrpc::ErrorCode;
use serde::{Deserialize, Serialize};

use crate::audit::AuditRecord;
use crate::machine::{Log, Machine};
use crate::message::{Message, check_attachments, files_detail, new_message};
use crate::metrics::M;
use crate::sessionmeta::{SessionMeta, bytes_list, go_marshal, nullable};
use crate::store::{SessionRow, Store, asked_key, fyi_key, start_notes_key, unsent_key};
use crate::writer::{IdemKey, WriteOp, Writer, clone_row};
use crate::{Error, Result, cerr, go_text, plain};

pub(crate) use crate::questions::turn_active;

const QUEUED: SessionStatus = SessionStatus::SESSION_STATUS_QUEUED;
const PREPARING: SessionStatus = SessionStatus::SESSION_STATUS_PREPARING;
const RUNNING: SessionStatus = SessionStatus::SESSION_STATUS_RUNNING;
const IDLE: SessionStatus = SessionStatus::SESSION_STATUS_IDLE;
const ARCHIVED: SessionStatus = SessionStatus::SESSION_STATUS_ARCHIVED;
const CRASHED: SessionStatus = SessionStatus::SESSION_STATUS_CRASHED;
const WAITING_INPUT: SessionStatus = SessionStatus::SESSION_STATUS_WAITING_INPUT;

/// A new ULID, lowercase (`strings.ToLower(ulid.Make().String())`).
pub(crate) fn new_ulid() -> String {
    use rand_core::RngCore as _;
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let mut b = [0u8; 16];
    b[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
    rand_core::OsRng.fill_bytes(&mut b[6..]);
    let v = u128::from_be_bytes(b);
    (0..26).map(|i| ALPHABET[((v >> (5 * (25 - i))) & 31) as usize] as char).collect()
}

/// Go's `go f()`: f runs by itself, on the runtime of the caller, or on a
/// thread of its own outside one (a store opened before any runtime).
pub(crate) fn go<F>(f: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(h) => {
            h.spawn(f);
        }
        Err(_) => {
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    rt.block_on(f);
                }
            });
        }
    }
}

/// `Limits`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Caps the sessions running at once; more wait queued. 0, the
    /// default: no cap.
    pub max_concurrent: usize,
    /// Liveness of a running turn (see docs/reliability-plan.md §3): the
    /// agent must write something within first_output_timeout of starting,
    /// then may stay silent for idle_timeout, or for tool_timeout while one
    /// of its tools runs (zero: no limit while a tool runs). turn_timeout
    /// caps a turn that keeps making progress (zero: no cap). start_timeout
    /// caps the start before that (the worktree and the agent's own
    /// startup), which a busy machine makes slow, not stuck: generous, and
    /// the only limit on it (zero: none).
    pub start_timeout: Duration,
    pub first_output_timeout: Duration,
    pub idle_timeout: Duration,
    pub tool_timeout: Duration,
    pub turn_timeout: Duration,
    pub idle_process_ttl: Duration,
    /// How long an idle agent process with work running in the background
    /// (provider Backgrounder) is kept, at least.
    pub background_process_ttl: Duration,
    /// How long a turn that failed on a rate limit (or a model at capacity)
    /// waits before it goes on by itself in the same conversation; the next
    /// waits are longer, then the turn fails (zero: it fails at once).
    pub retry_delay: Duration,
}

impl Limits {
    /// `DefaultLimits`.
    pub fn default_limits() -> Limits {
        Limits {
            start_timeout: Duration::from_secs(600),
            first_output_timeout: Duration::from_secs(180),
            idle_timeout: Duration::from_secs(900),
            tool_timeout: Duration::from_secs(7200),
            idle_process_ttl: Duration::from_secs(600),
            background_process_ttl: Duration::from_secs(7200),
            retry_delay: Duration::from_secs(30),
            ..Default::default()
        }
    }
}

/// `PrincipalKind`: who a call is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrincipalKind {
    Client,
    Owner,
}

/// `Principal`: the verified caller of an RPC.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Principal {
    pub(crate) kind: PrincipalKind,
    pub(crate) client_id: String,
    pub(crate) grant: Option<Grant>,
    /// An owner device's device key id, over a tunnel (signing it out ends
    /// it), and the root key id that signed its device cert (removing the
    /// root key ends it).
    pub(crate) device_key: String,
    pub(crate) signer_key: String,
    /// literal: what it sends is not a prompt of its own but a room's
    /// letter (工单 #239 R-03): no macro or #s_ reference in it is
    /// expanded. Its turn is the room's (ROOM_CONV).
    pub(crate) literal: bool,
}

/// `roomConv`: the conversation a room's letters are of (Principal.literal):
/// the owner's own messages in the session, of none, are then another
/// asker's, and wait for a turn of their own instead of going into the turn
/// whose answer goes to the room (工单 #239 R-02).
pub(crate) const ROOM_CONV: &str = "room";

impl Principal {
    /// The owner, on this machine's own behalf (no device).
    pub(crate) fn owner() -> Principal {
        Principal {
            kind: PrincipalKind::Owner,
            client_id: String::new(),
            grant: None,
            device_key: String::new(),
            signer_key: String::new(),
            literal: false,
        }
    }

    /// A client with grant g.
    pub(crate) fn client(client_id: &str, g: Grant) -> Principal {
        Principal { kind: PrincipalKind::Client, client_id: client_id.into(), grant: Some(g), ..Principal::owner() }
    }

    /// `ID`.
    pub(crate) fn id(&self) -> String {
        match self.kind {
            PrincipalKind::Owner => "owner".into(),
            PrincipalKind::Client => self.client_id.clone(),
        }
    }

    /// `Name`: the name its messages show: an agent's label, "" for the
    /// owner.
    pub(crate) fn name(&self) -> String {
        match self.kind {
            PrincipalKind::Owner => String::new(),
            PrincipalKind::Client => self.g().client_label.clone(),
        }
    }

    /// Its grant (Go reads a nil one's fields as zero values).
    pub(crate) fn g(&self) -> &Grant {
        static NONE: OnceLock<Grant> = OnceLock::new();
        self.grant.as_ref().unwrap_or_else(|| NONE.get_or_init(Grant::default))
    }
}

/// `live`: a session not archived, as this aided runs it.
pub(crate) struct Live {
    pub(crate) id: String,
    /// Its row's side_of, which never changes: read without mu.
    pub(crate) side_of: String,
    /// `steerMu`: one message at a time into the running turn, so that the
    /// session records them in the order its agent got them (工单 #302).
    /// It is taken before mu and emit_mu.
    pub(crate) steer_mu: tokio::sync::Mutex<()>,
    /// `emitMu`: orders emits of one session into the writer.
    pub(crate) emit_mu: Mutex<()>,
    pub(crate) mu: Mutex<LiveState>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live").field("id", &self.id).finish()
    }
}

/// What `live.mu` guards. M1.5 and M1.6 add the fields of their parts
/// (subscribers, drafts, the watchdog's times, prepare's cancel).
pub(crate) struct LiveState {
    pub(crate) row: SessionRow,
    pub(crate) sess: Option<Arc<dyn aide_provider::Session>>,
    pub(crate) seq: u64,
    pub(crate) persisted_seq: u64,
    pub(crate) turn: u32,
    pub(crate) last_event: SystemTime,
    /// The last event that was not an error.
    pub(crate) last_progress: SystemTime,
    pub(crate) turn_started: SystemTime,
    pub(crate) idle_since: SystemTime,
    /// The prompt of the turn to start.
    pub(crate) pending: Message,
    pub(crate) resume: bool,
    pub(crate) queued_at: SystemTime,
    pub(crate) awaiting_first: bool,
    pub(crate) tools: HashMap<String, String>,
    /// The current turn: its prompt, tool calls so far, whether its process
    /// was started with a resume, and whether it is being finished (by its
    /// result, a crash or the watchdog; only one of them finishes it).
    pub(crate) turn_msg: Message,
    pub(crate) turn_tools: usize,
    pub(crate) resumed_start: bool,
    pub(crate) finishing: bool,
    /// asker is who asked for the current (or last) turn; asked are
    /// messages from others, each waiting for a turn of its own once the
    /// session is idle (docs/agent-messages.md §7.2).
    pub(crate) asker: String,
    pub(crate) asked: Vec<Message>,
    /// Messages for information only, waiting for the next turn.
    pub(crate) fyi: Vec<Message>,
    /// The conversation of the turn's asker, where its news goes (known
    /// since this aided started; the creator's is the row's).
    pub(crate) asker_conv: String,
    /// Messages sent while the turn could not take them (starting,
    /// finishing, or an agent without mid-turn input); they become the next
    /// turn when this one succeeds.
    pub(crate) follow_ups: Vec<Message>,
    /// The store keeps messages of pending or follow_ups (save_unsent).
    pub(crate) unsent_saved: bool,
    /// The messages joined into a restarted turn's pending, taken and not
    /// given to its agent yet (工单 #239 S-02).
    pub(crate) restart_joined: Vec<Message>,
    /// The store keeps its start notes (save_start_notes).
    pub(crate) notes_saved: bool,
    /// While a rollback resets the worktree, says true when it is done
    /// (工单 #239 S-07).
    pub(crate) rollback: Option<tokio::sync::watch::Receiver<bool>>,
    /// Its terminal status went out to its subscribers, the last thing it
    /// sends; it takes no more (工单 #239 S-L07).
    pub(crate) ended: bool,
    /// The questions the agent waits on, oldest first.
    pub(crate) questions: Vec<crate::questions::Question>,
    /// Numbers the session's questions.
    pub(crate) question_seq: u32,
    /// Up to when the turn's time has been moved for waiting on questions
    /// (工单 #239 S-L11).
    pub(crate) waited_to: SystemTime,
    /// The last turn failed and no status followed it yet.
    pub(crate) turn_failed: bool,
    /// Re-runs the current turn in a fresh provider session, or resumes it
    /// after a rate limit.
    pub(crate) restarting: bool,
    /// The times the current turn went on by itself after a rate limit;
    /// retry_timer waits for the next (None: not waiting).
    pub(crate) retries: u32,
    pub(crate) retry_timer: Option<tokio::task::AbortHandle>,
    /// Why the provider conversation was dropped; the next fresh provider
    /// session is told (continuity_notice).
    pub(crate) lost_context: String,
    /// After a rollback, what the next fresh provider session is told
    /// instead; a fork's first turn is told its fork notice so.
    pub(crate) rollback_notice: String,
    /// The agent's last error this turn, and when.
    pub(crate) last_err: Option<Failure>,
    /// The id of the move to another machine under way (Continue On): it
    /// takes no new turns meanwhile.
    pub(crate) continuing: String,
    pub(crate) fork_ref: String,
    pub(crate) copy_dirty_from: String,
    pub(crate) kickoff_snapshot: String,
    pub(crate) warming: bool,
    /// Says true when the warm-up is done.
    pub(crate) warm_done: Option<tokio::sync::watch::Receiver<bool>>,
    /// The agent process row.background is of; bg_stop, why it is being
    /// let go while that work goes on ("idle", "released"; 工单 #276).
    pub(crate) bg_proc: Option<Arc<dyn aide_provider::Session>>,
    /// A DSH of Aide's own ran it last, as DSH Desktop could not
    /// (dshnative.rs).
    pub(crate) dsh_by_itself: bool,
    pub(crate) bg_stop: String,
    /// `draftShown`: what the subscribers have been sent of the reply the
    /// agent is still writing (Stream starts a stream with it).
    pub(crate) draft: String,
    pub(crate) last_user_at: SystemTime,
    /// `subs` and `followers`: the streams following the session's events
    /// (Stream), by a number of their own.
    pub(crate) subs: HashMap<u64, Sub>,
    /// `stop`: why an interrupt stopped the start being prepared (M1.6's
    /// prepare reads it).
    pub(crate) stop: Option<Failure>,
    /// An interrupt has stopped the turn that waits queued: it never
    /// starts, while that is recorded.
    pub(crate) never_runs: bool,
    /// `prepCancel`: cuts the start being prepared short.
    pub(crate) prep_cancel: Option<tokio_util::sync::CancellationToken>,
    /// `heldMemory`: kept queued while the system is short of memory.
    pub(crate) held_memory: bool,
    /// `lastCommit`, `repo`: the snapshot the worktree was last left at,
    /// and the repository it is of (a rollback sets them).
    pub(crate) last_commit: String,
    pub(crate) repo: String,
    /// The reply the agent is still writing (its drafts, M1.6): reply is
    /// all of it so far, reply_queued how much of it went to the writer
    /// (0: send it whole next), draft_timer that a send is due.
    pub(crate) reply: String,
    pub(crate) reply_queued: usize,
    pub(crate) draft_timer: bool,
    /// Why the start being prepared was cut short (the watchdog, closing):
    /// Go's context cause.
    pub(crate) prep_cause: Option<Failure>,
    /// When the start being prepared began, and when its agent's process
    /// started (a network retry's budget, 工单 #182).
    pub(crate) prep_started: SystemTime,
    pub(crate) proc_started: Option<SystemTime>,
    /// When last_err came.
    pub(crate) last_err_at: SystemTime,
    /// The turn made a call that may have changed files: its end takes a
    /// snapshot.
    pub(crate) may_have_edits: bool,
    /// The pictures the agent's messages showed this turn (shown.rs).
    pub(crate) shown: Vec<String>,
    /// The cumulative diff stat is being computed, and asked for again.
    pub(crate) stat_running: bool,
    pub(crate) stat_pending: bool,
    /// Which retry wait is current (retry_later's timer checks it).
    pub(crate) retry_epoch: u64,
    /// warming, as the gate reads it (gate.rs): M4.1 sets both.
    pub(crate) warm_flag: Arc<AtomicBool>,
}

/// `janitorEvery`: how often the janitor looks at the sessions.
pub(crate) const JANITOR_EVERY: Duration = Duration::from_secs(10);

/// A stream following a session's events (Stream): it is sent each event
/// once stored; one that falls behind is let go (its sender dropped), and
/// the client resumes by seq.
pub(crate) struct Sub {
    pub(crate) tx: tokio::sync::mpsc::Sender<SessionEvent>,
    /// It takes drafts too.
    pub(crate) partial: bool,
    /// Who follows (a Principal's id).
    pub(crate) who: String,
}

impl LiveState {
    /// A live session of row r, as Go's `&live{...}` literals start one.
    pub(crate) fn new(row: SessionRow) -> LiveState {
        let now = SystemTime::now();
        LiveState {
            row,
            sess: None,
            seq: 0,
            persisted_seq: 0,
            turn: 0,
            last_event: now,
            last_progress: now,
            turn_started: now,
            idle_since: now,
            pending: Message::default(),
            resume: false,
            queued_at: now,
            awaiting_first: false,
            tools: HashMap::new(),
            turn_msg: Message::default(),
            turn_tools: 0,
            resumed_start: false,
            finishing: false,
            asker: String::new(),
            asked: Vec::new(),
            fyi: Vec::new(),
            asker_conv: String::new(),
            follow_ups: Vec::new(),
            unsent_saved: false,
            restart_joined: Vec::new(),
            notes_saved: false,
            rollback: None,
            ended: false,
            questions: Vec::new(),
            question_seq: 0,
            waited_to: SystemTime::UNIX_EPOCH,
            turn_failed: false,
            restarting: false,
            retries: 0,
            retry_timer: None,
            lost_context: String::new(),
            rollback_notice: String::new(),
            last_err: None,
            continuing: String::new(),
            fork_ref: String::new(),
            copy_dirty_from: String::new(),
            kickoff_snapshot: String::new(),
            warming: false,
            warm_done: None,
            bg_proc: None,
            dsh_by_itself: false,
            bg_stop: String::new(),
            draft: String::new(),
            last_user_at: now,
            subs: HashMap::new(),
            stop: None,
            never_runs: false,
            prep_cancel: None,
            held_memory: false,
            last_commit: String::new(),
            repo: String::new(),
            reply: String::new(),
            reply_queued: 0,
            draft_timer: false,
            prep_cause: None,
            prep_started: now,
            proc_started: None,
            last_err_at: now,
            may_have_edits: false,
            shown: Vec::new(),
            stat_running: false,
            stat_pending: false,
            retry_epoch: 0,
            warm_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// `steerSupport`: whether a message of the owner's can go into the
    /// running turn.
    pub(crate) fn steer_support(&self) -> SteerSupport {
        if self.asker != "owner" || !self.asker_conv.is_empty() {
            return SteerSupport::STEER_SUPPORT_OTHERS_TURN;
        }
        let mut can = crate::acpregistry::default_capabilities_for(&self.row.agent, false).steer;
        if let Some(st) = self.sess.as_ref().and_then(|ps| ps.as_steerer()) {
            can = st.can_steer();
        }
        if can { SteerSupport::STEER_SUPPORT_YES } else { SteerSupport::STEER_SUPPORT_AGENT_CANNOT }
    }

    /// `waiting`: the messages that wait for the next turn, as clients see
    /// them: not those its agent, still starting, may take into this one,
    /// nor agents' messages, recorded as they came (MessageReceived).
    pub(crate) fn waiting(&self) -> Vec<QueuedMessage> {
        self.follow_ups
            .iter()
            .chain(&self.asked)
            .filter(|m| !m.quiet && m.route != MessageRoute::MESSAGE_ROUTE_UNSPECIFIED)
            .map(|m| QueuedMessage {
                text: aide_provider::truncate(&m.text, MAX_QUEUED_TEXT).0,
                attachments: m.files.clone(),
                from: m.by.clone(),
                from_name: m.by_name.clone(),
                client_message_ids: m.client_ids.clone(),
                route: m.route,
                ..Default::default()
            })
            .collect()
    }

    /// `joinsRestart`: whether take gives m to the session's turn being
    /// restarted: one waiting to retry after a rate limit, or one queued to
    /// start again.
    pub(crate) fn joins_restart(&self, m: &Message) -> bool {
        if self.warming && self.warm_done.is_some()
            || self.rollback.is_some()
            || self.asker != m.by
            || self.asker_conv != m.conv
            || m.mode == SendMode::SEND_MODE_QUEUE
        {
            return false;
        }
        if self.row.status == QUEUED {
            return self.restarting && !m.fyi;
        }
        if self.row.status == RUNNING {
            return self.retry_timer.is_some() && !self.finishing;
        }
        false
    }
}

/// `maxQueuedText` bounds the text of a Session's queued_messages, sent
/// with each change of the session.
pub(crate) const MAX_QUEUED_TEXT: usize = 4000;

/// `maxClientMessageID` bounds SendMessageRequest.client_message_id (a
/// UUID is 36 characters).
pub(crate) const MAX_CLIENT_MESSAGE_ID: usize = 128;

/// What runs by itself where a test waits (Go's `queued`, `joining`,
/// `storing`).
pub(crate) type Hook = Arc<dyn Fn() + Send + Sync>;

/// `Sessions`: the session kernel of a machine.
pub(crate) struct Sessions {
    pub(crate) st: Arc<Store>,
    pub(crate) log: Log,
    pub(crate) machine_id: String,
    pub(crate) data_dir: String,
    pub(crate) limits: Limits,
    /// The machine, for what Go gives Sessions as funcs (its agents and
    /// their checks, its defaults, pause, owner); set once it is shared.
    machine: OnceLock<Weak<Machine>>,
    /// Itself, for the tasks it starts.
    me: Weak<Sessions>,
    /// `metaMu`: one change at a time to the metadata of a session not
    /// live (edit_meta).
    pub(crate) meta_mu: Mutex<()>,
    /// `sending`: the client_message_ids being delivered now (hold_send),
    /// each told when it is done.
    sending: Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
    /// `mu` and `live`.
    pub(crate) mu: Mutex<HashMap<String, Arc<Live>>>,
    /// `counts`: live sessions per status, so hot paths never scan.
    pub(crate) counts: [AtomicI64; 10],
    /// Told when a turn starts or ends running (awake.rs).
    pub(crate) turns_changed: tokio::sync::Notify,
    /// The side chats by status, as counts (Sessions.count).
    pub(crate) side_counts: [AtomicI64; 10],
    pub(crate) w: Writer<Live>,
    /// `closing`: the machine is closing.
    pub(crate) closing: AtomicBool,
    /// Tests' hooks: `queued` runs as a turn has been queued to start an
    /// agent process, `joining` as a message has joined a turn being
    /// restarted that waits to start, `storing` as an RPC stores the row it
    /// changed of a session it found live.
    pub(crate) queued_hook: Mutex<Option<Hook>>,
    pub(crate) joining_hook: Mutex<Option<Hook>>,
    pub(crate) storing_hook: Mutex<Option<Hook>>,
    /// `dispatchMu`: one dispatch at a time, so a session is never claimed
    /// twice; `memRetry`, under it: the look at memory again while
    /// sessions wait for it.
    pub(crate) dispatch_mu: Mutex<Option<tokio::task::AbortHandle>>,
    /// `memoryLow`: whether the system is short of memory (resident's).
    pub(crate) memory_low: Mutex<Option<MemoryLow>>,
    /// `preparing`: tests' hook, as dispatch claims a session to start.
    pub(crate) preparing_hook: Mutex<Option<PreparingHook>>,
    /// The next stream's number (Sub).
    pub(crate) next_sub: std::sync::atomic::AtomicU64,
    /// Whether dispatch starts the sessions it claims (prepare): always,
    /// but in M1.4's and M1.5's tests, which look at queued sessions.
    pub(crate) prepares: AtomicBool,
    /// `prepWG`: the starts being prepared, which closing waits for.
    pub(crate) preparing: tokio_util::task::TaskTracker,
    /// `janitorEvery`: how often the janitor looks at the sessions.
    pub(crate) janitor_every: Mutex<Duration>,
    /// The sessions put off, and the timer for the next due (later.rs).
    pub(crate) laters: Mutex<crate::later::Laters>,
}

/// `memoryLow`'s func.
pub(crate) type MemoryLow = Arc<dyn Fn() -> (bool, String) + Send + Sync>;

/// `preparing`'s func, given the session claimed.
pub(crate) type PreparingHook = Arc<dyn Fn(&str) + Send + Sync>;

/// `startNotes`: what a session's next agent start is given besides its
/// prompt (a fork's provider conversation or the notice it is told, the
/// files a rescue copies), as the store keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StartNotes {
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) fork_ref: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) copy_dirty_from: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) notice: String,
}

/// `askedJSON`: a message waiting for its turn, as the store keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AskedJson {
    #[serde(default, deserialize_with = "nullable")]
    pub(crate) text: String,
    /// AttachmentInfo, each marshalled.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "bytes_list")]
    pub(crate) files: Vec<Vec<u8>>,
    #[serde(default, deserialize_with = "nullable")]
    pub(crate) by: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) by_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) conv: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) quiet: bool,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "nullable")]
    pub(crate) answer: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nullable")]
    pub(crate) client_ids: Vec<String>,
    /// What a joined message's turn records (Message.events), each
    /// marshalled.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "bytes_list")]
    pub(crate) events: Vec<Vec<u8>>,
    /// Message.route (工单 #302), a number.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub(crate) route: i32,
}

fn is_zero_i32(n: &i32) -> bool {
    *n == 0
}

/// `resumed`: a conversation an agent had outside Aide that a session goes
/// on with (工单 #181): the agent's own id of it and the folder it worked
/// in, worked in where it is (never a worktree of Aide's, never removed).
#[derive(Clone, Debug, Default)]
pub(crate) struct Resumed {
    pub(crate) r#ref: String,
    pub(crate) dir: String,
}

/// `startOpts`: how a start differs from a plain one.
#[derive(Default)]
pub(crate) struct StartOpts {
    /// A conversation it goes on with.
    pub(crate) ext: Option<Resumed>,
    /// What its first turn's fresh agent conversation is told before the
    /// prompt (a fork's).
    pub(crate) notice: String,
    pub(crate) fork_ref: String,
    /// It starts as a side chat.
    pub(crate) side: Option<SideOf>,
    pub(crate) in_place_dir: String,
    pub(crate) copy_dirty_from: String,
    pub(crate) meta: Option<SessionMeta>,
    pub(crate) rescued_event: Option<SessionRescued>,
    pub(crate) before_dispatch: Option<BeforeDispatch>,
}

/// The session a side chat is beside, and the account that one's agent runs
/// with, where its conversation is.
pub(crate) struct SideOf {
    pub(crate) id: String,
    pub(crate) account: String,
}

/// What runs as a start's session is stored, before dispatch.
pub(crate) type BeforeDispatch = Box<dyn FnOnce(&str) + Send>;

/// What take does next, once the session's locks are let go: Go's take
/// waits, answers or sends with none of them held.
enum Step {
    Done(&'static str),
    Fail(Error),
    Wait(tokio::sync::watch::Receiver<bool>),
    Answer,
    Send(Arc<dyn aide_provider::Session>),
    Steer(Arc<dyn aide_provider::Session>, u32),
}

/// The same provider session.
pub(crate) fn same_sess(a: &Arc<dyn aide_provider::Session>, b: &Arc<dyn aide_provider::Session>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

/// `continuityNotice`: tells an agent starting a fresh provider session in
/// an existing Aide session that the earlier conversation is gone.
pub(crate) fn continuity_notice(reason: &str, in_place: bool) -> String {
    let reason = if reason.is_empty() { "the agent's session ended" } else { reason };
    let (r, _) = aide_provider::truncate(&aide_provider::redact(reason), 300);
    let work = if in_place {
        "Work from previous turns is still in this directory; look at its files (and `git status` if it is a git repository) to see what was done, "
    } else {
        "Work from previous turns is still in this worktree, committed once per turn; check `git log` and `git diff` to see what was done, "
    };
    format!(
        "[Aide] The earlier conversation in this session could not be restored ({}). {work}then continue with the request below.\n\n",
        r.trim()
    )
}

/// `isTerminal`: an archived session takes no more messages until it is
/// unarchived. Nothing else ends a session.
pub(crate) fn is_terminal(s: EnumValue<SessionStatus>) -> bool {
    s == ARCHIVED
}

/// `turnBusy`: a turn is under way, from being queued to its question.
pub(crate) fn turn_busy(st: EnumValue<SessionStatus>) -> bool {
    st == QUEUED || st == PREPARING || st == RUNNING || st == WAITING_INPUT
}

/// `unavailable`: why agent can't run here, for the agent that asked.
pub(crate) fn unavailable(agent: &str, i: &Info) -> String {
    match i.problem {
        Problem::AppWithoutCli => {
            if agent == "claude" && i.detail == CLAUDE_WINDOWS_APP {
                return "claude is not on this machine yet: open the Claude app's Code page once so it downloads Claude Code".into();
            }
            format!("{agent}'s command line tool is not installed on this machine (only {} is)", i.detail)
        }
        Problem::NoProcesses => {
            format!("{agent} can't start on this machine: it is out of processes ({})", i.detail)
        }
        Problem::TimedOut => format!("{agent} on this machine did not answer when checked ({})", i.binary),
        Problem::MissingRuntime => {
            format!("{agent} on this machine can't run: {}, which runs it, is missing", i.detail)
        }
        Problem::Failed => format!("{agent} on this machine can't run: {}", i.detail),
        _ => format!("{agent} is not installed on this machine"),
    }
}

/// `claude.WindowsApp`: the Claude app as the check names it.
const CLAUDE_WINDOWS_APP: &str = "Claude";

/// `newUUID`: a random (version 4) UUID.
pub(crate) fn new_uuid() -> String {
    use rand_core::RngCore as _;
    let mut b = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut b);
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let h = |r: &[u8]| r.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", h(&b[0..4]), h(&b[4..6]), h(&b[6..8]), h(&b[8..10]), h(&b[10..]))
}

/// `reason.New`.
pub(crate) fn reason(code: ErrorCode, key: &str, msg: impl Into<String>, args: &[(&str, &str)]) -> Error {
    aide_peer::reason::new(code, key, msg, args)
}

fn archived_err(id: &str) -> Error {
    reason(
        ErrorCode::FailedPrecondition,
        "session_archived",
        format!("session {id} is archived (read-only); unarchive it to send messages"),
        &[],
    )
}

fn paused_err() -> Error {
    reason(ErrorCode::Unavailable, "machine_paused", "this machine is paused by its owner", &[])
}

/// `%q`.
fn q(s: &str) -> String {
    aide_base::goquote::quote(s)
}

impl Sessions {
    /// The sessions of st, for the machine of machine_id with its data in
    /// data_dir; its writer runs from now on.
    pub(crate) fn new(st: Arc<Store>, log: Log, machine_id: String, data_dir: String, limits: Limits) -> Arc<Sessions> {
        Arc::new_cyclic(|me: &Weak<Sessions>| {
            let deliver = me.clone();
            let stored = me.clone();
            let w = Writer::new(
                st.clone(),
                log.clone(),
                Box::new(move |l, e| {
                    if let (Some(s), Some(l)) = (deliver.upgrade(), l) {
                        s.deliver(l, e);
                    }
                }),
                Box::new(move |id| {
                    if let Some(s) = stored.upgrade() {
                        s.changed(id);
                    }
                }),
            );
            Sessions {
                st,
                log,
                machine_id,
                data_dir,
                limits,
                machine: OnceLock::new(),
                me: me.clone(),
                meta_mu: Mutex::new(()),
                sending: Mutex::new(HashMap::new()),
                mu: Mutex::new(HashMap::new()),
                counts: Default::default(),
                turns_changed: Default::default(),
                side_counts: Default::default(),
                w,
                closing: AtomicBool::new(false),
                queued_hook: Mutex::new(None),
                joining_hook: Mutex::new(None),
                storing_hook: Mutex::new(None),
                dispatch_mu: Mutex::new(None),
                memory_low: Mutex::new(Some(Arc::new(aide_sys::resident::memory_low))),
                preparing_hook: Mutex::new(None),
                next_sub: Default::default(),
                prepares: AtomicBool::new(true),
                preparing: tokio_util::task::TaskTracker::new(),
                janitor_every: Mutex::new(JANITOR_EVERY),
                laters: Default::default(),
            }
        })
    }

    /// Gives the sessions their machine, once it is shared.
    pub(crate) fn wire(&self, n: &Arc<Machine>) {
        let _ = self.machine.set(Arc::downgrade(n));
        self.register_metrics();
    }

    /// `registerMetrics`: the live sessions of each status.
    fn register_metrics(&self) {
        for i in 1..self.counts.len() {
            let st = EnumValue::from(i as i32);
            if is_terminal(st) || st.as_known().is_none() {
                continue;
            }
            let me = self.me.clone();
            let name = format!("aide_machine_sessions{{status=\"{}\"}}", crate::expand::phase_of(st));
            aide_base::metrics::DEFAULT
                .gauge_fn(&name, move || me.upgrade().map_or(0, |s| s.counts[i].load(Ordering::SeqCst)));
        }
    }

    pub(crate) fn machine(&self) -> Option<Arc<Machine>> {
        self.machine.get().and_then(Weak::upgrade)
    }

    pub(crate) fn arc(&self) -> Option<Arc<Sessions>> {
        self.me.upgrade()
    }

    /// The sessions' part of `Close`: what is queued is written, and the
    /// writer stops.
    pub(crate) fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
        self.stop_laters();
        self.w.close();
    }

    pub(crate) fn warn(&self, msg: &str, args: &[(&str, String)]) {
        (self.log)("WARN", msg, args);
    }

    pub(crate) fn info(&self, msg: &str, args: &[(&str, String)]) {
        (self.log)("INFO", msg, args);
    }

    /// The live session id, if it is one.
    pub(crate) fn live(&self, id: &str) -> Option<Arc<Live>> {
        self.mu.lock().unwrap().get(id).cloned()
    }

    /// The live sessions, copied out of the map.
    pub(crate) fn all_live(&self) -> Vec<Arc<Live>> {
        self.mu.lock().unwrap().values().cloned().collect()
    }

    /// Whether l is (still) the live session of its id.
    pub(crate) fn is_current(&self, l: &Live) -> bool {
        self.mu.lock().unwrap().get(&l.id).is_some_and(|c| std::ptr::eq(c.as_ref(), l))
    }

    fn hook(h: &Mutex<Option<Hook>>) {
        let f = h.lock().unwrap().clone();
        if let Some(f) = f {
            f();
        }
    }

    /// `agentBusy`: a session of agent runs a turn, starts, or warms its
    /// prompt cache (#214) now (工单 #222: a quota warm-up waits for it).
    pub(crate) fn agent_busy(&self, agent: &str) -> bool {
        self.all_live().iter().any(|l| {
            let st = l.mu.lock().unwrap();
            let s = st.row.status;
            st.row.agent == agent && (st.warming || s == RUNNING || s == PREPARING || s == QUEUED)
        })
    }

    /// `agentPausedUntil`: the owner paused the agent here, until a time
    /// when it resumes by itself (None: until they resume it).
    pub(crate) fn agent_paused_until(&self, agent: &str) -> (bool, Option<SystemTime>) {
        match self.machine() {
            Some(n) => n.agent_paused(agent),
            None => (false, None),
        }
    }

    /// `record`: adds an event to a live session's conversation (a message
    /// its coding agent wrote).
    pub(crate) fn record(&self, id: &str, e: SessionEvent) {
        if let Some(l) = self.live(id) {
            self.emit(&l, e);
        }
    }

    /// `count`; side: of a side chat, counted apart, so that it is in none
    /// of what is told of the machine.
    pub(crate) fn count(&self, side: bool, st: EnumValue<SessionStatus>, d: i64) {
        let counts = if side { &self.side_counts } else { &self.counts };
        let i = st.to_i32();
        if (0..counts.len() as i32).contains(&i) && !is_terminal(st) {
            counts[i as usize].fetch_add(d, Ordering::SeqCst);
            if !side && (st == PREPARING || st == RUNNING) {
                self.turns_changed.notify_one();
            }
        }
    }

    // -----------------------------------------------------------------
    // Recovery.

    /// `Recover`: loads the sessions that are not archived after a restart.
    /// Running processes from the previous daemon are killed and those
    /// sessions marked crashed. A turn whose agent never got its prompt
    /// starts again.
    pub(crate) fn recover(&self) -> Result<()> {
        let mut rows = self.st.sessions("status != ?", &[&(ARCHIVED as i32)])?;
        self.forget_lone_side_chats(&mut rows)?;
        let mut requeued = false;
        for mut r in rows {
            let had_proc = r.pgid > 0;
            if had_proc {
                // The previous daemon's agent and everything it started, if
                // still that agent (工单 #239 S-01).
                aide_provider::kill_tree(r.pgid as i32, r.pgid_start);
                r.pgid = 0;
                r.pgid_start = 0;
            }
            r.meta = self.load_session_meta(&r.id);
            r.meta_loaded = true;
            self.load_later(&mut r);
            let seq = self.st.max_seq(&r.id).unwrap_or(0);
            self.catch_up_progress(&mut r, seq);
            self.count(!r.side_of.is_empty(), r.status, 1);
            let (id, side_of) = (r.id.clone(), r.side_of.clone());
            let mut st = LiveState::new(r);
            st.seq = seq;
            st.persisted_seq = seq;
            st.turn = st.row.progress.turn_count;
            st.last_user_at = st.row.updated_at;
            st.asked = self.load_asked(&id);
            st.fyi = self.load_fyi(&id);
            let n = self.load_start_notes(&id);
            if n != StartNotes::default() {
                st.fork_ref = n.fork_ref;
                st.copy_dirty_from = n.copy_dirty_from;
                st.rollback_notice = n.notice;
                st.notes_saved = true;
            }
            st.row.queued = st.waiting();
            let has_asked = !st.asked.is_empty();
            let l = Arc::new(Live {
                id: id.clone(),
                side_of,
                steer_mu: tokio::sync::Mutex::new(()),
                emit_mu: Mutex::new(()),
                mu: Mutex::new(st),
            });
            self.mu.lock().unwrap().insert(id.clone(), l.clone());
            if had_proc {
                // Stored forgotten, or the next start would kill by the
                // number again.
                self.store_quietly(&l);
            }
            // What it took and its agent was not given (工单 #239 S-02).
            let unsent = self.load_messages(&unsent_key(&id));
            let (status, started, provider_ref) = {
                let st = l.mu.lock().unwrap();
                (st.row.status, st.row.progress.turn_started_at.is_set(), !st.row.provider_ref.is_empty())
            };
            if !unsent.is_empty() && !turn_active(status) && !started {
                // A turn that never started (queued, preparing, or its
                // start failed): it starts again, as a retry of the start or
                // a resend of a message would expect.
                let m = unsent[1..].iter().fold(unsent[0].clone(), |m, o| m.join(o));
                {
                    let mut st = l.mu.lock().unwrap();
                    st.pending = m;
                    st.resume = provider_ref;
                    st.queued_at = SystemTime::now();
                    st.unsent_saved = true;
                }
                self.set_status(&l, QUEUED, "aided restarted before the turn started: it starts again");
                requeued = true;
            } else if status != IDLE && status != CRASHED {
                {
                    let mut st = l.mu.lock().unwrap();
                    st.row.progress.pending_question = MessageField::none(); // it went with the agent process
                    if turn_active(status) || status == PREPARING {
                        let f =
                            Failure::new(FailureKind::FAILURE_KIND_AGENT_CRASHED, "aided restarted during the turn");
                        st.row.progress.last_failure = MessageField::some(f.proto());
                    }
                }
                self.set_status(&l, CRASHED, "aided restarted");
                if !unsent.is_empty() {
                    // Sent during the turn, which failed: as finishTurn drops
                    // them, a resend is taken again.
                    let _ = self.st.set(&unsent_key(&id), b"[]");
                    self.drop_queued_messages(&id, &unsent);
                    let msg = format!(
                        "{} message(s) sent during the turn were not delivered because aided restarted; send them again",
                        unsent.len()
                    );
                    let e = ErrorEvent { message: msg, ..Default::default() };
                    self.emit(&l, event(Kind::Error(Box::new(e))));
                }
            }
            if has_asked {
                // Messages that waited for a turn of their own.
                if let Some(s) = self.arc() {
                    go(async move { s.start_asked(&l).await });
                }
            }
        }
        if requeued {
            self.dispatch();
        }
        Ok(())
    }

    /// `catchUpProgress`: brings a stored row's last event up to its events
    /// (工单 #285): the row is stored with some events only, and events
    /// after it (the agent's output between turns, an error said after a
    /// turn) leave it behind. Read back after a restart as it was stored,
    /// the session would be an earlier state than the one its owner's
    /// devices hold, and they would keep that one, and drop every change
    /// after it that is no event, such as what the owner has seen of it.
    pub(crate) fn catch_up_progress(&self, r: &mut SessionRow, seq: u64) {
        let p = &mut r.progress;
        if seq <= p.last_event_seq {
            return;
        }
        p.last_event_seq = seq;
        if let Ok(evs) = self.st.events(&r.id, seq - 1, 1)
            && evs.len() == 1
            && evs[0].ts.is_set()
        {
            p.last_event_at = evs[0].ts.clone();
        }
    }

    // -----------------------------------------------------------------
    // Authorization helpers.

    /// `canRead`.
    pub(crate) fn can_read(&self, p: &Principal, r: &SessionRow) -> bool {
        if !r.side_of.is_empty() && p.kind != PrincipalKind::Owner {
            return false; // a side chat is the owner's alone
        }
        if p.kind == PrincipalKind::Owner || r.created_by == p.client_id {
            return true;
        }
        let g = p.g();
        g.task_visibility == TaskVisibility::TASK_VISIBILITY_ALL && aide_identity::allows(&g.project_ids, &r.project_id)
    }

    /// `canWrite`: the client that started the session, or Her, whose grant
    /// (her_machine_id) acts on every session she may read (docs/her-team.md
    /// §6.1); the owner, on a session one of the owner's devices started.
    /// An agent's session stays the agent's to drive.
    pub(crate) fn can_write(&self, p: &Principal, r: &SessionRow) -> bool {
        if p.kind == PrincipalKind::Owner {
            return r.created_by == p.id();
        }
        let Some(g) = &p.grant else { return false };
        if !aide_identity::allows(&g.project_ids, &r.project_id) || !aide_identity::allows(&g.agents, &r.agent) {
            return false;
        }
        r.created_by == p.client_id || !g.her_machine_id.is_empty() && self.can_read(p, r)
    }

    /// `canControl`: who may interrupt or archive r. The owner, on any
    /// session; whoever may write it; and the owner's personal agents, which
    /// act for the owner (工单 #284): on any session of the account they can
    /// see, within their grant's projects and agents, whoever started it.
    pub(crate) fn can_control(&self, p: &Principal, r: &SessionRow) -> bool {
        p.kind == PrincipalKind::Owner || self.can_write(p, r) || self.for_owner(p, r)
    }

    /// `forOwner`: p is a personal agent of this machine's owner that may
    /// stop r for the owner, though it did not start r (can_control).
    pub(crate) fn for_owner(&self, p: &Principal, r: &SessionRow) -> bool {
        let g = p.g();
        if p.kind != PrincipalKind::Client || r.created_by == p.client_id || !aide_identity::personal_agent(g) {
            return false;
        }
        let owner = self.machine().map(|n| n.owner_id()).unwrap_or_default();
        if owner.is_empty() || g.owner_id.is_empty() || g.owner_id != owner {
            return false;
        }
        self.can_read(p, r)
            && aide_identity::allows(&g.project_ids, &r.project_id)
            && aide_identity::allows(&g.agents, &r.agent)
    }

    /// `findToControl`: find for an interrupt or an archive (can_control).
    pub(crate) fn find_to_control(&self, p: &Principal, id: &str) -> Result<(Option<Arc<Live>>, SessionRow)> {
        let (l, r) = self.find(p, id, false)?;
        if !self.can_control(p, &r) {
            return Err(cerr(
                ErrorCode::PermissionDenied,
                "only the client that started the session, the owner or the owner's personal agents may stop or archive it",
            ));
        }
        Ok((l, r))
    }

    /// `controlledFor`: records in r's session that an agent stopped or
    /// archived it for the owner (工单 #284).
    pub(crate) fn controlled_for(&self, l: &Arc<Live>, p: &Principal, r: &SessionRow, action: &str) {
        if p.kind != PrincipalKind::Client || r.created_by == p.client_id {
            return;
        }
        let c =
            AgentControl { action: action.into(), by: p.client_id.clone(), by_name: p.name(), ..Default::default() };
        self.emit(l, event(Kind::AgentControl(Box::new(c))));
    }

    /// `find`: session id as p may see it, live or archived; write: p must
    /// be one that may change it.
    pub(crate) fn find(&self, p: &Principal, id: &str, write: bool) -> Result<(Option<Arc<Live>>, SessionRow)> {
        let l = self.live(id);
        let r = match &l {
            Some(l) => Some(clone_row(&l.mu.lock().unwrap().row)),
            None => self.st.session(id)?,
        };
        let r = match r {
            Some(r) if self.can_read(p, &r) => r,
            _ => {
                // Keyed (session_not_found): the owner's devices tell a
                // session that is gone from one they cannot read now, and
                // forget what they kept of it (工单 #297 #35).
                return Err(reason(
                    ErrorCode::NotFound,
                    "session_not_found",
                    format!("session {id} not found"),
                    &[("session", id)],
                ));
            }
        };
        if write && !self.can_write(p, &r) {
            if p.kind == PrincipalKind::Owner {
                return Err(cerr(
                    ErrorCode::PermissionDenied,
                    format!(
                        "session {id} was started by an agent: only it sends the session messages (you can answer its questions or interrupt it)"
                    ),
                ));
            }
            return Err(cerr(ErrorCode::PermissionDenied, "only the client that started the session may change it"));
        }
        Ok((l, r))
    }

    /// `expandPrompt`: text expanded for p, with the sessions it references
    /// that p can read.
    pub(crate) fn expand_prompt(&self, p: &Principal, text: &str) -> Result<String> {
        crate::expand::expand_prompt(p.literal, text, |id| self.find(p, id, false).ok().map(|(_, r)| r))
    }

    /// `attachmentsDir`: a session's attached files, outside its worktree;
    /// removed with the worktree.
    pub(crate) fn attachments_dir(&self, id: &str) -> String {
        aide_base::paths::join(&[&self.data_dir, "sessions", id, "attachments"])
    }

    // -----------------------------------------------------------------
    // RPC operations.

    /// `Start`: starts a session for a client, within its grant, or for the
    /// owner from one of the owner's devices, on any project and coding
    /// agent here (created_by "owner"; docs/technical-design.md §3.4).
    pub(crate) async fn start(&self, p: &Principal, req: &StartSessionRequest) -> Result<Session> {
        self.start_with(p, req, StartOpts::default()).await
    }

    /// `start`.
    pub(crate) async fn start_with(
        &self,
        p: &Principal,
        req: &StartSessionRequest,
        opts: StartOpts,
    ) -> Result<Session> {
        let mut req = req.clone();
        let owner = p.kind == PrincipalKind::Owner;
        let g = p.g().clone();
        let n = self.machine().ok_or_else(|| plain("the machine is closed"))?;
        let _held = if !req.idempotency_key.is_empty() {
            // One start of a key at a time (工单 #239 S-03): a retry that
            // comes while the first is being made waits, then finds its
            // session (or, when it failed, tries itself).
            let held = self.hold_send(&format!("start\0{}\0{}", p.id(), req.idempotency_key)).await?;
            let id = self.st.idempotent(&p.id(), &req.idempotency_key)?;
            if !id.is_empty() {
                let (l, r) = self.find(p, &id, false)?;
                let r = match l {
                    Some(l) => clone_row(&l.mu.lock().unwrap().row),
                    None => r,
                };
                return Ok(self.to_proto(&r));
            }
            Some(held)
        } else {
            None
        };
        if n.is_paused() {
            return Err(paused_err());
        }
        if !owner && !aide_identity::allows(&g.agents, &req.agent) {
            return Err(cerr(
                ErrorCode::PermissionDenied,
                format!("agent {} is not in this client's grant", q(&req.agent)),
            ));
        }
        let Some(prov) = n.provider(&req.agent) else {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("unknown agent {} (one of: {})", q(&req.agent), crate::machine::agent_names().join(", ")),
            ));
        };
        let mut repo = None;
        if !req.repo.is_empty() {
            if !req.project_id.is_empty() {
                return Err(cerr(ErrorCode::InvalidArgument, "give a project or a repository, not both"));
            }
            let r = crate::repo::parse_github_repo(&req.repo).map_err(|e| cerr(ErrorCode::InvalidArgument, e))?;
            req.project_id = r.project_id();
            if !owner && !aide_identity::allows(&g.project_ids, &req.project_id) {
                return Err(cerr(
                    ErrorCode::PermissionDenied,
                    format!(
                        "GitHub repository {r} is not in this client's grant: it needs a grant for every project, or for project {}",
                        q(&req.project_id)
                    ),
                ));
            }
            repo = Some(r);
        }
        // No project named: the agent's default workspace here (工单 #230),
        // never a list's first, never none; without one, said so.
        if req.project_id.is_empty() && req.repo.is_empty() {
            let def = n.default_project(&req.agent);
            if def.is_empty() {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "no_default_project",
                    format!(
                        "no project named, and {} has no default workspace on this machine: name a project, or set one of its projects as its default (add a project first if it has none)",
                        req.agent
                    ),
                    &[("agent", &req.agent)],
                ));
            }
            req.project_id = def;
        }
        // A project merged into another (工单 #298): a client, a contact or
        // a room that still names it starts in the one kept (the same
        // folder), which its grant must allow.
        let to = self.st.merged_into(&req.project_id)?;
        if !to.is_empty() {
            req.project_id = to;
        }
        if !owner && req.project_id == crate::projectname::AIDE_BRIDGE_PROJECT {
            return Err(cerr(
                ErrorCode::PermissionDenied,
                format!("project {} is reserved for the owner", q(&req.project_id)),
            ));
        }
        if !owner && !aide_identity::allows(&g.project_ids, &req.project_id) {
            return Err(cerr(
                ErrorCode::PermissionDenied,
                format!("project {} is not in this client's grant", q(&req.project_id)),
            ));
        }
        if let (true, until) = self.agent_paused_until(&req.agent) {
            let Some(until) = until else {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "agent_paused",
                    format!(
                        "{} is paused on this machine by its owner: resume it to start sessions with it",
                        req.agent
                    ),
                    &[("agent", &req.agent)],
                ));
            };
            let at = rfc3339_utc(until);
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "agent_paused_until",
                format!("{} is paused on this machine by its owner until {at}", req.agent),
                &[("agent", &req.agent), ("until", &at)],
            ));
        }
        let mut proj = self.st.project(&req.project_id)?;
        let new_project = repo.is_some() && proj.is_none();
        if let Some(r) = &repo {
            proj = Some(crate::repo::repo_project(&self.data_dir, proj, r)?);
        }
        let Some(proj) = proj else {
            return Err(reason(
                ErrorCode::NotFound,
                "project_missing",
                format!("project {} does not exist on this machine", q(&req.project_id)),
                &[("project", &req.project_id)],
            ));
        };
        if !proj.allows_agent(&req.agent) {
            return Err(cerr(
                ErrorCode::PermissionDenied,
                format!(
                    "project {} is not set up for agent {} (it is for: {})",
                    q(&req.project_id),
                    q(&req.agent),
                    proj.agents.join(", ")
                ),
            ));
        }
        if proj.in_place() && !req.base_ref.is_empty() {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("project {} works in place (no worktree), so it has no base ref", q(&req.project_id)),
            ));
        }
        let why = n.out_of_processes();
        if !why.is_empty() {
            return Err(cerr(
                ErrorCode::Unavailable,
                format!(
                    "this machine can't start programs now: {why}; start the session on another machine, or ask the owner to quit what holds them"
                ),
            ));
        }
        let info = n.provider_info(&req.agent).await;
        if !info.available {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "agent_unavailable",
                unavailable(&req.agent, &info),
                &[("agent", &req.agent)],
            ));
        }
        let set = self.start_settings(&n, &req, &proj, prov.as_ref(), info, false)?;
        let acp_auto_allow = crate::sessionmeta::resolve_start_auto_allow(
            &req.acp_auto_allow,
            &crate::sessionmeta::project_auto_allow(&self.st, &proj.id),
        )?;
        // Saved Agent recipe validation (#267): fail explicitly when any
        // referenced skill or MCP server is missing rather than silently
        // downgrading.
        let (recipe_prompt, recipe_mcp) =
            self.resolve_saved_agent_recipe(&proj.path, &req.system_prompt, &req.skills, &req.mcp_servers)?;
        let outputs = crate::outputs::expected_outputs(&req.expected_outputs)?;
        if req.prompt.trim().is_empty() && req.attachments.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "prompt is empty"));
        }
        check_attachments(&req.prompt, &req.attachments)?;
        let text = self.expand_prompt(p, &req.prompt)?;
        let max = g.max_concurrent_sessions;
        if max > 0 && self.active_for(&p.client_id) >= max as usize {
            return Err(cerr(ErrorCode::ResourceExhausted, format!("this client already has {max} active sessions")));
        }
        let (mut base_ref, mut repo_branch) = (req.base_ref.clone(), String::new());
        if let Some(r) = &repo {
            // Reached now, so that one the machine can't reach fails here;
            // it is cloned or fetched as the session starts.
            repo_branch = crate::workspace::remote_branch(r, &req.base_ref).await?;
            base_ref = format!("refs/remotes/origin/{repo_branch}");
            if new_project {
                self.st.put_project(&proj)?;
                crate::feed::project_changed(self, &proj.id);
            }
        }
        let short = self.machine_id.strip_prefix("m_").unwrap_or(&self.machine_id);
        let id = format!("s_{}_{}", &short[..short.len().min(8)], new_ulid());
        let mut prompt = new_message(&self.attachments_dir(&id), &text, &req.attachments)
            .map_err(|e| plain(format!("saving attachments: {}", aide_base::gofile::errno_text(&e))))?;
        let now = SystemTime::now();
        let mut title = aide_provider::clean_title(&req.title);
        if title.is_empty() {
            title = aide_provider::clean_title(&req.prompt);
        }
        let mut meta = opts.meta.unwrap_or_default();
        meta.acp_auto_allow = acp_auto_allow;
        meta.requested_model = req.model.clone();
        meta.requested_effort = req.effort.clone();
        meta.requested_mode = req.mode.clone();
        if req.auto_warmup {
            meta.auto_warmup = true;
        }
        if !req.saved_agent_id.is_empty() {
            meta.saved_agent_id = req.saved_agent_id.clone();
        }
        if !recipe_prompt.is_empty() {
            meta.system_prompt = recipe_prompt;
        }
        if !req.skills.is_empty() {
            meta.skills = req.skills.clone();
        }
        if !recipe_mcp.is_empty() {
            meta.mcp_servers = recipe_mcp.iter().map(crate::sessionmeta::MetaMcpServer::of).collect();
        }
        if !outputs.is_empty() {
            meta.expected_outputs = outputs;
        }
        meta.expect_pull_request = req.expect_pull_request;
        meta.title_by = String::new();
        if !aide_provider::clean_title(&req.title).is_empty() {
            meta.title_by = crate::titles::TITLE_SET.into();
        }
        let mut r = SessionRow {
            id: id.clone(),
            project_id: req.project_id.clone(),
            agent: req.agent.clone(),
            status: QUEUED.into(),
            created_by: p.id(),
            grant_id: g.grant_id.clone(),
            model: set.model.clone(),
            effort: set.effort.clone(),
            speed: set.speed,
            mode: set.mode.clone(),
            base_commit: base_ref,
            workspace: proj.workspace,
            question_timeout: -1,
            title,
            conversation: req.conversation.clone(),
            progress: SessionProgress { phase: "queued".into(), ..Default::default() },
            created_at: now,
            updated_at: now,
            meta_loaded: true,
            meta,
            ..Default::default()
        };
        if let Some(rp) = &repo {
            r.repo = rp.to_string();
            r.repo_url = rp.url.clone();
            r.repo_branch = repo_branch;
        }
        // It keeps the agent's account it starts with for its life (工单
        // #191); one Claude Code kept on its own is in its normal home's.
        if opts.ext.is_none() {
            r.account = self.active_account(&req.agent);
        }
        if let Some(side) = opts.side {
            (r.side_of, r.account) = (side.id, side.account);
            r.mode = aide_provider::PRESET_READ_ONLY.into();
        }
        if !opts.in_place_dir.is_empty() {
            r.workspace = Workspace::WORKSPACE_IN_PLACE.into();
            r.worktree = opts.in_place_dir.clone();
        }
        if let Some(ext) = &opts.ext {
            // In its own folder, resuming its conversation from the first
            // turn.
            r.workspace = Workspace::WORKSPACE_IN_PLACE.into();
            r.worktree = ext.dir.clone();
            r.provider_ref = ext.r#ref.clone();
        }
        if let Some(t) = req.question_timeout_seconds {
            r.question_timeout = i64::from(t);
        }
        self.count(!r.side_of.is_empty(), r.status, 1);
        let side_of = r.side_of.clone();
        prompt.by = p.id();
        prompt.conv = req.conversation.clone();
        prompt.by_name = p.name();
        if p.literal {
            prompt.conv = ROOM_CONV.into();
        }
        let mut st = LiveState::new(r);
        st.asker = p.id();
        st.asker_conv = prompt.conv.clone();
        st.resume = opts.ext.is_some();
        st.rollback_notice = opts.notice;
        st.fork_ref = opts.fork_ref;
        st.copy_dirty_from = opts.copy_dirty_from;
        st.last_event = now;
        st.queued_at = now;
        st.last_user_at = now;
        let prompt_files = prompt.files.clone();
        st.pending = prompt;
        // Before the session is stored: its prompt is never lost (工单 #239
        // S-02).
        self.save_unsent(&mut st, &id);
        self.save_start_notes(&mut st, &id);
        let l = Arc::new(Live {
            id: id.clone(),
            side_of: side_of.clone(),
            steer_mu: tokio::sync::Mutex::new(()),
            emit_mu: Mutex::new(()),
            mu: Mutex::new(st),
        });
        self.mu.lock().unwrap().insert(id.clone(), l.clone());
        self.audit_log(AuditRecord {
            kind: "session.start".into(),
            subject: p.id(),
            session: id.clone(),
            action: format!("{} {}", req.agent, req.project_id),
            decision: "allow".into(),
            detail: format!("prompt_sha={}{}", crate::audit::sha(&req.prompt), files_detail(&prompt_files)),
            ..Default::default()
        });
        self.audit_plugin_command(p, &id, &req.prompt);
        // The QUEUED status event carries the row; wait for it (and the
        // idempotency key) to commit so a started session survives a crash.
        // Not the row's status: once live, dispatch may already be moving
        // it on.
        let queued = status_event(QUEUED, "");
        self.emit(&l, queued);
        if let Some(e) = opts.rescued_event {
            self.emit(&l, event(Kind::SessionRescued(Box::new(e))));
        }
        let idem = (!req.idempotency_key.is_empty()).then(|| IdemKey {
            client_id: p.id(),
            key: req.idempotency_key.clone(),
            session_id: id.clone(),
        });
        let commit = std::time::Instant::now();
        let stored = self.sync(WriteOp { idem, ..Default::default() }).await;
        M.start_commit.since(commit);
        if let Err(e) = stored {
            // Never stored: forget it.
            self.mu.lock().unwrap().remove(&id);
            let st = l.mu.lock().unwrap().row.status;
            self.count(!side_of.is_empty(), st, -1);
            return Err(e);
        }
        {
            // As it is now: it may have changed since it went live.
            let st = l.mu.lock().unwrap();
            if !st.row.meta.is_zero() {
                self.save_session_meta(&id, &st.row.meta);
            }
        }
        // What the notice tells of it, as it is before dispatch.
        let ns = (!owner).then(|| NoticeSession::of(&id, &l.mu.lock().unwrap()));
        if let Some(f) = opts.before_dispatch {
            f(&id);
        }
        self.dispatch();
        if let Some(ns) = ns
            && let Some(me) = self.arc()
        {
            // The owner hears of a session an agent started.
            go(async move { me.notice(ns, status_event(QUEUED, "")) });
        }
        let st = l.mu.lock().unwrap();
        Ok(self.to_proto(&st.row))
    }

    /// The writer's `sync`: op committed, waited for without blocking the
    /// runtime.
    pub(crate) async fn sync(&self, op: WriteOp<Live>) -> Result<()> {
        self.w.sync(op).await
    }

    /// `startSettings`: what a session of req in proj runs with, refusing a
    /// model, effort or mode the agent does not offer here. The client's
    /// model, effort and mode, else the machine's defaults; what neither
    /// sets follows the agent's own configuration. A DSH session's
    /// permission preset not chosen for it is its project's, when the
    /// project has one, before the machine's. later: the session starts
    /// later (an automation's, checked as it is saved, 工单 #189), so what
    /// an ACP agent tells only once a session of it ran here, its modes and
    /// its models' efforts, is not refused while not told yet.
    pub(crate) fn start_settings(
        &self,
        n: &Machine,
        req: &StartSessionRequest,
        proj: &crate::store::Project,
        prov: &dyn Provider,
        mut info: Info,
        later: bool,
    ) -> Result<aide_provider::Settings> {
        use crate::defaults::{
            check_ceiling, check_default_mode, check_mode, check_settings, claude_ceiling, has_mode,
        };
        let mut set = n.agent_defaults(&req.agent);
        let mut project_mode = String::new();
        if req.agent == crate::defaults::DSH_AGENT || req.agent == "antigravity" && has_mode(&info, &proj.dsh_preset) {
            // Antigravity takes it where it has a mode of that name (the
            // three presets DSH and it share, 工单 #111); one of DSH's own
            // presets is no reason to refuse its sessions, which then start
            // with the machine's default for it.
            project_mode = proj.dsh_preset.clone();
        }
        let ceiling = claude_ceiling(&req.agent, Some(proj));
        if !ceiling.is_empty() {
            // A Claude Code session is held to its project's preset (工单
            // #200), which it starts in when none is chosen for it, as
            // DSH's do.
            project_mode = ceiling;
        }
        let or = |a: &str, b: &str| if a.is_empty() { b.to_string() } else { a.to_string() };
        set.model = or(&req.model, &set.model);
        set.effort = or(&req.effort, &set.effort);
        set.mode = or(&req.mode, &or(&project_mode, &set.mode));
        // No mode chosen, for the session, its project or by the machine:
        // the agent's own default, as agent list shows it (default_mode),
        // named to the agent and recorded as the session's mode, never left
        // out (工单 #280). Claude Code's provider runs "" as its own default
        // itself, which its sessions keep showing as that (工单 #200).
        let own_mode = req.agent != "claude";
        if own_mode {
            set.mode = or(&set.mode, &info.own.mode);
        }
        if prov.scoped_models() {
            // Its models are its sessions' catalogs, not the machine's list
            // (工单 #197): an effort none told of yet is the agent's to
            // refuse, at the start, not Aide's.
            info.some_efforts = true;
        }
        let untold = later && crate::defaults::is_acp(prov);
        if untold && info.models.is_empty() {
            info.some_efforts = true;
        }
        check_settings(&req.agent, &info, &req.model, &req.effort, &or(&set.model, &info.own.model))?;
        if untold && info.modes.is_empty() {
            return Ok(set);
        }
        check_mode(&req.agent, &info, &or(&req.mode, &project_mode))?;
        check_default_mode(&req.agent, &info, &set.mode, own_mode)?;
        check_ceiling(&req.agent, Some(proj), &set.mode)?;
        Ok(set)
    }

    /// `activeFor`: the sessions of client with a turn under way. Holds
    /// Sessions::mu, then each session's mu, as Go does.
    pub(crate) fn active_for(&self, client_id: &str) -> usize {
        let live = self.mu.lock().unwrap();
        live.values()
            .filter(|l| {
                let st = l.mu.lock().unwrap();
                let s = st.row.status;
                st.row.created_by == client_id && (s == QUEUED || s == PREPARING || turn_active(s))
            })
            .count()
    }

    /// `Counts`: live sessions by status ("running", "idle", ...).
    pub(crate) fn counts(&self) -> std::collections::BTreeMap<String, u32> {
        let mut out = std::collections::BTreeMap::new();
        for (i, c) in self.counts.iter().enumerate() {
            let n = c.load(Ordering::SeqCst);
            if n > 0 {
                out.insert(crate::expand::phase_of(EnumValue::from(i as i32)), n as u32);
            }
        }
        out
    }

    fn count_of(&self, s: SessionStatus) -> i64 {
        self.counts[s as usize].load(Ordering::SeqCst)
    }

    /// `Running`: the sessions that hold a slot.
    pub(crate) fn running(&self) -> usize {
        (self.count_of(PREPARING) + self.count_of(RUNNING) + self.count_of(WAITING_INPUT)) as usize
    }

    /// Whether a turn runs here, or its agent is being started for it: not
    /// one waiting for an answer, nor one queued.
    pub(crate) fn turn_runs(&self) -> bool {
        self.count_of(PREPARING) + self.count_of(RUNNING) > 0
    }

    /// `Busy`: the sessions a restart would stop, side chats too.
    pub(crate) fn busy(&self) -> usize {
        let side =
            [QUEUED, PREPARING, RUNNING, WAITING_INPUT].map(|s| self.side_counts[s as usize].load(Ordering::SeqCst));
        self.running() + (self.count_of(QUEUED) + side.iter().sum::<i64>()) as usize
    }

    /// `Get`.
    pub(crate) fn get(&self, p: &Principal, id: &str) -> Result<Session> {
        let (l, r) = self.find(p, id, false)?;
        let Some(l) = l else {
            return Ok(crate::drafts::owners_only(p, self.to_proto(&r)));
        };
        // The live row, changed by the session's tasks.
        let sess = {
            let _st = l.mu.lock().unwrap();
            crate::drafts::owners_only(p, self.to_proto(&r))
        };
        self.note_result_read(p, &sess);
        Ok(sess)
    }

    /// `List`: the sessions p can read: all of them, or one page (with
    /// where the next starts) when req has a limit; in req's view.
    pub(crate) fn list(
        &self,
        p: &Principal,
        req: &ListSessionsRequest,
    ) -> Result<(Vec<Session>, Option<aide_proto::aide::session::v1::SessionCursor>)> {
        let (mut list, next) = self.list_rows(p, req)?;
        list = list.into_iter().map(|s| crate::drafts::owners_only(p, s)).collect();
        if req.view == aide_proto::aide::session::v1::SessionView::SESSION_VIEW_BASIC {
            list = aide_session::machineviews::basic_sessions(&list);
        }
        Ok((list, next))
    }

    /// `list`.
    fn list_rows(
        &self,
        p: &Principal,
        req: &ListSessionsRequest,
    ) -> Result<(Vec<Session>, Option<aide_proto::aide::session::v1::SessionCursor>)> {
        if req.limit > 0 {
            return self.list_page(p, req);
        }
        let since = req.since.as_option().and_then(|t| SystemTime::try_from(t.clone()).ok());
        let mut out = Vec::new();
        for r in self.st.sessions("", &[])? {
            let r = match self.live(&r.id) {
                Some(l) => clone_row(&l.mu.lock().unwrap().row),
                None => r,
            };
            if !r.side_of.is_empty() || !self.can_read(p, &r) {
                continue;
            }
            if req.status.to_i32() != 0 && r.status != req.status {
                continue;
            }
            if since.is_some_and(|s| r.updated_at < s) {
                continue;
            }
            out.push(self.to_proto(&r));
        }
        Ok((out, None))
    }

    /// `ActiveByProject`: the sessions with a turn in progress (queued,
    /// preparing, running, or waiting for an answer) in each project.
    pub(crate) fn active_by_project(&self) -> HashMap<String, u32> {
        let mut out = HashMap::new();
        for l in self.all_live().into_iter().filter(|l| l.side_of.is_empty()) {
            let (status, project) = {
                let st = l.mu.lock().unwrap();
                (st.row.status, st.row.project_id.clone())
            };
            if turn_busy(status) {
                *out.entry(project).or_insert(0) += 1;
            }
        }
        out
    }

    /// `Send`.
    pub(crate) async fn send(
        &self,
        p: &Principal,
        id: &str,
        text: &str,
        atts: &[aide_proto::aide::session::v1::Attachment],
    ) -> Result<Session> {
        self.send_with_id(p, id, text, atts, "", 0).await
    }

    /// `SendWithID`: delivers a message to a session, deduplicating
    /// weak-network resends that carry the same non-empty client_msg_id
    /// (工单 #115): a resend of one already taken saves nothing and starts
    /// nothing, and one that comes while the first is still being delivered
    /// waits for its outcome.
    pub(crate) async fn send_with_id(
        &self,
        p: &Principal,
        id: &str,
        text: &str,
        atts: &[aide_proto::aide::session::v1::Attachment],
        client_msg_id: &str,
        client_seq: u64,
    ) -> Result<Session> {
        let req = SendMessageRequest {
            session_id: id.into(),
            text: text.into(),
            attachments: atts.to_vec(),
            client_message_id: client_msg_id.into(),
            client_seq,
            ..Default::default()
        };
        self.send_with_request(p, &req).await
    }

    /// `SendWithRequest`: SendWithID, into the running turn or the next one
    /// as its mode says (工单 #302), preserving ForwardedInfo provenance and
    /// honoring expect_reply=false (record-only forward, 工单 #263).
    pub(crate) async fn send_with_request(&self, p: &Principal, req: &SendMessageRequest) -> Result<Session> {
        let (id, text, atts, client_msg_id) = (&req.session_id, &req.text, &req.attachments, &req.client_message_id);
        if client_msg_id.len() > MAX_CLIENT_MESSAGE_ID {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("client_message_id is {} bytes; at most {MAX_CLIENT_MESSAGE_ID}", client_msg_id.len()),
            ));
        }
        let (l, _) = self.find(p, id, true)?;
        check_attachments(text, atts)?;
        let Some(l) = l else { return Err(archived_err(id)) };
        if self.machine().is_some_and(|n| n.is_paused()) {
            return Err(paused_err());
        }
        let expanded = self.expand_prompt(p, text)?;
        let _held = if !client_msg_id.is_empty() {
            let held = self.hold_send(&format!("{}\0{id}\0{client_msg_id}", p.id())).await?;
            // Before any file is saved: a resend leaves nothing behind.
            let dup = self.st.reserve_sent_message(&p.id(), id, client_msg_id, req.client_seq)?;
            if dup {
                let st = l.mu.lock().unwrap();
                return Ok(self.to_proto(&st.row));
            }
            Some(held)
        } else {
            None
        };
        let mut m = match new_message(&self.attachments_dir(id), &expanded, atts) {
            Ok(m) => m,
            Err(e) => {
                if !client_msg_id.is_empty() {
                    self.st.forget_sent_message(&p.id(), id, client_msg_id);
                }
                return Err(plain(format!("saving attachments: {}", aide_base::gofile::errno_text(&e))));
            }
        };
        m.by = p.id();
        m.by_name = p.name();
        m.mode = req.mode;
        if p.literal {
            m.conv = ROOM_CONV.into();
        }
        if !client_msg_id.is_empty() {
            m.client_ids = vec![client_msg_id.clone()];
        }
        m.forwarded = req.forwarded.as_option().cloned();
        // Record-only forward (expect_reply=false, 工单 #263): persist the
        // forwarded UserMessage event and attachments in the target session
        // without waking the bot.
        if req.forwarded.is_set() && req.expect_reply == Some(false) {
            self.emit_user(&l, &m);
            let sess = {
                let mut st = l.mu.lock().unwrap();
                st.row.updated_at = SystemTime::now();
                self.to_proto(&st.row)
            };
            self.store_row(&l, false);
            self.audit_log(AuditRecord {
                kind: "session.forward".into(),
                subject: p.id(),
                session: id.clone(),
                decision: "allow".into(),
                detail: format!("record_only=true{}", files_detail(&m.files)),
                ..Default::default()
            });
            return Ok(sess);
        }
        // A message now: no resume waits for the quota (工单 #297 #4).
        self.quota_resume_off(id, false);
        let files = m.files.clone();
        let dropped = m.clone();
        let (delivered, res) = self.take(&l, m).await;
        if let Err(e) = res {
            // Not taken: nothing of it stays, and a resend may try again.
            // Taken but its turn failed to start: the session recorded it,
            // so a resend is the same message and is not taken twice.
            if delivered.is_empty() {
                dropped.drop_files();
                if !client_msg_id.is_empty() {
                    self.st.forget_sent_message(&p.id(), id, client_msg_id);
                }
            }
            return Err(e);
        }
        self.audit_log(AuditRecord {
            kind: "session.send".into(),
            subject: p.id(),
            session: id.clone(),
            decision: "allow".into(),
            detail: format!("message_sha={}{}", crate::audit::sha(text), files_detail(&files)),
            ..Default::default()
        });
        self.audit_plugin_command(p, id, text);
        let st = l.mu.lock().unwrap();
        Ok(self.to_proto(&st.row))
    }

    /// `holdSend`: lets one send of a client_message_id (key) be delivered
    /// at a time: another with the same key waits until the first is done,
    /// and then finds it taken or, if it failed, tries itself. What it
    /// returns lets the key go when dropped. A caller that goes away while
    /// it waits gets an error it may retry.
    pub(crate) async fn hold_send(&self, key: &str) -> Result<HeldSend> {
        loop {
            let mut busy = {
                let mut sending = self.sending.lock().unwrap();
                match sending.get(key) {
                    Some(tx) => tx.subscribe(),
                    None => {
                        let (tx, _) = tokio::sync::watch::channel(false);
                        sending.insert(key.to_string(), tx);
                        return Ok(HeldSend { s: self.me.clone(), key: key.to_string() });
                    }
                }
            };
            tokio::select! {
                _ = busy.wait_for(|done| *done) => {}
                _ = crate::call::caller_gone() => {
                    return Err(reason(
                        ErrorCode::Unavailable,
                        "send_in_progress",
                        "the same message is still being delivered; try again",
                        &[],
                    ));
                }
            }
        }
    }

    /// `take`: delivers a message by the session's state: a new turn when
    /// idle, into the running turn when the agent takes input mid-turn,
    /// otherwise as the turn after the current one. A message from someone
    /// else than the turn's asker, an agent and its name (docs/agent-names.md
    /// §6), never goes into that turn and never answers its question: it
    /// waits for a turn of its own (docs/agent-messages.md §7.2). m.mode
    /// chooses between the running turn and the next (工单 #302): a steer
    /// goes past the messages already waiting for the next turn, which stay
    /// as they are, in their order. It says what became of m: "turn",
    /// "joined", "answer" or "queued", and the error, if any.
    pub(crate) async fn take(&self, l: &Arc<Live>, mut m: Message) -> (String, Result<()>) {
        loop {
            match self.take_step(l, &mut m) {
                Step::Done(d) => return (d.into(), Ok(())),
                Step::Fail(e) => return (String::new(), Err(e)),
                Step::Wait(mut wait) => {
                    tokio::select! {
                        _ = wait.wait_for(|done| *done) => {}
                        _ = crate::call::caller_gone() => return (String::new(), Err(plain("context canceled"))),
                    }
                }
                Step::Answer => {
                    if self.answer_with_text(l, &m.by, m.answer_text().to_string(), &m.client_ids).await {
                        return ("answer".into(), Ok(()));
                    }
                    // Answered meanwhile.
                }
                Step::Send(ps) => {
                    let res = self.send_turn(l, ps, m.clone()).await;
                    return ("turn".into(), res);
                }
                Step::Steer(ps, turn) => {
                    let steering = l.steer_mu.lock().await;
                    // Not into a turn that began while m waited for
                    // another's steer.
                    let same = {
                        let st = l.mu.lock().unwrap();
                        st.sess.as_ref().is_some_and(|s| same_sess(s, &ps))
                            && st.turn == turn
                            && st.row.status == RUNNING
                    };
                    let taken = same && self.steer(l, &ps, &m).await;
                    drop(steering);
                    if taken {
                        return ("joined".into(), Ok(()));
                    }
                    if !same {
                        continue;
                    }
                    let st = l.mu.lock().unwrap();
                    if st.row.status != RUNNING {
                        continue; // the turn ended meanwhile
                    }
                    return (self.queue_follow_up(l, st, m).into(), Ok(()));
                }
            }
        }
    }

    /// What take does with m now, with the session's locks held as Go's
    /// take holds them; what needs a wait is left to take, with them let
    /// go.
    fn take_step(&self, l: &Arc<Live>, m: &mut Message) -> Step {
        // ordered: emit_mu is held as m joins a turn being restarted, so
        // that m is recorded in that turn before an interrupt that comes
        // right then ends it (工单 #239 7.1). It is taken before mu, as emit
        // takes them.
        let mut ordered: Option<MutexGuard<'_, ()>> = None;
        loop {
            let mut st = l.mu.lock().unwrap();
            if st.joins_restart(m) != ordered.is_some() {
                if ordered.is_some() {
                    ordered = None;
                } else {
                    drop(st);
                    ordered = Some(l.emit_mu.lock().unwrap());
                    continue;
                }
            }
            if st.warming && st.warm_done.is_some() || st.rollback.is_some() {
                // Its worktree is being reset (工单 #239 S-07), or its
                // prompt cache warmed.
                let wait = st.rollback.clone().or_else(|| st.warm_done.clone()).expect("a wait");
                return Step::Wait(wait);
            }
            let status = st.row.status;
            if !st.continuing.is_empty() && (status != WAITING_INPUT || st.finishing || st.questions.is_empty()) {
                // Moving to another machine: only the question its last turn
                // asks is answered here (工单 #250).
                return Step::Fail(reason(
                    ErrorCode::FailedPrecondition,
                    "session_continuing",
                    format!("session {} is moving to another machine: send it there once it has moved", l.id),
                    &[("session", &l.id)],
                ));
            }
            if m.fyi && (status != RUNNING || st.asker != m.by || st.asker_conv != m.conv) {
                // For information only: it starts no turn and answers no
                // question; the next turn takes it (next_turn).
                st.fyi.push(m.clone());
                self.save_fyi(&st, &l.id);
                return Step::Done("queued");
            }
            if (st.asker != m.by || st.asker_conv != m.conv) && turn_busy(status) {
                st.asked.push(m.queued());
                self.save_asked(&mut st, &l.id);
                drop(st);
                drop(ordered); // storing takes emit_mu
                self.store_quietly(l); // its queued messages changed
                return Step::Done("queued");
            }
            if status == WAITING_INPUT {
                // The answer to the agent's question.
                if !(st.finishing || st.questions.is_empty() || m.mode == SendMode::SEND_MODE_QUEUE) {
                    return Step::Answer;
                }
                // The turn is being finished: its questions go with it, and
                // m waits for the next turn (工单 #239 S-L02). So does one
                // sent for the next turn before the agent asked.
            } else if status == IDLE || status == CRASHED {
                if m.mode == SendMode::SEND_MODE_STEER {
                    // The turn it was for is over.
                    *m = m.queued();
                }
                let Some((ps, taken)) = self.next_turn_locked(l, st, m.clone()) else { return Step::Done("turn") };
                *m = taken;
                return Step::Send(ps);
            } else if status == QUEUED {
                // Not started: one prompt.
                let restarting = st.restarting;
                if !(restarting && m.mode == SendMode::SEND_MODE_QUEUE) {
                    if restarting {
                        m.route = MessageRoute::MESSAGE_ROUTE_STEERED.into();
                    } else if m.mode == SendMode::SEND_MODE_STEER {
                        // The turn it was for is over.
                        *m = m.queued();
                    }
                    st.pending = st.pending.join(m);
                    if restarting {
                        st.restart_joined.push(m.clone());
                    }
                    self.save_unsent(&mut st, &l.id);
                    drop(st);
                    if restarting {
                        // A restarted turn records no prompt of its own.
                        self.emit_user_ordered(l, m);
                        drop(ordered);
                        Self::hook(&self.joining_hook);
                    }
                    return Step::Done("joined");
                }
                // That turn had begun: not into it.
            } else if status == RUNNING {
                // Not once it is being finished: that ends the turn, and m
                // waits for the next one (工单 #239 S-L01).
                if m.mode != SendMode::SEND_MODE_QUEUE {
                    if st.retry_timer.is_some() && !st.finishing {
                        // Waiting to retry after a rate limit: now, with m.
                        m.route = MessageRoute::MESSAGE_ROUTE_STEERED.into();
                        self.start_retry(l, st, m.clone(), ordered.take());
                        return Step::Done("joined");
                    }
                    if let Some(ps) = st.sess.clone()
                        && !st.finishing
                    {
                        return Step::Steer(ps, st.turn);
                    }
                }
            } else if status != PREPARING {
                return Step::Fail(archived_err(&l.id));
            }
            drop(ordered);
            return Step::Done(self.queue_follow_up(l, st, m.clone()));
        }
    }

    /// The end of take: m waits for the next turn, unless the agent, once
    /// started, takes it into this one (prepare).
    fn queue_follow_up(&self, l: &Arc<Live>, mut st: MutexGuard<'_, LiveState>, mut m: Message) -> &'static str {
        if st.row.status != PREPARING || m.mode == SendMode::SEND_MODE_QUEUE {
            m = m.queued();
        }
        st.follow_ups.push(m);
        self.save_unsent(&mut st, &l.id);
        drop(st);
        self.store_quietly(l); // its queued messages changed
        "joined"
    }

    /// `steer`: gives m to ps's running turn and records it there; false:
    /// the agent did not take it. steer_mu is held.
    async fn steer(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>, m: &Message) -> bool {
        if ps.steer(m.input()).await.is_err() {
            return false;
        }
        let mut m = m.clone();
        m.route = MessageRoute::MESSAGE_ROUTE_STEERED.into();
        {
            let mut st = l.mu.lock().unwrap();
            st.turn_msg = st.turn_msg.join(&m); // a restarted turn includes it
        }
        self.emit_user(l, &m);
        true
    }

    /// `askedBy`: whether who asked for the session's current turn.
    pub(crate) fn asked_by(l: &Live, who: &str) -> bool {
        l.mu.lock().unwrap().asker == who
    }

    /// `Deliver`: hands the session a message an agent wrote
    /// (docs/agent-messages.md §7.2): p is that agent, with its grant, which
    /// must cover the session's project and coding agent, and the session
    /// must be one it may read. text is what the coding agent is given; rec
    /// is what the session records.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn deliver_message(
        &self,
        p: &Principal,
        id: &str,
        conv: &str,
        text: &str,
        mut rec: MessageReceived,
        atts: &[aide_proto::aide::session::v1::Attachment],
        fyi: bool,
    ) -> Result<(Session, String)> {
        if p.kind != PrincipalKind::Client {
            return Err(cerr(ErrorCode::PermissionDenied, "only an agent delivers messages"));
        }
        let (l, r) = self.find(p, id, false)?;
        let g = p.g();
        if !aide_identity::allows(&g.project_ids, &r.project_id) || !aide_identity::allows(&g.agents, &r.agent) {
            return Err(cerr(ErrorCode::PermissionDenied, format!("this agent's grant does not cover session {id}")));
        }
        check_attachments(text, atts)?;
        let Some(l) = l else { return Err(archived_err(id)) };
        if self.machine().is_some_and(|n| n.is_paused()) {
            return Err(paused_err());
        }
        let mut m = new_message(&self.attachments_dir(id), text, atts)
            .map_err(|e| plain(format!("saving attachments: {}", aide_base::gofile::errno_text(&e))))?;
        m.by = p.id();
        m.conv = conv.into();
        m.by_name = p.name();
        m.quiet = true;
        m.answer = rec.text.clone();
        m.fyi = fyi;
        let files = m.files.clone();
        let dropped = m.clone();
        let (delivered, res) = self.take(&l, m).await;
        if let Err(e) = res {
            if delivered.is_empty() {
                // Not taken: nothing of it stays, as with Send (工单 #239
                // S-L08).
                dropped.drop_files();
            }
            return Err(e);
        }
        rec.delivered = delivered.clone();
        rec.attachments = files.clone();
        let detail = format!("message={} delivered={delivered}{}", rec.message_id, files_detail(&files));
        self.emit(&l, event(Kind::MessageReceived(Box::new(rec))));
        self.audit_log(AuditRecord {
            kind: "session.message".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail,
            ..Default::default()
        });
        let st = l.mu.lock().unwrap();
        Ok((self.to_proto(&st.row), delivered))
    }

    /// `emitUser`: records what the agent was given of m.
    pub(crate) fn emit_user(&self, l: &Arc<Live>, m: &Message) {
        for e in m.user_events().unwrap_or_default() {
            self.emit(l, e);
        }
    }

    /// `emitUserOrdered`: emit_user with emit_mu held.
    pub(crate) fn emit_user_ordered(&self, l: &Arc<Live>, m: &Message) {
        for e in m.user_events().unwrap_or_default() {
            self.emit_held(l, e, String::new());
        }
    }

    /// `startAsked`: begins the turn the oldest message from another asker
    /// waits for, with the later ones from that asker, once the session is
    /// idle.
    pub(crate) async fn start_asked(&self, l: &Arc<Live>) {
        let ps = {
            let mut st = l.mu.lock().unwrap();
            let s = st.row.status;
            if st.asked.is_empty() || s != IDLE && s != CRASHED || st.rollback.is_some() || !st.continuing.is_empty() {
                return;
            }
            let asked = std::mem::take(&mut st.asked);
            let mut m = asked[0].clone();
            let mut keep = Vec::new();
            for o in &asked[1..] {
                if o.by == m.by && o.conv == m.conv {
                    m = m.join(o);
                } else {
                    keep.push(o.clone());
                }
            }
            st.asked = keep;
            self.save_asked(&mut st, &l.id);
            let Some(next) = self.next_turn_locked(l, st, m) else { return };
            next
        };
        if let Err(e) = self.send_turn(l, ps.0, ps.1).await {
            self.warn("starting a waiting message's turn", &[("session", l.id.clone()), ("err", go_text(&e))]);
        }
    }

    // -----------------------------------------------------------------
    // What the store keeps of the messages waiting.

    /// `saveAsked`: stores the messages waiting for a turn of their own, so
    /// that they outlast a restart; called with mu held.
    pub(crate) fn save_asked(&self, st: &mut LiveState, id: &str) {
        st.row.queued = st.waiting();
        if let Err(e) = self.save_messages(&asked_key(id), &st.asked) {
            self.warn("storing the messages waiting for a turn", &[("session", id.into()), ("err", go_text(&e))]);
        }
    }

    /// `loadAsked`.
    pub(crate) fn load_asked(&self, id: &str) -> Vec<Message> {
        self.load_messages(&asked_key(id))
    }

    /// `saveStartNotes`: stores the session's start notes, so that they
    /// outlast a restart (工单 #239 S-02); called with mu held, after they
    /// changed.
    pub(crate) fn save_start_notes(&self, st: &mut LiveState, id: &str) {
        let n = StartNotes {
            fork_ref: st.fork_ref.clone(),
            copy_dirty_from: st.copy_dirty_from.clone(),
            notice: st.rollback_notice.clone(),
        };
        let empty = n == StartNotes::default();
        if empty && !st.notes_saved {
            return;
        }
        if let Err(e) = self.st.set(&start_notes_key(id), &go_marshal(&n)) {
            self.warn("storing what the agent's next start is told", &[("session", id.into()), ("err", go_text(&e))]);
            return;
        }
        st.notes_saved = !empty;
    }

    /// `loadStartNotes`.
    pub(crate) fn load_start_notes(&self, id: &str) -> StartNotes {
        match self.st.get(&start_notes_key(id)) {
            Ok(Some(b)) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => StartNotes::default(),
        }
    }

    /// `saveFYI`: stores the messages for information only that wait for
    /// the next turn, so that they outlast a restart (工单 #239 S-02);
    /// called with mu held.
    pub(crate) fn save_fyi(&self, st: &LiveState, id: &str) {
        if let Err(e) = self.save_messages(&fyi_key(id), &st.fyi) {
            self.warn("storing the messages for information", &[("session", id.into()), ("err", go_text(&e))]);
        }
    }

    /// `loadFYI`.
    pub(crate) fn load_fyi(&self, id: &str) -> Vec<Message> {
        let mut ms = self.load_messages(&fyi_key(id));
        for m in &mut ms {
            m.fyi = true;
        }
        ms
    }

    /// `saveMessages`: stores ms under key, as load_messages reads them.
    pub(crate) fn save_messages(&self, key: &str, ms: &[Message]) -> Result<()> {
        self.st.set(key, &messages_json(ms))
    }

    /// `loadMessages`.
    pub(crate) fn load_messages(&self, key: &str) -> Vec<Message> {
        match self.st.get(key) {
            Ok(Some(b)) => messages_of_json(&b),
            _ => Vec::new(),
        }
    }

    /// `saveUnsent`: stores what the session took that its agent was not
    /// given yet, the prompt of the turn to start (not a restarted turn's,
    /// which its agent had) and the messages that came while it could not
    /// take them, so that they outlast a restart (工单 #239 S-02); called
    /// with mu held, after they changed.
    pub(crate) fn save_unsent(&self, st: &mut LiveState, id: &str) {
        st.row.queued = st.waiting();
        let mut ms = Vec::new();
        if !st.restarting && (!st.pending.text.is_empty() || !st.pending.files.is_empty()) {
            ms.push(st.pending.clone());
        }
        if st.restarting {
            ms.extend(st.restart_joined.iter().cloned());
        }
        ms.extend(st.follow_ups.iter().cloned());
        if ms.is_empty() && !st.unsent_saved {
            return;
        }
        if let Err(e) = self.save_messages(&unsent_key(id), &ms) {
            self.warn(
                "storing the messages not yet given to the agent",
                &[("session", id.into()), ("err", go_text(&e))],
            );
            return;
        }
        st.unsent_saved = !ms.is_empty();
    }

    // -----------------------------------------------------------------
    // The next turn.

    /// `nextTurn`'s part under the lock: a turn with m, in the running agent
    /// process (whose provider session it returns, and what to give it: m
    /// after the messages for information that waited) or a new one (queued,
    /// None). It is called with mu held and lets it go.
    pub(crate) fn next_turn_locked(
        &self,
        l: &Arc<Live>,
        mut st: MutexGuard<'_, LiveState>,
        mut m: Message,
    ) -> Option<(Arc<dyn aide_provider::Session>, Message)> {
        if !st.fyi.is_empty() {
            let f = st.fyi.iter().fold(Message::default(), |f, x| f.join(x));
            let mut j = f.join(&m);
            j.by = m.by.clone(); // m's turn
            j.conv = m.conv.clone();
            j.by_name = m.by_name.clone();
            m = j;
            st.fyi.clear();
            self.save_fyi(&st, &l.id);
        }
        let ps = st.sess.clone();
        let mut alive = ps.as_ref().is_some_and(|ps| !ps.done().is_done());
        if alive && st.row.provider_ref.is_empty() && st.turn > 0 {
            // The provider conversation was dropped (refused resume,
            // context overflow): continue in a fresh process.
            alive = false;
            st.sess = None;
            st.row.pgid = 0;
            if let Some(ps) = ps.clone() {
                go(async move {
                    let _ = ps.close().await;
                });
            }
        }
        st.asker = m.by.clone();
        st.asker_conv = m.conv.clone();
        st.last_user_at = SystemTime::now();
        st.row.meta.auto_warmups_this_turn = 0;
        st.row.meta.cold_miss_tripped = false;
        let Some(ps) = ps.filter(|_| alive) else {
            // pending: what a failed start never delivered (interruptStart).
            st.pending = st.pending.join(&m);
            st.resume = !st.row.provider_ref.is_empty();
            st.queued_at = SystemTime::now();
            self.save_unsent(&mut st, &l.id);
            // Queued with m, under the lock: an Archive or interrupt in
            // between would find the session idle, or its last turn ending,
            // and m taken but lost (工单 #239 S-L03).
            let changed = self.set_status_locked(&mut st, QUEUED);
            drop(st);
            Self::hook(&self.queued_hook);
            if changed {
                self.queued_changed(l, "");
            }
            self.dispatch();
            return None;
        };
        st.turn += 1;
        let now = SystemTime::now();
        st.turn_started = now;
        st.last_event = now;
        st.awaiting_first = true;
        st.row.progress.turn_started_at = MessageField::some(now.into());
        st.last_progress = now;
        st.last_err = None;
        st.turn_msg = m.clone();
        st.turn_tools = 0;
        st.resumed_start = false;
        st.finishing = false;
        st.retries = 0;
        let turn = st.turn;
        // Running before the agent has the message: a fast agent may finish
        // the turn, and the session go idle, before Send returns.
        let changed = self.set_status_locked(&mut st, RUNNING);
        drop(st);
        if changed {
            self.status_changed(l, RUNNING, "");
        }
        let ts = TurnStarted { turn, asker: m.by.clone(), ..Default::default() };
        self.emit(l, event(Kind::TurnStarted(Box::new(ts))));
        self.emit_user(l, &m);
        Some((ps, m))
    }

    /// The rest of `nextTurn`: ps is given m. Not cut short with the
    /// caller's request: the turn is the session's now, and its agent may
    /// already run it (工单 #239 S-06).
    pub(crate) async fn send_turn(&self, l: &Arc<Live>, ps: Arc<dyn aide_provider::Session>, m: Message) -> Result<()> {
        let Some(s) = self.arc() else { return Err(plain(crate::writer::ERR_WRITER_CLOSED)) };
        let l = l.clone();
        let task = tokio::spawn(async move {
            match ps.send(m.input()).await {
                Ok(()) => Ok(()),
                Err(e) => {
                    let f = Failure::new(
                        FailureKind::FAILURE_KIND_AGENT_CRASHED,
                        format!("could not send the message: {e}"),
                    );
                    s.interrupt_turn(&l, &ps, f);
                    Err(plain(e.to_string()))
                }
            }
        });
        task.await.unwrap_or_else(|e| Err(plain(e.to_string())))
    }

    /// `InterruptByClient`: stops the turns of a revoked agent; its sessions
    /// stay.
    pub(crate) fn interrupt_by_client(&self, client_id: &str, why: &str) {
        let ls: Vec<_> = {
            let live = self.mu.lock().unwrap();
            live.values().filter(|l| l.mu.lock().unwrap().row.created_by == client_id).cloned().collect()
        };
        for l in ls {
            self.interrupt(&l, why);
        }
    }
}

/// What hold_send holds: dropped, the key is free and its waiters are told.
pub(crate) struct HeldSend {
    s: Weak<Sessions>,
    key: String,
}

impl Drop for HeldSend {
    fn drop(&mut self) {
        if let Some(s) = self.s.upgrade()
            && let Some(tx) = s.sending.lock().unwrap().remove(&self.key)
        {
            tx.send_replace(true);
        }
    }
}

/// An event of kind k.
pub(crate) fn event(k: Kind) -> SessionEvent {
    SessionEvent { kind: Some(k), ..Default::default() }
}

/// A StatusChanged event.
pub(crate) fn status_event(st: SessionStatus, reason: &str) -> SessionEvent {
    let s =
        aide_proto::aide::session::v1::StatusChanged { status: st.into(), reason: reason.into(), ..Default::default() };
    event(Kind::Status(Box::new(s)))
}

/// `t.UTC().Format(time.RFC3339)`.
fn rfc3339_utc(t: SystemTime) -> String {
    jiff::Timestamp::try_from(t).map(|ts| ts.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

/// saveMessages' JSON: Go's of `[]askedJSON` ("[]" for none).
pub(crate) fn messages_json(ms: &[Message]) -> Vec<u8> {
    let out: Vec<AskedJson> = ms
        .iter()
        .map(|m| AskedJson {
            text: m.text.clone(),
            files: m.files.iter().map(|f| f.encode_to_vec()).collect(),
            by: m.by.clone(),
            by_name: m.by_name.clone(),
            conv: m.conv.clone(),
            quiet: m.quiet,
            answer: m.answer.clone(),
            client_ids: m.client_ids.clone(),
            events: m.events.iter().flatten().map(|e| e.encode_to_vec()).collect(),
            route: m.route.to_i32(),
        })
        .collect();
    go_marshal(&out)
}

/// loadMessages' reading of what saveMessages stored: what does not read is
/// left out, as Go leaves it.
pub(crate) fn messages_of_json(b: &[u8]) -> Vec<Message> {
    let v: Vec<AskedJson> = serde_json::from_slice(b).unwrap_or_default();
    v.into_iter()
        .map(|a| {
            let files: Vec<AttachmentInfo> =
                a.files.iter().filter_map(|f| AttachmentInfo::decode_from_slice(f).ok()).collect();
            let events: Vec<SessionEvent> =
                a.events.iter().filter_map(|e| SessionEvent::decode_from_slice(e).ok()).collect();
            Message {
                text: a.text,
                files,
                by: a.by,
                by_name: a.by_name,
                conv: a.conv,
                quiet: a.quiet,
                answer: a.answer,
                client_ids: a.client_ids,
                events: (!events.is_empty()).then_some(events),
                route: EnumValue::from(a.route),
                ..Default::default()
            }
        })
        .collect()
}

// M1.5's part.
mod control;
mod dispatch;
mod rollback;
mod stream;
pub(crate) use stream::MAX_DIFF;
// M1.6
mod emit;
pub(crate) use emit::NoticeSession;
pub(crate) use emit::is_receipt;
mod janitor;
pub(crate) use janitor::go_duration;
mod turns;

#[cfg(test)]
#[path = "sessions/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sessions/tests_m15.rs"]
mod tests_m15;
#[cfg(test)]
#[path = "sessions/tests_m16.rs"]
pub(crate) mod tests_m16;
