//! This device's copy of the owner's world
//! (docs/state-sync.md): the machines, agents and devices as the relay
//! lists them, and each other machine's state, projects and newest
//! sessions, followed end to end (the relay only carries the tunnel). The
//! List calls answer from it, and the LocalService.WatchSessions callers
//! hear its session changes. Its sources run while anyone watches, or
//! within `SOURCES_IDLE` of a list call. This device's own machine is read
//! in process, never copied.
//!
//! Go's goroutines hold the feed they follow; here a task holds the
//! machine's id and the feed's `generation`, and finds it again under the
//! replica's lock (a feed replaced meanwhile is not its own). Go's
//! contexts are the sources' cancellation token, and a caller's is its
//! future: one that leaves drops it.

use aide_base::metrics::Counter;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use aide_proto::aide::local::v1::{
    Client as LocalClient, Machine as LocalMachineView, Project as LocalProject, Unreachable,
    WatchSessionsResponse as LocalWatch,
};
use aide_proto::aide::machine::v1::{GetInfoRequest, ListProjectsRequest, MachineStatus, WatchRequest, WatchResponse};
use aide_proto::aide::relay::v1::{DeviceEntry, OwnerUpdate, WatchOwnerRequest};
use aide_proto::aide::session::v1::{
    ListSessionsRequest, Session, SessionCursor, SessionView, WatchSessionsRequest,
    WatchSessionsResponse as SessionWatch,
};
use aide_session::Sender;
use aide_session::call::spawn_stream;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;
use futures_util::StreamExt as _;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::liveness::LostSpan;
use crate::machineonly::local_watch;
use crate::machineviews::{basic_session, basic_sessions};
use crate::owner::{K_HELD_AT, Owner};
use crate::relay::next_id;
use crate::sessionlist::{newest_first, past, ts_key, unsettled};
use crate::{Error, Result, go_text, peer_err, plain};

/// `pollMachinesEvery` is how often the relay is asked for the machines
/// and agents, and `pollDevicesEvery` for the devices.
const POLL_MACHINES_EVERY: Duration = Duration::from_secs(5);
const POLL_DEVICES_EVERY: Duration = Duration::from_secs(2);
/// `sourcesIdle`: the sources stop this long after the last list call or
/// watcher, so a window that reloads finds them warm.
const SOURCES_IDLE: Duration = Duration::from_secs(60);
/// `keepSessions` of each machine's newest sessions are kept, and their
/// unsettled ones: what a first page of the lists shows.
pub(crate) const KEEP_SESSIONS: usize = 50;
/// `statusAfter` its sessions change status, a machine's state is read
/// again (its counts of sessions); `infoEvery` its state and projects are
/// in any case, for changes other devices make.
const STATUS_AFTER: Duration = Duration::from_secs(1);
const INFO_EVERY: Duration = Duration::from_secs(30);
/// `followTimeout` bounds connecting to a machine and its snapshot, and
/// one poll of the relay.
pub(crate) const FOLLOW_TIMEOUT: Duration = Duration::from_secs(15);
/// `watcherBuffer` messages may wait for a slow watcher; then it is ended.
pub(crate) const WATCHER_BUFFER: usize = 256;
/// `retryFirst` after a failed follow it is tried again, then twice as
/// long each time, up to `retryMax`.
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// `screenWait`: on a start from nothing, how long a screen's first
/// message waits for the machines once the relay listed them; those still
/// being read come as they are (Machine.syncing).
const SCREEN_WAIT: Duration = Duration::from_secs(2);

/// How followed machines' watches started (Go's
/// `aide_owner_machine_watches_total{start=…}`): afresh, resumed from
/// where they were, or afresh because the machine refused the token.
static WATCHES_FRESH: LazyLock<Arc<Counter>> = LazyLock::new(|| watches("fresh"));
static WATCHES_RESUMED: LazyLock<Arc<Counter>> = LazyLock::new(|| watches("resumed"));
static WATCHES_REFUSED: LazyLock<Arc<Counter>> = LazyLock::new(|| watches("refused"));

fn watches(start: &str) -> Arc<Counter> {
    aide_base::metrics::DEFAULT.counter(&format!("aide_owner_machine_watches_total{{start=\"{start}\"}}"))
}

/// The counters, from 0 on.
pub fn metrics() {
    for c in [&WATCHES_FRESH, &WATCHES_RESUMED, &WATCHES_REFUSED] {
        LazyLock::force(c);
    }
}

/// Something that happens once (Go's channel that is closed): fired, every
/// waiter, also a later one, goes on.
#[derive(Clone)]
pub(crate) struct Signal(Arc<watch::Sender<bool>>);

impl Default for Signal {
    fn default() -> Signal {
        Signal(Arc::new(watch::channel(false).0))
    }
}

impl Signal {
    pub(crate) fn fire(&self) {
        self.0.send_replace(true);
    }

    pub(crate) async fn wait(&self) {
        let mut rx = self.0.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }
}

/// `replica`: what `Owner` holds of it; its state is under `mu` (`r.mu`).
#[derive(Default)]
pub(crate) struct Replica {
    /// The owner it belongs to, set by the first call that starts the
    /// sources (Go's `r.o`).
    owner: OnceLock<Weak<Owner>>,
    pub(crate) mu: Mutex<RepState>,
}

/// What `r.mu` guards.
#[derive(Default)]
pub(crate) struct RepState {
    pub watchers: HashMap<u64, mpsc::Sender<LocalWatch>>,
    /// screens (LocalService.Watch) are told when what they show may have
    /// changed, besides sessions.
    pub screens: HashMap<u64, mpsc::Sender<()>>,
    /// The sources running, and what they found (`src`; None while
    /// stopped).
    pub cur: Option<(Arc<Sources>, SrcData)>,
    /// stopped: the sources that ran last, stopped (idle, or the app
    /// paused): the next start for the same owner begins from what they
    /// held and resumes each machine's Watch from its token.
    pub stopped: Option<(Arc<Sources>, SrcData)>,
    /// The last list call, or the last watcher leaving.
    pub last_use: Option<Instant>,
    /// Numbers the relay polls, so an older one never overwrites a newer.
    pub polls: u64,
    /// work_version moves when the work counts changed (work.rs): a page
    /// of another machine's kept, or this device's own machine's seq
    /// (local_work).
    pub work_version: u64,
    pub local_work: i64,
    pub work_pruned: Option<Instant>,
    /// spans: the machines' lost spans (liveness.rs), read from disk once.
    pub spans: Option<HashMap<String, Vec<LostSpan>>>,
}

impl RepState {
    /// `r.src == s`.
    pub(crate) fn is_cur(&self, s: &Sources) -> bool {
        self.cur.as_ref().is_some_and(|(c, _)| c.id == s.id)
    }

    /// What s found, while the replica holds it (running, or stopped
    /// last).
    pub(crate) fn data(&self, s: &Sources) -> Option<&SrcData> {
        [&self.cur, &self.stopped].into_iter().flatten().find(|(c, _)| c.id == s.id).map(|(_, d)| d)
    }

    pub(crate) fn data_mut(&mut self, s: &Sources) -> Option<&mut SrcData> {
        [&mut self.cur, &mut self.stopped].into_iter().flatten().find(|(c, _)| c.id == s.id).map(|(_, d)| d)
    }

    /// The feed of machine id, generation gen, of s.
    pub(crate) fn feed_mut(&mut self, s: &Sources, id: &str, gen_: u64) -> Option<&mut Feed> {
        self.data_mut(s)?.feeds.get_mut(id).filter(|f| f.generation == gen_)
    }
}

/// `sources`: one run of the replica's sources (what does not change; what
/// they found is its `SrcData`, under the replica's lock).
pub(crate) struct Sources {
    pub id: u64,
    pub ctx: CancellationToken,
    /// who: the owner and sign-in it runs for; another one starts afresh.
    pub who: String,
    /// settled fires once the relay was first polled and every machine
    /// online then is followed or failed: list calls answer, and watchers
    /// hear of the machines, from then on.
    pub settled: Signal,
    /// listed fires once the relay was first asked for the lists.
    pub listed: Signal,
    /// warm: it began from what stopped sources held, so lists answer at
    /// once, last known, while the machines catch up.
    pub warm: bool,
    /// rewatch: while the relay's WatchOwner is followed, where a refresh
    /// asks it to start again (after this device's write); what it sends
    /// is answered once the new stream's first message is kept.
    pub(crate) ear: Mutex<Option<oneshot::Sender<oneshot::Sender<()>>>>,
}

/// What sources found.
#[derive(Default)]
pub(crate) struct SrcData {
    pub is_settled: bool,
    /// since: on a start from nothing, each machine's clock when this
    /// device last applied what it sent (kept on disk): its first Watch
    /// asks for the sessions deleted since, which the screens may still
    /// show.
    pub since: HashMap<String, Timestamp>,
    pub machines: Polled<LocalMachineView>, // without this device's own
    pub clients: Polled<LocalClient>,
    pub devices: Polled<DeviceEntry>,
    pub feeds: HashMap<String, Feed>, // by machine id
    /// sent: the machines' state as last sent to watchers.
    pub sent: String,
}

/// `polled`: what one relay list last returned.
pub(crate) struct Polled<T> {
    pub list: Vec<T>,
    pub err: Option<Error>,
    pub poll: u64,
}

impl<T> Default for Polled<T> {
    fn default() -> Polled<T> {
        Polled { list: Vec::new(), err: None, poll: 0 }
    }
}

