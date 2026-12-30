//! The load: agents that start sessions through the relay, follow their
//! turns and archive them, and what they see of it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use aide_e2e::joined::join_relay;
use aide_e2e::*;
use aide_identity::Trust;
use aide_peer::{Client, Machine};
use buffa::Message as _;
use connectrpc::ConnectError;
use rv1::JoinKind;
use sv1::{SessionEvent, SessionStatus as Status};
use tokio::task::JoinSet;

use crate::opts::Opts;

/// An agent identity with one relay connection and one tunnel.
pub struct Agent {
    machine: Machine,
    _client: Client,
}

/// Logs n agents in and connects them to the machine.
pub fn agents(w: &OwnerMac, machine_id: &str, n: usize) -> Vec<Agent> {
    let one = |i| {
        let label = format!("bench-{i}");
        let a = join_relay(&w.server, JoinKind::JOIN_KIND_AGENT, &label, PASSWORD).or_fatal(&w.t, "log in");
        let trust = Trust::new(&a.answer.owner_id);
        trust.accept_root_chain(&a.answer.root_chain).or_fatal(&w.t, "the owner's root chain");
        let client = block(Client::connect(a.dialer(&w.server), Arc::new(trust))).or_fatal(&w.t, "connect");
        let machine = block(client.machine(machine_id, secs(30))).or_fatal(&w.t, "reach the machine");
        Agent { machine, _client: client }
    };
    (0..n).map(one).collect()
}

/// How long a turn may take beyond its nominal time.
const PATIENCE: Duration = secs(300);

pub struct Load {
    o: Opts,
    agents: Vec<Agent>,
    pub started: AtomicU64,
    pub completed: AtomicU64,
    pub failed: AtomicU64,
    pub errors: Mutex<BTreeMap<String, u64>>,
    /// The sessions, each with its agent: only the one that started it may
    /// archive it.
    sessions: Mutex<Vec<(String, usize)>>,
    /// How long each phase took, each time.
    pub times: Mutex<BTreeMap<String, Vec<Duration>>>,
    pub events: AtomicU64,
    pub event_bytes: AtomicU64,
    /// The events since `lately` was last asked, and their worst lag.
    lately: Mutex<(u64, Duration)>,
}

impl Load {
    pub fn new(o: Opts, agents: Vec<Agent>) -> Load {
        Load {
            o,
            agents,
            started: AtomicU64::default(),
            completed: AtomicU64::default(),
            failed: AtomicU64::default(),
            errors: Mutex::default(),
            sessions: Mutex::default(),
            times: Mutex::default(),
            events: AtomicU64::default(),
            event_bytes: AtomicU64::default(),
            lately: Mutex::default(),
        }
    }

    pub fn outcome(&self) -> String {
        let n = |v: &AtomicU64| v.load(Ordering::SeqCst);
        format!("started {}, completed {}, failed {}", n(&self.started), n(&self.completed), n(&self.failed))
    }

    /// The events received since the last call, and their worst lag.
    pub fn lately(&self) -> (u64, Duration) {
        std::mem::take(&mut *self.lately.lock().unwrap())
    }