impl<T> Polled<T> {
    pub(crate) fn set(&mut self, poll: u64, list: Vec<T>, err: Option<Error>) -> bool {
        if poll < self.poll {
            return false; // a newer poll got there first
        }
        (self.list, self.err, self.poll) = (list, err, poll);
        true
    }
}

/// `listed`: a copy of a relay list, as last polled.
pub(crate) fn listed<T: Clone>(p: &Polled<T>) -> (Vec<T>, Option<Error>) {
    (p.list.clone(), p.err.clone())
}

/// `feed`: a machine as the relay last listed it, and how following it
/// goes.
pub(crate) struct Feed {
    /// Tells this feed from one that replaced it.
    pub generation: u64,
    pub name: String,
    pub online: bool,
    /// local: this device's own: followed in process, its data read there.
    pub local: bool,
    /// running: a follow is under way.
    pub running: bool,
    /// ready: its snapshot is in and its changes are followed.
    pub ready: bool,
    /// err: why the last follow failed.
    pub err: String,
    /// started fires once the current follow is ready or failed.
    pub started: Signal,

    // What another machine showed, kept while it cannot be reached.
    /// conn: while ready.
    pub conn: Option<aide_peer::Machine>,
    pub status: Option<MachineStatus>,
    pub projects: Vec<LocalProject>,
    /// sessions: its newest `KEEP_SESSIONS` and every unsettled one (None
    /// before it was first read).
    pub sessions: Option<HashMap<String, Session>>,
    /// more: it has others besides.
    pub more: bool,
    /// changed: its sessions changed status: read its state again (a
    /// machine without Watch).
    pub changed: Option<mpsc::Sender<()>>,
    /// Where its Watch resumes, and the machine's clock then.
    pub token: Vec<u8>,
    pub held_at: Option<Timestamp>,
    /// retry: how long after a failed follow it is tried again; retrying:
    /// one waits to (工单 #239 O-01).
    pub retry: Duration,
    pub retrying: bool,
    /// Liveness (liveness.rs): whether it was heard from at the last look,
    /// when it last was, and since when it cannot be read (None while it
    /// can).
    pub heard: bool,
    pub heard_at: Option<SystemTime>,
    pub down_since: Option<SystemTime>,
    /// relay_seen: while it is offline, when the relay last heard from it.
    pub relay_seen: Option<SystemTime>,

    /// Its work counts (work.rs): where its Watch says they are, where
    /// this device's copy is, and how pulling them goes.
    pub work_seen: u64,
    pub work_held: u64,
    pub work_pulling: bool,
    /// work_caught: pulled since this feed began.
    pub work_caught: bool,
    /// work_none: a machine without PullWork.
    pub work_none: bool,
    pub work_last: Option<Instant>,
}

impl Default for Feed {
    fn default() -> Feed {
        Feed {
            generation: next_id(),
            name: String::new(),
            online: false,
            local: false,
            running: false,
            ready: false,
            err: String::new(),
            started: Signal::default(),
            conn: None,
            status: None,
            projects: Vec::new(),
            sessions: None,
            more: false,
            changed: None,
            token: Vec::new(),
            held_at: None,
            retry: Duration::ZERO,
            retrying: false,
            heard: false,
            heard_at: None,
            down_since: None,
            relay_seen: None,
            work_seen: 0,
            work_held: 0,
            work_pulling: false,
            work_caught: false,
            work_none: false,
            work_last: None,
        }
    }
}

tokio::task_local! {
    /// `heldOnly`: list calls answer from what the replica holds now:
    /// without waiting for it to settle, or asking a machine it does not
    /// follow. A screen's Watch reads so, once its first message is out.
    pub(crate) static HELD: bool;
}

/// `held(ctx)`.
pub(crate) fn held() -> bool {
    HELD.try_with(|v| *v).unwrap_or(false)
}

/// A Timestamp's time.
pub(crate) fn time_of(t: &Timestamp) -> SystemTime {
    aide_base::unixtime::from_unix(t.seconds, t.nanos.max(0) as u32)
}

/// A time as a Timestamp.
pub(crate) fn ts_of(t: SystemTime) -> Timestamp {
    let (seconds, nanos) = aide_base::unixtime::to_unix(t);
    Timestamp { seconds, nanos: nanos as i32, ..Default::default() }
}

/// Go's `context.Canceled` as a call's error.
fn canceled() -> Error {
    Error::new(ErrorCode::Canceled, "context canceled")
}

/// Go's `context.DeadlineExceeded` as a call's error.
fn deadline() -> Error {
    Error::new(ErrorCode::DeadlineExceeded, "context deadline exceeded")
}

/// The timer that ends a follow not ready within `FOLLOW_TIMEOUT`
/// (`time.AfterFunc(followTimeout, cancel)`).
struct Timer {
    fired: Arc<AtomicBool>,
    h: tokio::task::JoinHandle<()>,
}

impl Timer {
    fn start(d: Duration, ctx: CancellationToken) -> Timer {
        let fired = Arc::new(AtomicBool::new(false));
        let f = fired.clone();
        let h = tokio::spawn(async move {
            tokio::time::sleep(d).await;
            f.store(true, Ordering::SeqCst);
            ctx.cancel();
        });
        Timer { fired, h }
    }

    /// `timer.Stop()`: false when it fired already.
    fn stop(&self) -> bool {
        self.h.abort();
        !self.fired.load(Ordering::SeqCst)
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.h.abort();
    }
}

/// `followLate`: why a follow under ctx, of the sources running under
/// sources, ended with err: it did not answer within `FOLLOW_TIMEOUT` once
/// ctx ended while the sources run (err may be None then: its timer fired
/// as it answered). Never none, as follow reads it (工单 #239 O-06).
pub(crate) fn follow_late(sources: &CancellationToken, ctx: &CancellationToken, err: Option<Error>) -> Error {
    match err {
        Some(e) if !(!sources.is_cancelled() && ctx.is_cancelled()) => e,
        _ => plain("did not answer in time"),
    }
}

/// How a follow ended: its error, and whether it was the relay that could
/// not be reached (`noRelay`: not the machine's doing).
struct FollowEnd {
    err: Error,
    no_relay: bool,
}

impl From<Error> for FollowEnd {
    fn from(err: Error) -> FollowEnd {
        FollowEnd { err, no_relay: false }
    }
}

/// What a follow needs to say it is ready (`ready` in Go's follow).
#[derive(Clone)]
struct Follow {
    o: Arc<Owner>,
    s: Arc<Sources>,
    id: String,
    generation: u64,
    started: Signal,
}

impl Follow {
    fn ready(&self) {
        let mut st = self.o.rep.mu.lock().unwrap();
        if let Some(f) = st.feed_mut(&self.s, &self.id, self.generation) {
            f.ready = true;
            f.err.clear();
            f.retry = Duration::ZERO;
        }
        machines_changed_locked(&mut st, &self.s);
        drop(st);
        self.started.fire();
    }
}

/// `kickLocked`: tells the screens that what they show may have changed.
pub(crate) fn kick_locked(st: &RepState) {
    for c in st.screens.values() {
        let _ = c.try_send(());
    }
}

/// `broadcastLocked`: sends m to every watcher, ending those that fell
/// behind.
pub(crate) fn broadcast_locked(st: &mut RepState, s: &Sources, m: LocalWatch) {
    if !st.is_cur(s) {
        return;
    }
    st.watchers.retain(|_, ch| ch.try_send(m.clone()).is_ok());
}

/// `state`: what watchers are told of the machines, and its fingerprint.
pub(crate) fn state(d: &SrcData) -> (LocalWatch, String) {
    let mut m = LocalWatch { machines_changed: true, ..Default::default() };
    let mut ready = Vec::new();
    for (id, f) in &d.feeds {
        if !f.online {
            m.unreachable.push(Unreachable {
                machine_id: id.clone(),
                machine_name: f.name.clone(),
                error: "offline".into(),
                ..Default::default()
            });
        } else if f.ready {
            ready.push(id.clone());
        } else if !f.err.is_empty() {
            m.unreachable.push(Unreachable {
                machine_id: id.clone(),
                machine_name: f.name.clone(),
                error: f.err.clone(),
                ..Default::default()
            });
        }
    }
    m.unreachable.sort_by(|a, b| a.machine_name.cmp(&b.machine_name));
    ready.sort();
    let mut fp = ready.join(",");
    for u in &m.unreachable {
        fp.push_str(&format!("|{}:{}", u.machine_id, u.error));
    }
    (m, fp)
}

/// `machinesChangedLocked`: tells the watchers when the machines' state
/// changed.
pub(crate) fn machines_changed_locked(st: &mut RepState, s: &Sources) {
    if !st.is_cur(s) || !st.data(s).is_some_and(|d| d.is_settled) {
        return;
    }
    kick_locked(st);
    let d = st.data_mut(s).expect("current");
    let (m, fp) = state(d);
    if fp != d.sent {
        d.sent = fp;
        broadcast_locked(st, s, m);
    }
}

/// `adopt`: begins from what stopped sources held: the relay's lists and
/// each machine's state, projects and sessions, last known, and where its
/// Watch resumes.
fn adopt(h: &SrcData) -> SrcData {
    let mut d = SrcData {
        machines: Polled { list: h.machines.list.clone(), err: None, poll: h.machines.poll },
        // The agents and devices the relay could not list stay so, not an
        // empty list; a poll the stop cut short kept nothing (工单 #239
        // O-04).
        clients: Polled { list: h.clients.list.clone(), err: h.clients.err.clone(), poll: h.clients.poll },
        devices: Polled { list: h.devices.list.clone(), err: h.devices.err.clone(), poll: h.devices.poll },
        ..Default::default()
    };
    for (id, f) in &h.feeds {
        d.feeds.insert(
            id.clone(),
            Feed {
                name: f.name.clone(),
                online: f.online,
                local: f.local,
                status: f.status.clone(),
                projects: f.projects.clone(),
                sessions: f.sessions.clone(),
                more: f.more,
                token: f.token.clone(),
                held_at: f.held_at.clone(),
                heard: f.heard,
                heard_at: f.heard_at,
                down_since: f.down_since,
                relay_seen: f.relay_seen,
                ..Default::default()
            },
        );
    }
    d
}

impl Replica {
    fn owner(&self) -> Option<Arc<Owner>> {
        self.owner.get().and_then(Weak::upgrade)
    }

    /// `kickLocked`, from outside: the screens look again now (the status
    /// changed).
    pub(crate) fn kick(&self) {
        kick_locked(&self.mu.lock().unwrap());
    }

    /// `pause` stops the sources, as the iPhone app does when it leaves
    /// the front: nothing polls or follows while it is suspended. They
    /// start again, from what they held, at the next watch or list.
    pub(crate) fn pause(&self) {
        let o = self.owner();
        let mut st = self.mu.lock().unwrap();
        stop_locked(o.as_deref(), &mut st);
    }

    /// `restart` starts the sources again from what they hold, for the
    /// screens watching: after the network changed, the connections they
    /// had are gone.
    pub(crate) fn restart(&self) {
        let o = self.owner();
        let mut st = self.mu.lock().unwrap();
        if st.cur.is_none() {
            return;
        }
        stop_locked(o.as_deref(), &mut st);
        if !st.watchers.is_empty()
            && let Some(o) = o
        {
            o.start_locked(&mut st);
        }
    }

    /// `feeds`: runs f with the followed machines (none while the sources
    /// are stopped), under the replica's lock.
    pub(crate) fn with_feeds<R>(&self, f: impl FnOnce(Option<&HashMap<String, Feed>>) -> R) -> R {
        let st = self.mu.lock().unwrap();
        f(st.cur.as_ref().map(|(_, d)| &d.feeds))
    }

    /// `sessionWritten` keeps what this device's change to a session
    /// returned (None and deleted: it deleted it), so the next list shows
    /// it before the machine's watch tells of it.
    pub(crate) fn session_written(&self, id: &str, sess: Option<&Session>, deleted: bool) {
        if sess.is_some_and(|s| !s.side_chat_of.is_empty()) {
            return; // in no list, as its machine's has none
        }
        let mut st = self.mu.lock().unwrap();
        let Some((_, d)) = st.cur.as_mut() else {
            return;
        };
        for (mid, f) in d.feeds.iter_mut() {
            let Some(sessions) = f.sessions.as_mut() else {
                continue;
            };
            if !owns_session(mid, id) {
                continue;
            }
            if deleted {
                sessions.remove(id);
            } else if let Some(s) = sess {
                keep_later(sessions, basic_session(s));
            }
        }
    }

    /// `statusWritten`.
    pub(crate) fn status_written(&self, machine_id: &str, status: Option<&MachineStatus>) {
        let Some(status) = status else {
            return;
        };
        let mut st = self.mu.lock().unwrap();
        let Some((_, d)) = st.cur.as_mut() else {
            return;
        };
        if let Some(f) = d.feeds.get_mut(machine_id) {
            f.status = Some(status.clone());
            kick_locked(&st);
        }
    }

    /// `screen`: told (on the channel) when what a screen shows may have
    /// changed, until the guard goes.
    pub(crate) fn screen(&self) -> (mpsc::Receiver<()>, ScreenGuard<'_>) {
        let (tx, rx) = mpsc::channel(1);
        let id = next_id();
        self.mu.lock().unwrap().screens.insert(id, tx);
        (rx, ScreenGuard { rep: self, id })
    }

    /// `unreachable` says, of each machine but this device's own, why its
    /// sessions and projects cannot be read now; empty while they can, or
    /// while it is being connected to.
    pub(crate) fn unreachable(&self, machines: &mut [LocalMachineView]) {
        self.with_feeds(|feeds| {
            for m in machines.iter_mut() {
                let f = feeds.and_then(|f| f.get(&m.machine_id));
                if m.local {
                    continue;
                }
                if !m.online {
                    m.unreachable = "offline".into();
                } else if let Some(f) = f.filter(|f| !f.ready && !f.err.is_empty()) {
                    m.unreachable = f.err.clone();
                } else if f.is_none_or(|f| !f.ready) {
                    m.syncing = true;
                }
            }
        });
    }

    /// `held`: the sessions kept of the machines that cannot be read now,
    /// as they last were.
    pub(crate) fn held(&self) -> Vec<Session> {
        self.with_feeds(|feeds| {
            let mut out = Vec::new();
            for f in feeds.into_iter().flat_map(|f| f.values()) {
                if !f.ready
                    && let Some(s) = &f.sessions
                {
                    out.extend(s.values().cloned());
                }
            }
            out
        })
    }
}

/// Ends a screen's kicks when it goes.
pub(crate) struct ScreenGuard<'a> {
    rep: &'a Replica,
    id: u64,
}

impl Drop for ScreenGuard<'_> {
    fn drop(&mut self) {
        self.rep.mu.lock().unwrap().screens.remove(&self.id);
    }
}

/// `stopLocked`: stops the sources running, keeping what they held for
/// the next start.
fn stop_locked(o: Option<&Owner>, st: &mut RepState) {
    if let Some((s, d)) = st.cur.take() {
        s.ctx.cancel();
        if let Some(o) = o {
            o.keep_held_at(&d);
        }
        st.stopped = Some((s, d));
    }
}

/// `keepLater` keeps s unless an equal or later state of it is kept:
/// later by its events, then by its time (as isLaterState decides in the
/// apps).
pub(crate) fn keep_later(sessions: &mut HashMap<String, Session>, s: Session) {
    if let Some(old) = sessions.get(&s.session_id) {
        let (eo, en) = (old.progress.last_event_seq, s.progress.last_event_seq);
        if eo > en || eo == en && ts_key(&old.updated_at) > ts_key(&s.updated_at) {
            return;
        }
    }
    sessions.insert(s.session_id.clone(), s);
}

/// `trimSessions` keeps the newest n sessions and every unsettled one, and
/// says whether it dropped any.
pub(crate) fn trim_sessions(sessions: &mut HashMap<String, Session>, n: usize) -> bool {
    if sessions.len() <= n {
        return false;
    }
    let mut all: Vec<&Session> = sessions.values().collect();
    all.sort_by(|a, b| newest_first(a, b));
    let drop: Vec<String> = all[n..].iter().filter(|s| !unsettled(s)).map(|s| s.session_id.clone()).collect();
    for id in &drop {
        sessions.remove(id);
    }
    !drop.is_empty()
}

/// `ownsSession`: whether a session's id names the machine (by its id's
/// prefix).
pub(crate) fn owns_session(machine_id: &str, session_id: &str) -> bool {
    let parts: Vec<&str> = session_id.splitn(3, '_').collect();
    parts.len() == 3 && parts[0] == "s" && machine_id.strip_prefix("m_").unwrap_or(machine_id).starts_with(parts[1])
}

/// `goneFrom`: the sessions held that a machine's first page (now, up to
/// next) would list and does not: deleted meanwhile.
fn gone_from(
    held: Option<&HashMap<String, Session>>,
    now: &HashMap<String, Session>,
    next: Option<&SessionCursor>,
) -> Vec<String> {
    let mut gone = Vec::new();
    for (id, x) in held.into_iter().flatten() {
        if !now.contains_key(id) && next.is_none_or(|n| !past(x, Some(n))) {
            gone.push(id.clone());
        }
    }
    gone
}

/// The text a failed follow leaves on its feed: a reason's message
/// (without the ids and codes around it; Android has words for the
/// relay's, by its beginning), else Go's `err.Error()`.
fn follow_err_text(e: &Error) -> String {
    if aide_peer::reason::detail(e).is_some() {
        return e.message.clone().unwrap_or_default();
    }
    go_text(e)
}

impl Owner {
    /// `who` names the owner and sign-in the sources run for.
    pub(crate) fn who(&self) -> String {
        let s = self.state.lock().unwrap();
        if s.signed_out { format!("{} signed out", s.owner_id) } else { s.owner_id.clone() }
    }

    /// `use`: the sources, started if stopped, once they settled.
    pub(crate) async fn rep_use(self: &Arc<Self>) -> Result<Arc<Sources>> {
        self.require_init()?;
        let s = {
            let mut st = self.rep.mu.lock().unwrap();
            if held()
                && st.cur.is_none()
                && let Some((s, _)) = &st.stopped
            {
                // A screen reading what is held never starts the sources:
                // after a pause, the last tick of a watch the app has left
                // would start them again, to be stopped as idle once the
                // process thaws, under the follows the app's next watch
                // begins.
                return Ok(s.clone());
            }
            st.last_use = Some(Instant::now());
            self.start_locked(&mut st)
        };
        if s.warm || held() {
            return Ok(s);
        }
        s.settled.wait().await;
        Ok(s)
    }