    /// Runs every session; how long it took.
    pub async fn run(self: Arc<Self>) -> Duration {
        let began = Instant::now();
        let next = Arc::new(AtomicUsize::new(0));
        let mut workers = JoinSet::new();
        for _ in 0..self.o.concurrency {
            let (l, next) = (self.clone(), next.clone());
            workers.spawn(async move {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= l.o.sessions {
                        return;
                    }
                    match l.session(i).await {
                        Ok(()) => drop(l.completed.fetch_add(1, Ordering::SeqCst)),
                        Err(e) => l.fail(e),
                    }
                }
            });
        }
        workers.join_all().await;
        began.elapsed()
    }

    /// Archives the sessions, 64 at once.
    pub async fn archive_all(self: Arc<Self>) {
        let mut archiving = JoinSet::new();
        let sessions = self.sessions.lock().unwrap().clone();
        for (id, agent) in sessions {
            let l = self.clone();
            if archiving.len() == 64 {
                archiving.join_next().await;
            }
            archiving.spawn(async move { l.archive(&id, agent).await });
        }
        archiving.join_all().await;
    }

    async fn archive(&self, id: &str, agent: usize) {
        let began = Instant::now();
        let req = sv1::ArchiveSessionRequest { session_id: id.into(), ..Default::default() };
        match self.agents[agent].machine.session().archive_session(req).await {
            Ok(_) => self.took("archive_rpc", began.elapsed()),
            Err(e) => self.fail(format!("archive: {e}")),
        }
    }

    fn took(&self, phase: &str, d: Duration) {
        self.times.lock().unwrap().entry(phase.into()).or_default().push(d);
    }

    fn fail(&self, e: String) {
        self.failed.fetch_add(1, Ordering::SeqCst);
        *self.errors.lock().unwrap().entry(e.chars().take(120).collect()).or_default() += 1;
    }

    /// The i'th session, its turns one after the other.
    async fn session(self: &Arc<Self>, i: usize) -> Result<(), String> {
        let agent = i % self.agents.len();
        let calls = self.agents[agent].machine.session();
        let began = Instant::now();
        let req = sv1::StartSessionRequest {
            idempotency_key: format!("bench-{i}"),
            ..in_project("bench", "codex", &format!("bench task {i}"))
        };
        let r = calls.start_session(req).await;
        self.took("start_rpc", began.elapsed());
        let id = r.map_err(|e| format!("start: {e}"))?.into_owned().session.session_id.clone();
        self.started.fetch_add(1, Ordering::SeqCst);
        self.sessions.lock().unwrap().push((id.clone(), agent));
        for _ in 0..self.o.watchers {
            let (l, id) = (self.clone(), id.clone());
            tokio::spawn(async move { l.follow(agent, &id, 0, "watcher_event_lag", |_| {}).await });
        }
        let mut seq = self.turn(agent, &id, 0, began, "turn1").await?;
        for n in 2..=self.o.turns {
            let began = Instant::now();
            let req = sv1::SendMessageRequest {
                session_id: id.clone(),
                text: format!("follow-up {n}"),
                ..Default::default()
            };
            calls.send_message(req).await.map_err(|e| format!("send: {e}"))?;
            self.took("send_rpc", began.elapsed());
            seq = self.turn(agent, &id, seq, began, "turnN").await?;
        }
        if self.o.hold.is_zero() {
            self.archive(&id, agent).await;
        }
        Ok(())
    }

    /// Follows the session's events after seq until its turn, begun at
    /// `began`, is over, and keeps how long its phases took. The last seq.
    async fn turn(&self, agent: usize, id: &str, seq: u64, began: Instant, name: &str) -> Result<u64, String> {
        let (mut running, mut first) = (false, false);
        let turn = self.follow(agent, id, seq, "event_lag", |ev| match &ev.kind {
            Some(EventKind::Status(s)) if !running && s.status == Status::SESSION_STATUS_RUNNING => {
                running = true;
                self.took(&format!("{name}_to_running"), began.elapsed());
            }
            Some(EventKind::ToolCall(_) | EventKind::AgentMessage(_)) if !first => {
                first = true;
                self.took(&format!("{name}_first_event"), began.elapsed());
            }
            _ => {}
        });
        let within = PATIENCE + millis(self.o.turn_ms);
        let end = tokio::time::timeout(within, turn).await.map_err(|_| format!("no end of the turn in {within:?}"))?;
        match end.map_err(|e| format!("events: {e}"))? {
            Some((seq, s)) if s.status == Status::SESSION_STATUS_IDLE => {
                self.took(&format!("{name}_turn_total"), began.elapsed());
                Ok(seq)
            }
            Some((_, s)) => Err(format!("session {:?}: {}", s.status, s.reason)),
            None => Err("stream ended early".into()),
        }
    }

    /// Has each see the session's events after seq until its turn is over:
    /// the last one's seq and its status; none when they ended before.
    async fn follow(
        &self,
        agent: usize,
        id: &str,
        seq: u64,
        lag: &str,
        mut each: impl FnMut(&SessionEvent),
    ) -> Result<Option<(u64, sv1::StatusChanged)>, ConnectError> {
        let req =
            sv1::StreamEventsRequest { session_id: id.into(), after_seq: seq, follow: true, ..Default::default() };
        let mut events = self.agents[agent].machine.session().stream_events(req).await?;
        while let Some(ev) = events.message().await? {
            let ev = ev.to_owned_message();
            self.seen(&ev, lag);
            each(&ev);
            if let Some(EventKind::Status(s)) = &ev.kind
                && ![Status::SESSION_STATUS_QUEUED, Status::SESSION_STATUS_PREPARING, Status::SESSION_STATUS_RUNNING]
                    .iter()
                    .any(|goes_on| s.status == *goes_on)
            {
                return Ok(Some((ev.seq, (**s).clone())));
            }
        }
        Ok(None)
    }

    /// Keeps how long ev took from the machine to this subscriber (the same
    /// computer, the same clock).
    fn seen(&self, ev: &SessionEvent, lag: &str) {
        self.events.fetch_add(1, Ordering::Relaxed);
        self.event_bytes.fetch_add(ev.encoded_len() as u64, Ordering::Relaxed);
        let late = ev.ts.as_option().map(|ts| since(SystemTime::now(), ts));
        let mut l = self.lately.lock().unwrap();
        *l = (l.0 + 1, l.1.max(late.unwrap_or_default()));
        drop(l);
        if let Some(d) = late {
            self.took(lag, d);
        }
    }
}