    /// `firstScreen` waits until a screen's first message may go out: at
    /// once when the sources began from what they held; else once the
    /// relay listed the machines and they are followed, or `SCREEN_WAIT`
    /// after the listing.
    pub(crate) async fn first_screen(self: &Arc<Self>) -> Result<()> {
        self.require_init()?;
        let started = Instant::now();
        let s = self.start_locked(&mut self.rep.mu.lock().unwrap());
        if s.warm {
            self.info("watch: first screen", &[("warm", "true".into()), ("after", go_ms(started.elapsed()))]);
            return Ok(());
        }
        s.listed.wait().await;
        let wait = tokio::select! {
            _ = s.settled.wait() => "settled",
            _ = tokio::time::sleep(SCREEN_WAIT) => "timeout",
        };
        self.info(
            "watch: first screen",
            &[("warm", "false".into()), ("wait", wait.into()), ("after", go_ms(started.elapsed()))],
        );
        Ok(())
    }

    /// `startLocked`.
    pub(crate) fn start_locked(self: &Arc<Self>, st: &mut RepState) -> Arc<Sources> {
        let _ = self.rep.owner.set(Arc::downgrade(self));
        let who = self.who();
        if let Some((c, _)) = &st.cur
            && c.who != who
        {
            c.ctx.cancel(); // signed out, or in again: nothing of before holds
            st.cur = None;
        }
        if st.cur.is_none() {
            let (warm, d) = match st.stopped.take() {
                Some((h, hd)) if h.who == who => (true, adopt(&hd)),
                _ => {
                    // What deletions to ask the machines for (a start of
                    // the app).
                    (false, SrcData { since: self.held_since(), ..Default::default() })
                }
            };
            let s = Arc::new(Sources {
                id: next_id(),
                ctx: CancellationToken::new(),
                who,
                settled: Signal::default(),
                listed: Signal::default(),
                warm,
                ear: Mutex::new(None),
            });
            st.cur = Some((s.clone(), d));
            tokio::spawn(self.clone().run_sources(s));
        }
        st.cur.as_ref().expect("started").0.clone()
    }

    /// Starts following the machine of feed f.
    fn start_follow(self: &Arc<Self>, s: &Arc<Sources>, id: &str, f: &mut Feed) {
        f.running = true;
        f.started = Signal::default();
        let fw = Follow {
            o: self.clone(),
            s: s.clone(),
            id: id.to_string(),
            generation: f.generation,
            started: f.started.clone(),
        };
        tokio::spawn(fw.o.clone().follow(fw, f.local));
    }

    /// `run`.
    async fn run_sources(self: Arc<Self>, s: Arc<Sources>) {
        if s.warm {
            // The machines online when it stopped, from their tokens, while
            // the relay is asked.
            let mut st = self.rep.mu.lock().unwrap();
            if let Some(d) = st.data_mut(&s) {
                for (id, f) in d.feeds.iter_mut() {
                    if f.online && !f.running {
                        self.start_follow(&s, id, f);
                    }
                }
            }
        }
        self.poll(&s.ctx, &s, true, true).await;
        s.listed.fire();
        let starting: Vec<Signal> = {
            let st = self.rep.mu.lock().unwrap();
            st.data(&s)
                .map(|d| d.feeds.values().filter(|f| f.running).map(|f| f.started.clone()).collect())
                .unwrap_or_default()
        };
        for c in starting {
            c.wait().await; // each follow ends within FOLLOW_TIMEOUT or is ready
        }
        {
            let mut st = self.rep.mu.lock().unwrap();
            if let Some(d) = st.data_mut(&s) {
                d.is_settled = true;
            }
            s.settled.fire();
            machines_changed_locked(&mut st, &s);
        }
        tokio::spawn(self.clone().follow_owner(s.clone()));
        tokio::spawn(self.clone().keep_liveness(s.clone()));
        let mut idle = tokio::time::interval_at(tokio::time::Instant::now() + POLL_MACHINES_EVERY, POLL_MACHINES_EVERY);
        loop {
            tokio::select! {
                _ = s.ctx.cancelled() => return,
                _ = idle.tick() => {
                    let mut st = self.rep.mu.lock().unwrap();
                    if st.is_cur(&s)
                        && st.watchers.is_empty()
                        && st.last_use.is_none_or(|t| t.elapsed() > SOURCES_IDLE)
                    {
                        stop_locked(Some(&self), &mut st);
                    }
                }
            }
        }
    }

    /// `followOwner` keeps what the relay lists current: as its WatchOwner
    /// stream pushes it, or, from a relay without WatchOwner, by asking
    /// (pollOwner). When the stream ends (the connection to the relay
    /// dropped), the lists are asked for once, which tells whether the
    /// relay can be reached, and it is watched again. A refresh waiting for
    /// the next first message is answered (its sender dropped) when the
    /// sources stop (工单 #239 O-07).
    async fn follow_owner(self: Arc<Self>, s: Arc<Sources>) {
        let mut answer: Option<oneshot::Sender<()>> = None;
        while !s.ctx.is_cancelled() {
            let (again, err) = self.watch_owner(&s, answer.take()).await;
            if again.is_some() {
                answer = again;
                continue; // asked to watch again
            }
            if err.as_ref().is_some_and(|e| e.code == ErrorCode::Unimplemented) {
                self.poll_owner(&s).await;
                return;
            }
            self.poll(&s.ctx, &s, true, true).await;
            tokio::select! {
                _ = s.ctx.cancelled() => return,
                _ = tokio::time::sleep(POLL_DEVICES_EVERY) => {}
            }
        }
    }

    /// `watchOwner` keeps what the relay's WatchOwner sends until it ends;
    /// answer is answered once its first message is kept (dropped when none
    /// came). again: a refresh asked to watch again, and waits on it.
    async fn watch_owner(
        self: &Arc<Self>,
        s: &Arc<Sources>,
        answer: Option<oneshot::Sender<()>>,
    ) -> (Option<oneshot::Sender<()>>, Option<Error>) {
        let mut answer = answer;
        let ctl = tokio::select! {
            r = self.control() => match r {
                Ok((ctl, _)) => ctl,
                Err(e) => return (None, Some(e)),
            },
            _ = s.ctx.cancelled() => return (None, Some(canceled())),
        };
        let mut stream = tokio::select! {
            r = ctl.watch_owner(WatchOwnerRequest::default()) => match r {
                Ok(st) => st,
                Err(e) => return (None, Some(e)),
            },
            _ = s.ctx.cancelled() => return (None, Some(canceled())),
        };
        let (ear_tx, mut ear_rx) = oneshot::channel::<oneshot::Sender<()>>();
        *s.ear.lock().unwrap() = Some(ear_tx);
        enum End {
            Again(oneshot::Sender<()>),
            Err(Error),
        }
        let end = loop {
            tokio::select! {
                a = &mut ear_rx => match a {
                    Ok(done) => break End::Again(done),
                    Err(_) => break End::Err(canceled()),
                },
                _ = s.ctx.cancelled() => break End::Err(canceled()),
                r = stream.message::<OwnerUpdate>() => match r {
                    Ok(Some(u)) => {
                        self.owner_update(s, u.to_owned_message());
                        if let Some(a) = answer.take() {
                            let _ = a.send(());
                        }
                    }
                    Ok(None) => break End::Err(plain("the relay ended the watch")),
                    Err(e) => break End::Err(e),
                },
            }
        };
        // A refresh taken as the stream ended by itself is answered too
        // (工单 #239 O-07).
        let taken = s.ear.lock().unwrap().take().is_none();
        if taken && let Ok(done) = ear_rx.try_recv() {
            return (Some(done), None);
        }
        match end {
            End::Again(done) => (Some(done), None),
            End::Err(e) => (None, Some(e)),
        }
    }

    /// Keeps what one message of the relay's WatchOwner says.
    fn owner_update(self: &Arc<Self>, s: &Arc<Sources>, u: OwnerUpdate) {
        let machines = u.machines.as_option().map(|m| self.keep_listed(Ok(self.machines_from(m))));
        let clients = u.clients.as_option().map(|c| {
            let list = self.keep_clients(self.clients_from(c));
            let (o, entries) = (self.clone(), c.clients.clone());
            tokio::spawn(async move { o.sync_cards(&entries).await });
            list
        });
        let mut st = self.rep.mu.lock().unwrap();
        st.polls += 1;
        let n = st.polls;
        let Some(d) = st.data_mut(s) else {
            return;
        };
        let mut listed = false;
        if let Some((list, err)) = machines {
            listed = d.machines.set(n, list, err);
        }
        if let Some(list) = clients {
            d.clients.set(n, list, None);
        }
        if let Some(dv) = u.devices.as_option() {
            d.devices.set(n, dv.devices.clone(), None);
        }
        if listed {
            self.machines_listed_locked(&mut st, s);
        }
        kick_locked(&st);
    }

    /// `pollOwner` asks a relay without WatchOwner for the machines and
    /// agents every `POLL_MACHINES_EVERY`, and the devices every
    /// `POLL_DEVICES_EVERY`.
    async fn poll_owner(self: &Arc<Self>, s: &Arc<Sources>) {
        let start = tokio::time::Instant::now();
        let mut machines = tokio::time::interval_at(start + POLL_MACHINES_EVERY, POLL_MACHINES_EVERY);
        let mut devices = tokio::time::interval_at(start + POLL_DEVICES_EVERY, POLL_DEVICES_EVERY);
        loop {
            tokio::select! {
                _ = s.ctx.cancelled() => return,
                _ = devices.tick() => self.poll(&s.ctx, s, false, true).await,
                _ = machines.tick() => self.poll(&s.ctx, s, true, false).await,
            }
        }
    }

    /// `poll` asks the relay for the machines and agents, or the devices,
    /// or both, and keeps what it answers. ctx: the caller's (cancelled:
    /// it left, and what was under way tells nothing).
    pub(crate) async fn poll(
        self: &Arc<Self>,
        ctx: &CancellationToken,
        s: &Arc<Sources>,
        machines: bool,
        devices: bool,
    ) {
        if ctx.is_cancelled() {
            return;
        }
        let n = {
            let mut st = self.rep.mu.lock().unwrap();
            st.polls += 1;
            st.polls
        };
        let ask_machines = async {
            if !machines {
                return;
            }
            let r = tokio::select! {
                r = tokio::time::timeout(FOLLOW_TIMEOUT, self.list_machines()) => r.unwrap_or_else(|_| Err(deadline())),
                _ = ctx.cancelled() => return, // cut short: it tells nothing
            };
            let (list, err) = self.keep_listed(r);
            let mut st = self.rep.mu.lock().unwrap();
            if ctx.is_cancelled() {
                return;
            }
            let Some(d) = st.data_mut(s) else {
                return;
            };
            let list = if err.is_some() && !d.machines.list.is_empty() {
                d.machines.list.clone() // without the relay, whether they are online is not known: as last listed
            } else {
                list
            };
            if d.machines.set(n, list, err) {
                self.machines_listed_locked(&mut st, s);
                kick_locked(&st);
            }
        };
        let ask_clients = async {
            if !machines {
                return;
            }
            let r = tokio::select! {
                r = tokio::time::timeout(FOLLOW_TIMEOUT, self.relay_clients()) => r.unwrap_or_else(|_| Err(deadline())),
                _ = ctx.cancelled() => return, // cut short: it tells nothing (工单 #239 O-04)
            };
            let mut st = self.rep.mu.lock().unwrap();
            if ctx.is_cancelled() {
                return;
            }
            let Some(d) = st.data_mut(s) else {
                return;
            };
            let (list, err) = match r {
                Ok(l) => (l, None),
                Err(e) => (d.clients.list.clone(), Some(e)), // as last listed
            };
            if d.clients.set(n, list, err) {
                kick_locked(&st);
            }
        };
        let ask_devices = async {
            if !devices {
                return;
            }
            let r = tokio::select! {
                r = tokio::time::timeout(FOLLOW_TIMEOUT, self.relay_devices()) => r.unwrap_or_else(|_| Err(deadline())),
                _ = ctx.cancelled() => return, // cut short: it tells nothing (工单 #239 O-04)
            };
            let mut st = self.rep.mu.lock().unwrap();
            if ctx.is_cancelled() {
                return;
            }
            let Some(d) = st.data_mut(s) else {
                return;
            };
            let (list, err) = match r {
                Ok(l) => (l, None),
                Err(e) => (d.devices.list.clone(), Some(e)), // as last listed
            };
            if d.devices.set(n, list, err) {
                kick_locked(&st);
            }
        };
        tokio::join!(ask_machines, ask_clients, ask_devices);
    }

    /// `wrote` brings the replica up to date after this device changed
    /// something (ok: unless it failed), so the next list call shows the
    /// change: what the relay lists, when relay, and the machines' state
    /// and projects. The local API calls it after each change it makes.
    pub async fn wrote(self: &Arc<Self>, ok: bool, relay: bool, machine_ids: &[String]) {
        if !ok {
            return;
        }
        let refresh = async {
            if relay {
                self.refresh().await;
            }
        };
        let machines = futures_util::future::join_all(machine_ids.iter().map(|id| self.refresh_machine(id)));
        tokio::join!(refresh, machines);
        kick_locked(&self.rep.mu.lock().unwrap()); // also what is read in process, as this device's own machine
    }

    /// `refresh` brings what the relay lists up to date at once, after
    /// this device changed it, so the next list call shows the change: by
    /// watching the relay again (its first message is everything as it is
    /// now), or, while it is not watched, by asking it.
    pub(crate) async fn refresh(self: &Arc<Self>) {
        let Some(s) = self.rep.mu.lock().unwrap().cur.as_ref().map(|(s, _)| s.clone()) else {
            return;
        };
        let (done, wait) = oneshot::channel();
        let mut done = Some(done);
        for attempt in 0..2 {
            let taken = s.ear.lock().unwrap().take();
            if let Some(e) = taken {
                match e.send(done.take().expect("once")) {
                    Ok(()) => {
                        tokio::select! {
                            _ = wait => {}
                            _ = tokio::time::sleep(FOLLOW_TIMEOUT) => {}
                        }
                        return;
                    }
                    Err(d) => done = Some(d), // the watch ended as it was taken
                }
            }
            if attempt == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await; // not watched now?
            }
        }
        self.poll(&CancellationToken::new(), &s, true, true).await;
    }

    /// `refreshMachine` reads a machine's state and projects again at once,
    /// after this device changed them.
    pub(crate) async fn refresh_machine(self: &Arc<Self>, id: &str) {
        let (s, generation, conn) = {
            let st = self.rep.mu.lock().unwrap();
            let Some((s, d)) = st.cur.as_ref() else {
                return;
            };
            let Some(f) = d.feeds.get(id).filter(|f| f.ready) else {
                return;
            };
            let Some(conn) = f.conn.clone() else {
                return;
            };
            (s.clone(), f.generation, conn)
        };
        let _ = self.read_info(&s, id, generation, &conn, true).await;
    }

    /// `machinesListedLocked` follows the machines just listed that are
    /// online, and forgets those removed.
    pub(crate) fn machines_listed_locked(self: &Arc<Self>, st: &mut RepState, s: &Arc<Sources>) {
        let Some(d) = st.data(s) else {
            return;
        };
        let (listed, _) = self.with_local(d.machines.list.clone(), d.machines.err.clone());
        let d = st.data_mut(s).expect("held");
        let SrcData { feeds, since, .. } = d;
        let mut seen = HashSet::new();
        for m in listed {
            seen.insert(m.machine_id.clone());
            let f = feeds
                .entry(m.machine_id.clone())
                .or_insert_with(|| Feed { held_at: since.get(&m.machine_id).cloned(), ..Default::default() });
            f.name = m.machine_name.clone();
            f.local = m.local;
            f.online = m.online || m.local; // this device's own is followed in process
            f.relay_seen = None;
            if !m.online
                && let Some(t) = m.last_seen.as_option()
            {
                f.relay_seen = Some(time_of(t)); // when the relay last heard from it
            }
            if f.online && !f.running && !s.ctx.is_cancelled() {
                self.start_follow(s, &m.machine_id, f);
            }
        }
        feeds.retain(|id, _| seen.contains(id)); // removed
        machines_changed_locked(st, s);
    }

    /// `follow` follows one machine until its stream ends; its started
    /// fires once it is ready or failed. A failed one is tried again after
    /// a while, while the relay lists it online.
    async fn follow(self: Arc<Self>, fw: Follow, local: bool) {
        let end = if local { self.follow_local(&fw).await } else { self.follow_remote(&fw).await };
        let (retry, waiting) = {
            let mut st = self.rep.mu.lock().unwrap();
            let r = match st.feed_mut(&fw.s, &fw.id, fw.generation) {
                Some(f) => {
                    f.ready = false;
                    f.running = false;
                    f.conn = None;
                    f.err = if end.no_relay { String::new() } else { follow_err_text(&end.err) };
                    f.retry = (2 * f.retry).max(RETRY_FIRST).min(RETRY_MAX);
                    let r = (f.retry, f.retrying);
                    f.retrying = true;
                    r
                }
                None => (Duration::ZERO, true),
            };
            machines_changed_locked(&mut st, &fw.s);
            r
        };
        fw.started.fire();
        if waiting {
            return; // a retry waits already: one per feed, however often a listing started a follow meanwhile
        }
        // Again after a while, while the relay lists it online: a relay
        // that pushes its lists (WatchOwner) says nothing while they stay
        // the same.
        tokio::select! {
            _ = fw.s.ctx.cancelled() => return,
            _ = tokio::time::sleep(retry) => {}
        }
        let mut st = self.rep.mu.lock().unwrap();
        let cur = st.is_cur(&fw.s);
        if let Some(f) = st.feed_mut(&fw.s, &fw.id, fw.generation) {
            f.retrying = false;
            if cur && f.online && !f.running {
                self.start_follow(&fw.s, &fw.id, f);
            }
        }
    }

    /// `followLocal` follows this device's own machine in process; its
    /// data is read there, so only its changes are passed on.
    async fn follow_local(self: &Arc<Self>, fw: &Follow) -> FollowEnd {
        let (n, stopped) = {
            let s = self.state.lock().unwrap();
            (s.local_machine.clone(), s.local_done.clone())
        };
        let Some(n) = n.filter(|n| n.machine_id() == fw.id) else {
            return plain("not running").into();
        };
        // Followed until this instance stops: one started again after it
        // is followed anew, as a retry finds it (工单 #239 O-02).
        let ctx = fw.s.ctx.child_token();
        let _end = ctx.clone().drop_guard();
        if let Some(mut stopped) = stopped {
            let c = ctx.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = stopped.wait_for(|v| *v) => c.cancel(),
                    _ = c.cancelled() => {}
                }
            });
        }
        let mut changes = spawn_stream(move |tx| async move { n.watch_sessions(tx).await });
        let mut first = true;
        loop {
            let mut m = tokio::select! {
                m = changes.next() => match m {
                    Some(Ok(m)) => m,
                    Some(Err(e)) => return e.into(),
                    None => return plain("stopped watching").into(),
                },
                _ = ctx.cancelled() => return canceled().into(),
            };
            if std::mem::take(&mut first) {
                fw.ready(); // the watch is in place
                continue;
            }
            m.sessions = basic_sessions(&m.sessions);
            broadcast_locked(&mut self.rep.mu.lock().unwrap(), &fw.s, local_watch(m));
        }
    }

    /// `followRemote` follows another machine over the end-to-end channel,
    /// until its stream ends: its MachineService.Watch, resumed from what
    /// the feed held, or, on a machine without it, as followSessions does.
    async fn follow_remote(self: &Arc<Self>, fw: &Follow) -> FollowEnd {
        let c = match self.relay().await {
            Ok(c) => c,
            Err(err) => return FollowEnd { err, no_relay: true },
        };
        let ctx = fw.s.ctx.child_token();
        let _end = ctx.clone().drop_guard();
        let timer = Timer::start(FOLLOW_TIMEOUT, ctx.clone());
        let late = |e: Option<Error>| follow_late(&fw.s.ctx, &ctx, e);
        let n = tokio::select! {
            r = c.machine(&fw.id, FOLLOW_TIMEOUT) => match r {
                Ok(n) => n,
                Err(e) => return late(Some(peer_err(e))).into(),
            },
            _ = ctx.cancelled() => return late(None).into(),
        };
        match self.follow_watch(fw, &ctx, &timer, &n, &late).await {
            (false, e) => e.into(),
            (true, _) => self.follow_sessions(fw, &ctx, &timer, &n, &late).await.into(),
        }
    }

    /// `followWatch` follows a machine's MachineService.Watch: its first
    /// message (what changed since the feed's token, or everything) within
    /// `FOLLOW_TIMEOUT`, then each change. old: the machine has no Watch.
    async fn follow_watch(
        self: &Arc<Self>,
        fw: &Follow,
        ctx: &CancellationToken,
        timer: &Timer,
        n: &aide_peer::Machine,
        late: &impl Fn(Option<Error>) -> Error,
    ) -> (bool, Error) {
        let req = {
            let mut st = self.rep.mu.lock().unwrap();
            let f = st.feed_mut(&fw.s, &fw.id, fw.generation);
            WatchRequest {
                resume_token: f.as_ref().map(|f| f.token.clone()).unwrap_or_default(),
                held_at: f.and_then(|f| f.held_at.clone()).map(MessageField::some).unwrap_or_default(),
                limit: KEEP_SESSIONS as u32,
                view: SessionView::SESSION_VIEW_BASIC.into(),
                ..Default::default()
            }
        };
        let resumed = !req.resume_token.is_empty();
        let info = n.info();
        let mut stream = tokio::select! {
            r = info.watch(req) => match r {
                Ok(st) => st,
                Err(e) if e.code == ErrorCode::Unimplemented => return (true, e),
                Err(e) => return (false, late(Some(e))),
            },
            _ = ctx.cancelled() => return (false, late(None)),
        };
        let first = tokio::select! {
            r = stream.message::<WatchResponse>() => match r {
                Ok(Some(m)) => m.to_owned_message(),
                Ok(None) => return (false, late(Some(plain("stopped at once")))),
                Err(e) if e.code == ErrorCode::Unimplemented => return (true, e),
                Err(e) => return (false, late(Some(e))),
            },
            _ = ctx.cancelled() => return (false, late(None)),
        };
        if !timer.stop() {
            return (false, late(None));
        }
        if !first.reset {
            WATCHES_RESUMED.inc();
        } else if resumed {
            WATCHES_REFUSED.inc(); // the machine started again
        } else {
            WATCHES_FRESH.inc();
        }
        self.machine_changed(&fw.s, &fw.id, fw.generation, first);
        {
            let mut st = self.rep.mu.lock().unwrap();
            if let Some(f) = st.feed_mut(&fw.s, &fw.id, fw.generation) {
                f.conn = Some(n.clone());
            }
            self.pull_work_locked(&mut st, &fw.s, &fw.id, fw.generation);
        }
        fw.ready();
        loop {
            tokio::select! {
                r = stream.message::<WatchResponse>() => match r {
                    Ok(Some(m)) => self.machine_changed(&fw.s, &fw.id, fw.generation, m.to_owned_message()),
                    Ok(None) => return (false, plain("stopped watching")),
                    Err(e) => return (false, e),
                },
                _ = ctx.cancelled() => return (false, canceled()),
            }
        }
    }

    /// `machineChanged` keeps what a machine's Watch sent and passes its
    /// session changes on.
    fn machine_changed(self: &Arc<Self>, s: &Arc<Sources>, id: &str, generation: u64, m: WatchResponse) {
        let sessions = basic_sessions(&m.sessions); // a machine that ignores the view
        let mut st = self.rep.mu.lock().unwrap();
        if !st.is_cur(s) {
            return;
        }
        let Some(f) = st.feed_mut(s, id, generation) else {
            return;
        };
        f.token = m.resume_token.clone();
        f.held_at = m.sent_at.as_option().cloned();
        let mut deleted = m.deleted_session_ids.clone();
        if m.reset {
            let held = f.sessions.take();
            let now: HashMap<String, Session> = sessions.iter().map(|x| (x.session_id.clone(), x.clone())).collect();
            deleted.extend(gone_from(held.as_ref(), &now, m.next.as_option()));
            f.sessions = Some(now);
            f.more = m.next.is_set();
            f.projects.clear();
        } else {
            let map = f.sessions.get_or_insert_default();
            for x in &sessions {
                keep_later(map, x.clone());
            }
            for d in &deleted {
                map.remove(d);
            }
            f.more = trim_sessions(map, KEEP_SESSIONS) || f.more;
        }
        for p in &m.projects {
            f.projects.retain(|x| x.project_id != p.project_id);
            f.projects.push(crate::projects::project_of(id, p));
        }
        for pid in &m.removed_project_ids {
            f.projects.retain(|x| &x.project_id != pid);
        }
        if let Some(status) = m.status.as_option() {
            f.status = Some(status.clone());
        }
        self.work_seen_locked(&mut st, s, id, generation, m.work_seq);
        if !sessions.is_empty() || !deleted.is_empty() {
            broadcast_locked(&mut st, s, LocalWatch { sessions, deleted_session_ids: deleted, ..Default::default() });
        }
        // The screens are told of its sessions by that: they look again only
        // for the rest (a busy machine has ten such messages a second).
        if m.reset || m.status.is_set() || !m.projects.is_empty() || !m.removed_project_ids.is_empty() {
            kick_locked(&st);
        }
    }

    /// `followSessions` follows a machine without MachineService.Watch: its
    /// SessionService.WatchSessions, and once that is in place its newest
    /// sessions, state and projects (within `FOLLOW_TIMEOUT`), then each
    /// change; its state is read again after its sessions change
    /// (keepInfo).
    async fn follow_sessions(
        self: &Arc<Self>,
        fw: &Follow,
        ctx: &CancellationToken,
        timer: &Timer,
        n: &aide_peer::Machine,
        late: &impl Fn(Option<Error>) -> Error,
    ) -> Error {
        let session = n.session();
        let req = WatchSessionsRequest { view: SessionView::SESSION_VIEW_BASIC.into(), ..Default::default() };
        let too_old = || plain("its aided is too old to report session changes; update it");
        let mut stream = tokio::select! {
            r = session.watch_sessions(req) => match r {
                Ok(st) => st,
                Err(e) if e.code == ErrorCode::Unimplemented => return too_old(),
                Err(e) => return late(Some(e)),
            },
            _ = ctx.cancelled() => return late(None),
        };
        tokio::select! {
            r = stream.message::<SessionWatch>() => match r {
                Ok(Some(_)) => {}
                Ok(None) => return late(Some(plain("stopped at once"))),
                Err(e) if e.code == ErrorCode::Unimplemented => return too_old(),
                Err(e) => return late(Some(e)),
            },
            _ = ctx.cancelled() => return late(None),
        }
        // The watch is in place before the snapshot, so no change falls
        // between them; one the snapshot already holds is not taken back.
        let ask = ListSessionsRequest {
            limit: KEEP_SESSIONS as u32,
            view: SessionView::SESSION_VIEW_BASIC.into(),
            ..Default::default()
        };
        let mut page = tokio::select! {
            r = session.list_sessions(ask) => match r {
                Ok(p) => p.into_owned(),
                Err(e) => return late(Some(e)),
            },
            _ = ctx.cancelled() => return late(None),
        };
        page.sessions = basic_sessions(&page.sessions); // a machine from before views sends them whole
        let (changed_tx, changed_rx) = mpsc::channel(1);
        {
            let mut st = self.rep.mu.lock().unwrap();
            let mut gone = Vec::new();
            if let Some(f) = st.feed_mut(&fw.s, &fw.id, fw.generation) {
                let held = f.sessions.take(); // as last known, before it could not be read
                let now: HashMap<String, Session> =
                    page.sessions.iter().map(|x| (x.session_id.clone(), x.clone())).collect();
                gone = gone_from(held.as_ref(), &now, page.next.as_option());
                f.sessions = Some(now);
                f.more = page.next.is_set();
                f.changed = Some(changed_tx);
            }
            // Watchers hear of the snapshot; of the sessions held, one it
            // would list and does not was deleted meanwhile.
            broadcast_locked(
                &mut st,
                &fw.s,
                LocalWatch { sessions: page.sessions.clone(), deleted_session_ids: gone, ..Default::default() },
            );
        }
        tokio::select! {
            r = self.read_info(&fw.s, &fw.id, fw.generation, n, true) => if let Err(e) = r {
                return late(Some(e));
            },
            _ = ctx.cancelled() => return late(None),
        }
        if !timer.stop() {
            return late(None);
        }
        {
            let mut st = self.rep.mu.lock().unwrap();
            if let Some(f) = st.feed_mut(&fw.s, &fw.id, fw.generation) {
                f.conn = Some(n.clone());
            }
        }
        fw.ready();
        tokio::spawn(self.clone().keep_info(ctx.clone(), fw.clone(), n.clone(), changed_rx));
        loop {
            tokio::select! {
                r = stream.message::<SessionWatch>() => match r {
                    Ok(Some(m)) => self.sessions_changed(&fw.s, &fw.id, fw.generation, m.to_owned_message()),
                    Ok(None) => return plain("stopped watching"),
                    Err(e) => return e,
                },
                _ = ctx.cancelled() => return canceled(),
            }
        }
    }

    /// `readInfo` reads a machine's state, and its projects if asked, end
    /// to end.
    pub(crate) async fn read_info(
        self: &Arc<Self>,
        s: &Arc<Sources>,
        id: &str,
        generation: u64,
        n: &aide_peer::Machine,
        projects: bool,
    ) -> Result<()> {
        let info = n.info().get_info(GetInfoRequest::default()).await?.into_owned();
        let mut list = Vec::new();
        if projects {
            let res = n.info().list_projects(ListProjectsRequest::default()).await?.into_owned();
            list = res.projects.iter().map(|p| crate::projects::project_of(&n.machine_id, p)).collect();
        }
        let mut st = self.rep.mu.lock().unwrap();
        if st.is_cur(s) {
            if let Some(f) = st.feed_mut(s, id, generation) {
                f.status = info.status.as_option().cloned();
                if projects {
                    f.projects = list;
                }
            }
            kick_locked(&st);
        }
        Ok(())
    }

    /// `keepInfo` reads a followed machine's state again `STATUS_AFTER`
    /// its sessions change status (changed), and its state and projects
    /// every `INFO_EVERY`.
    async fn keep_info(
        self: Arc<Self>,
        ctx: CancellationToken,
        fw: Follow,
        n: aide_peer::Machine,
        mut changed: mpsc::Receiver<()>,
    ) {
        let mut every = tokio::time::interval_at(tokio::time::Instant::now() + INFO_EVERY, INFO_EVERY);
        loop {
            let projects = tokio::select! {
                _ = ctx.cancelled() => return,
                c = changed.recv() => {
                    if c.is_none() {
                        return;
                    }
                    tokio::select! {
                        _ = ctx.cancelled() => return,
                        _ = tokio::time::sleep(STATUS_AFTER) => {} // the changes after it come along
                    }
                    let _ = changed.try_recv();
                    false
                }
                _ = every.tick() => true,
            };
            if let Err(e) = self.read_info(&fw.s, &fw.id, fw.generation, &n, projects).await {
                self.debug("machine state not read", &[("machine", n.machine_id.clone()), ("err", go_text(&e))]);
            }
        }
    }

    /// `sessionsChanged` keeps a followed machine's changed sessions and
    /// passes them on.
    fn sessions_changed(self: &Arc<Self>, s: &Arc<Sources>, id: &str, generation: u64, m: SessionWatch) {
        let sessions = basic_sessions(&m.sessions);
        let deleted = m.deleted_session_ids;
        let mut st = self.rep.mu.lock().unwrap();
        if !st.is_cur(s) {
            return;
        }
        if let Some(f) = st.feed_mut(s, id, generation) {
            let mut status_changed = !deleted.is_empty();
            let map = f.sessions.get_or_insert_default();
            for x in &sessions {
                status_changed = status_changed || map.get(&x.session_id).is_none_or(|old| old.status != x.status);
                keep_later(map, x.clone());
            }
            for d in &deleted {
                map.remove(d);
            }
            f.more = trim_sessions(map, KEEP_SESSIONS) || f.more;
            if status_changed && let Some(c) = &f.changed {
                let _ = c.try_send(());
            }
        }
        broadcast_locked(&mut st, s, LocalWatch { sessions, deleted_session_ids: deleted, ..Default::default() });
    }

    // -----------------------------------------------------------------
    // LocalService.WatchSessions.

    /// `WatchSessions` sends session changes from all reachable machines
    /// (see LocalService.WatchSessions) until the caller leaves.
    pub async fn watch_sessions(self: &Arc<Self>, tx: Sender<LocalWatch>) -> Result<()> {
        self.require_init()?;
        let (mut ch, _g) = self.rep_add();
        loop {
            match ch.recv().await {
                None => {
                    return Err(Error::new(
                        ErrorCode::ResourceExhausted,
                        "fell behind on session changes; watch again",
                    ));
                }
                Some(m) => tx.send(m).await?,
            }
        }
    }

    /// `add`: a watcher, told first of the machines once the sources
    /// settled.
    pub(crate) fn rep_add(self: &Arc<Self>) -> (mpsc::Receiver<LocalWatch>, WatcherGuard) {
        let (tx, rx) = mpsc::channel(WATCHER_BUFFER);
        let id = next_id();
        let mut st = self.rep.mu.lock().unwrap();
        st.watchers.insert(id, tx.clone());
        let s = self.start_locked(&mut st);
        if let Some(d) = st.data(&s).filter(|d| d.is_settled) {
            let _ = tx.try_send(state(d).0);
        }
        (rx, WatcherGuard { o: self.clone(), id })
    }

    /// `keepHeldAt` keeps the machines' held_at of stopped sources, for a
    /// start from nothing (the app launched again) to ask for what was
    /// deleted since.
    pub(crate) fn keep_held_at(&self, d: &SrcData) {
        let mut kept = self.held_at_kept();
        let mut changed = false;
        for (id, f) in &d.feeds {
            let Some(t) = &f.held_at else {
                continue;
            };
            let v = crate::liveness::format(time_of(t));
            if kept.get(id) != Some(&v) {
                kept.insert(id.clone(), v);
                changed = true;
            }
        }
        if changed {
            let _ = self.st.set(K_HELD_AT, serde_json::to_string(&kept).unwrap_or_default().as_bytes());
        }
    }

    fn held_at_kept(&self) -> BTreeMap<String, String> {
        let b = self.st.get_or_empty(K_HELD_AT);
        if b.is_empty() {
            return BTreeMap::new();
        }
        serde_json::from_slice(&b).unwrap_or_default()
    }

    /// `heldSince`: the machines' kept held_at, for sources started from
    /// nothing.
    fn held_since(&self) -> HashMap<String, Timestamp> {
        self.held_at_kept()
            .into_iter()
            .filter_map(|(id, v)| crate::liveness::parse(&v).map(|t| (id, ts_of(t))))
            .collect()
    }
}

/// Removes a watcher when it goes (`remove`).
pub(crate) struct WatcherGuard {
    o: Arc<Owner>,
    id: u64,
}

impl Drop for WatcherGuard {
    fn drop(&mut self) {
        let mut st = self.o.rep.mu.lock().unwrap();
        st.watchers.remove(&self.id); // ended already if it fell behind
        st.last_use = Some(Instant::now());
    }
}

/// A duration as Go's slog writes one rounded to the millisecond ("1.234s").
fn go_ms(d: Duration) -> String {
    let ms = d.as_millis() as i64;
    aide_cli::godur::format(ms * 1_000_000)
}

/// `testSources`: sources set as running, with nothing started: what a
/// test fills in by hand.
#[cfg(test)]
pub(crate) fn test_sources(o: &Arc<Owner>, d: SrcData) -> Arc<Sources> {
    let _ = o.rep.owner.set(Arc::downgrade(o));
    let s = Arc::new(Sources {
        id: next_id(),
        ctx: CancellationToken::new(),
        who: o.who(),
        settled: Signal::default(),
        listed: Signal::default(),
        warm: false,
        ear: Mutex::new(None),
    });
    o.rep.mu.lock().unwrap().cur = Some((s.clone(), d));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::session::v1::{SessionProgress, SessionStatus};

    fn at(id: &str, seq: u64, t: i64, status: SessionStatus) -> Session {
        Session {
            session_id: id.into(),
            status: status.into(),
            updated_at: MessageField::some(Timestamp { seconds: t, ..Default::default() }),
            progress: MessageField::some(SessionProgress { last_event_seq: seq, ..Default::default() }),
            ..Default::default()
        }
    }

    /// TestKeepLater: a later state of a session replaces the kept one,
    /// by its events, then by its time; an earlier one, as a snapshot read
    /// before a change came, does not.
    #[test]
    fn keep_later_keeps_the_later_state() {
        let t0 = 1_000_000;
        let (idle, running) = (SessionStatus::SESSION_STATUS_IDLE, SessionStatus::SESSION_STATUS_RUNNING);
        for (name, kept, got, want) in [
            ("more events", at("s", 3, t0, running), at("s", 4, t0, idle), idle),
            ("fewer events", at("s", 4, t0, running), at("s", 3, t0 + 3600, idle), running),
            ("same events, later", at("s", 4, t0, running), at("s", 4, t0 + 1, idle), idle),
            ("same events, earlier", at("s", 4, t0 + 1, running), at("s", 4, t0, idle), running),
            ("same state", at("s", 4, t0, running), at("s", 4, t0, idle), idle),
        ] {
            let mut m = HashMap::from([("s".to_string(), kept)]);
            keep_later(&mut m, got);
            assert_eq!(m["s"].status.as_known(), Some(want), "{name}");
        }
        let mut m = HashMap::new();
        keep_later(&mut m, at("new", 1, t0, idle));
        assert!(m.contains_key("new"), "a new session is not kept");
    }

    /// TestTrimSessions: trimming keeps a machine's newest sessions and
    /// every unsettled one, and says when it dropped some.
    #[test]
    fn trim_keeps_the_newest_and_unsettled() {
        let mut m = HashMap::new();
        for i in 0..10 {
            let status =
                if i == 0 { SessionStatus::SESSION_STATUS_WAITING_INPUT } else { SessionStatus::SESSION_STATUS_IDLE };
            let s = at(&format!("s{i}"), 1, 1_000_000 + i * 60, status);
            m.insert(s.session_id.clone(), s);
        }
        assert!(!trim_sessions(&mut m, 10), "dropped sessions at the limit");
        assert!(trim_sessions(&mut m, 4), "said nothing was dropped");
        let mut kept: Vec<_> = m.keys().cloned().collect();
        kept.sort();
        assert_eq!(kept, ["s0", "s6", "s7", "s8", "s9"]);
    }

    /// TestPolledKeepsTheNewest: a poll that started earlier never
    /// overwrites what a later one found.
    #[test]
    fn polled_keeps_the_newest() {
        let mut p: Polled<LocalClient> = Polled::default();
        assert!(p.set(2, vec![LocalClient { label: "after the write".into(), ..Default::default() }], None));
        assert!(!p.set(1, Vec::new(), None), "an older poll overwrote a newer one");
        let (mut got, _) = listed(&p);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].label, "after the write");
        got[0].label = "changed by a caller".into();
        assert_eq!(listed(&p).0[0].label, "after the write", "a caller changed the replica");
    }

    /// A machine's session changes go to the screens as they are; only a
    /// change of what else they show of it makes them look at everything.
    #[tokio::test]
    async fn only_more_than_sessions_kicks_the_screens() {
        let dir = tempfile::tempdir().unwrap();
        let o = Owner::open_profile(crate::owner::Config::new(dir.path())).unwrap();
        let (mut kick, _screen) = o.rep.screen();
        let (s, feed) = (test_sources(&o, SrcData::default()), Feed::default());
        let generation = feed.generation;
        o.rep.mu.lock().unwrap().data_mut(&s).unwrap().feeds.insert("m_1".into(), feed);
        let (mut changes, _watcher) = o.rep_add();
        let _ = kick.try_recv();
        let one = || vec![at("s", 1, 1_000_000, SessionStatus::SESSION_STATUS_RUNNING)];
        for (name, m, looks) in [
            ("a session", WatchResponse { sessions: one(), ..Default::default() }, false),
            ("a session gone", WatchResponse { deleted_session_ids: vec!["s".into()], ..Default::default() }, false),
            ("its state", WatchResponse { status: MessageField::some(Default::default()), ..Default::default() }, true),
            ("a project", WatchResponse { projects: vec![Default::default()], ..Default::default() }, true),
            ("a project gone", WatchResponse { removed_project_ids: vec!["p".into()], ..Default::default() }, true),
            ("everything", WatchResponse { reset: true, sessions: one(), ..Default::default() }, true),
        ] {
            let told = !m.sessions.is_empty() || !m.deleted_session_ids.is_empty();
            o.machine_changed(&s, "m_1", generation, m);
            assert_eq!(kick.try_recv().is_ok(), looks, "{name}: do the screens look again?");
            assert_eq!(changes.try_recv().is_ok(), told, "{name}: are the screens told of the session?");
        }
        o.close();
    }

    #[test]
    fn owns_session_by_prefix() {
        for (machine, session, want) in [
            ("m_abcdef0123", "s_abcdef_01j", true),
            ("m_abcdef0123", "s_abcdeg_01j", false),
            ("m_abcdef0123", "x_abcdef_01j", false),
            ("m_abcdef0123", "s_abcdef", false),
        ] {
            assert_eq!(owns_session(machine, session), want, "{machine} {session}");
        }
    }

    /// TestO06FollowLateIsNeverNil (工单 #239 O-06).
    #[test]
    fn follow_late_is_never_none() {
        let stopped = CancellationToken::new();
        stopped.cancel();
        let ctx = stopped.child_token();
        assert_eq!(crate::text(&follow_late(&stopped, &ctx, None)), "did not answer in time");
        let running = CancellationToken::new();
        let timed_out = running.child_token();
        timed_out.cancel();
        assert_eq!(crate::text(&follow_late(&running, &timed_out, None)), "did not answer in time");
        assert_eq!(
            crate::text(&follow_late(&running, &timed_out, Some(plain("refused")))),
            "did not answer in time",
            "timed out while running"
        );
        assert_eq!(crate::text(&follow_late(&running, &CancellationToken::new(), Some(plain("refused")))), "refused");
        assert_eq!(crate::text(&follow_late(&stopped, &ctx, Some(plain("refused")))), "refused");
    }

    #[test]
    fn times_and_timestamps() {
        let t = SystemTime::UNIX_EPOCH + Duration::new(1_767_225_600, 5);
        assert_eq!(time_of(&ts_of(t)), t);
        let before = SystemTime::UNIX_EPOCH - Duration::new(1, 500_000_000);
        let ts = ts_of(before);
        assert_eq!((ts.seconds, ts.nanos), (-2, 500_000_000));
        assert_eq!(time_of(&ts), before);
    }

    /// TestO04FailedListsAreNotEmptyAfterPause, its first half: sources
    /// started again from stopped ones keep the lists the relay could not
    /// give as failed, with what was last listed, not as empty ones.
    #[test]
    fn adopt_keeps_failed_lists() {
        let mut held = SrcData::default();
        held.clients.set(
            1,
            vec![LocalClient { grant_id: "g_1".into(), label: "bot".into(), ..Default::default() }],
            Some(plain("unreachable")),
        );
        held.devices.set(
            1,
            vec![DeviceEntry { key_id: "k_1".into(), label: "phone".into(), ..Default::default() }],
            None,
        );
        held.feeds.insert(
            "m_1".into(),
            Feed {
                name: "vps".into(),
                online: true,
                ready: true,
                token: b"t".to_vec(),
                err: "x".into(),
                ..Default::default()
            },
        );
        let d = adopt(&held);
        let (clients, err) = listed(&d.clients);
        assert_eq!(clients.len(), 1);
        assert!(err.is_some(), "the agents the relay could not list lost their error");
        assert_eq!(listed(&d.devices).0.len(), 1);
        let f = &d.feeds["m_1"];
        assert!(f.online && !f.ready && !f.running && f.err.is_empty(), "a feed adopted is followed afresh");
        assert_eq!(f.token, b"t", "and resumes from its token");
    }

    /// The replica on the Rust relay, an owner with no machines: the
    /// sources settle, a watcher then hears of the machines, ListSessions answers
    /// from it, and (工单 #239 O-07) a refresh whose watch of the relay
    /// starts again just as the sources stop is answered then.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn replica_on_the_rust_relay() {
        use aide_proto::aide::local::v1::{ListSessionsRequest as LocalList, SetupRequest};
        let rdir = tempfile::tempdir().unwrap();
        let server = aide_relay::Server::open(aide_relay::Config {
            data_dir: rdir.path().to_path_buf(),
            setup_code_ttl: Duration::from_secs(600),
            ..Default::default()
        })
        .unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", ln.local_addr().unwrap());
        let serving = tokio::spawn(server.clone().serve(ln));
        let code = server.setup_code().unwrap();

        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::owner::Config::new(dir.path());
        cfg.log = Arc::new(|_, _, _| {});
        let dev = crate::profiles::Device::open(cfg).unwrap();
        let stop = CancellationToken::new();
        let (d2, s2) = (dev.clone(), stop.clone());
        let running = tokio::spawn(async move { d2.run(s2).await });
        let o = dev.owner();
        o.setup(&SetupRequest {
            relay_url: url,
            setup_code: code,
            account: "owner".into(),
            password: "correct horse battery".into(),
            label: "rust pc".into(),
            platform: "linux".into(),
            ..Default::default()
        })
        .await
        .unwrap();
        for _ in 0..400 {
            if o.status().relay_connected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(o.status().relay_connected, "not connected as the owner");

        let wait = Duration::from_secs(15);
        // Settled (an owner with no machines tells watchers nothing until
        // then, as Go's), a watcher hears of the machines at once.
        tokio::time::timeout(wait, o.rep_use()).await.expect("the sources did not settle").unwrap();
        let (mut ch, g) = o.rep_add();
        let first = tokio::time::timeout(wait, ch.recv()).await.expect("no first message").unwrap();
        assert!(first.machines_changed && first.unreachable.is_empty(), "{first:?}");
        drop(g);
        let res = tokio::time::timeout(wait, o.list_sessions(LocalList::default())).await.unwrap().unwrap();
        assert!(res.sessions.is_empty() && res.unreachable.is_empty(), "{res:?}");

        let s = o.rep_use().await.unwrap();
        let (done, answered) = oneshot::channel();
        let mut done = Some(done);
        for _ in 0..300 {
            let ear = s.ear.lock().unwrap().take();
            if let Some(e) = ear {
                e.send(done.take().unwrap()).unwrap(); // as refresh asks, once the relay is watched
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(done.is_none(), "the relay is not watched");
        o.rep.pause();
        let _ = tokio::time::timeout(Duration::from_secs(5), answered)
            .await
            .expect("the refresh still waits, the sources stopped");
        tokio::time::timeout(Duration::from_secs(1), o.refresh())
            .await
            .expect("a refresh with the sources stopped waits");

        stop.cancel();
        let _ = running.await;
        dev.close();
        server.close().await;
        serving.abort();
    }
}
