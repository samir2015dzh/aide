//! Persists events and session rows in batched transactions
//! (one fsync per batch instead of per event) and hands each event on only
//! after it is committed, so subscribers never see an event that a crash
//! could lose.
//!
//! A batch the store refuses is written again a few times
//! ([`WRITE_RETRIES`]): a passing failure loses nothing and shows nothing
//! early. One it keeps refusing is delivered all the same, so that whoever
//! waits for a turn's end is not left waiting; its events are then missing
//! from the store.
//!
//! The writer is generic over the live session `L` its ops name (M1.4's
//! `live`): it hands their events back with them.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use aide_proto::aide::session::v1::SessionEvent;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

use crate::machine::Log;
use crate::metrics::M;
use crate::store::{ProjectMerge, SessionRow, Store};
use crate::workcount::WorkWho;
use crate::{Error, Result, go_text};

/// `writeOp`: one event, session row, idempotency key and/or turn commit to
/// persist. done, if set, receives the commit result.
pub(crate) struct WriteOp<L> {
    /// `l`: the live session the event is of, handed back with it.
    pub(crate) live: Option<Arc<L>>,
    /// `l.id`.
    pub(crate) session_id: String,
    pub(crate) ev: Option<SessionEvent>,
    pub(crate) row: Option<SessionRow>,
    pub(crate) idem: Option<IdemKey>,
    pub(crate) turn: Option<TurnRec>,
    /// A rollback forgets the turns after drop_turns.turn.
    pub(crate) drop_turns: Option<TurnRec>,
    pub(crate) done: Option<oneshot::Sender<Result<()>>>,
    /// Delivered in order with the events around it, never stored.
    pub(crate) draft: Option<SessionEvent>,
    /// ev's tool output, whole (its event holds the first part).
    pub(crate) output: String,
    /// For a turn's start and end, the session's creator, agent and project,
    /// which its work is counted under.
    pub(crate) who: Option<WorkWho>,
    /// ev is a side chat's.
    pub(crate) side: bool,
    /// A quarter in which the sessions with a turn in progress are marked at
    /// work (Sessions.CountWork).
    pub(crate) work_tick: i64,
    /// Projects merged into another (工单 #298), kept and their work counts
    /// folded, in order with the turns counted around it.
    pub(crate) merge: Option<ProjectMerge>,
    /// Its place in the queue, given back once it is written.
    pub(crate) place: Option<OwnedSemaphorePermit>,
}

impl<L> Default for WriteOp<L> {
    fn default() -> Self {
        WriteOp {
            live: None,
            session_id: String::new(),
            ev: None,
            row: None,
            idem: None,
            turn: None,
            drop_turns: None,
            done: None,
            draft: None,
            output: String::new(),
            who: None,
            side: false,
            work_tick: 0,
            merge: None,
            place: None,
        }
    }
}

/// `idemKey`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IdemKey {
    pub(crate) client_id: String,
    pub(crate) key: String,
    pub(crate) session_id: String,
}

/// `turnRec`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TurnRec {
    pub(crate) session_id: String,
    pub(crate) turn: u32,
    pub(crate) commit: String,
}

/// `errWriterClosed`.
pub(crate) const ERR_WRITER_CLOSED: &str = "the session store is closed";

/// `maxBatch`.
pub(crate) const MAX_BATCH: usize = 2048;

/// How many ops wait before `room` holds the agents' events back.
pub(crate) const QUEUE: usize = 8192;

/// `writeRetries`: how long the writer waits before each new try of a
/// batch the store refused.
pub(crate) const WRITE_RETRIES: [Duration; 3] =
    [Duration::from_millis(100), Duration::from_millis(400), Duration::from_millis(1600)];

/// What stores a batch (Store.write_batch, whose statements can be run
/// again).
pub(crate) type WriteFn<L> = Box<dyn Fn(&[Box<WriteOp<L>>]) -> Result<()> + Send>;
/// What hands a committed event on.
pub(crate) type DeliverFn<L> = Box<dyn Fn(Option<&Arc<L>>, SessionEvent) + Send>;
/// What is told of each session row committed.
pub(crate) type StoredFn = Box<dyn Fn(&str) + Send>;

/// `writer`.
pub(crate) struct Writer<L> {
    /// The queue; None once closed (closeMu orders put against close:
    /// writes after close, from session tasks still finishing at shutdown,
    /// are dropped).
    ch: RwLock<Option<Sender<Box<WriteOp<L>>>>>,
    places: Arc<Semaphore>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl<L: Send + Sync + 'static> Writer<L> {
    /// `newWriter`: a writer storing into st.
    pub(crate) fn new(st: Arc<Store>, log: Log, deliver: DeliverFn<L>, stored: StoredFn) -> Writer<L> {
        Writer::with(
            Box::new(move |ops: &[Box<WriteOp<L>>]| st.write_batch(ops)),
            log,
            deliver,
            stored,
            WRITE_RETRIES.to_vec(),
        )
    }

    /// A writer with its write and retries given (the tests').
    pub(crate) fn with(
        write: WriteFn<L>,
        log: Log,
        deliver: DeliverFn<L>,
        stored: StoredFn,
        retries: Vec<Duration>,
    ) -> Writer<L> {
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new()
            .name("aide-machine-writer".into())
            .spawn(move || run(rx, write, log, deliver, stored, retries))
            .expect("start the writer");
        Writer { ch: RwLock::new(Some(tx)), places: Arc::new(Semaphore::new(QUEUE)), thread: Mutex::new(Some(thread)) }
    }

    /// Waits while the queue is full: the backpressure on the agents, whose
    /// events come through here (Sessions.pump). `put` itself never waits:
    /// it is called with a session's locks held, on the threads every other
    /// task runs on.
    pub(crate) async fn room(&self) {
        if self.places.available_permits() == 0 {
            let start = Instant::now();
            let _ = self.places.acquire().await;
            M.write_wait.since(start);
        }
    }

    /// `put`: queues op; one put after close is dropped, its waiter told.
    pub(crate) fn put(&self, mut op: WriteOp<L>) {
        let g = self.ch.read().unwrap();
        let Some(ch) = g.as_ref() else {
            if let Some(done) = op.done.take() {
                let _ = done.send(Err(crate::plain(ERR_WRITER_CLOSED)));
            }
            return;
        };
        op.place = self.places.clone().try_acquire_owned().ok();
        let _ = ch.send(Box::new(op));
    }

    /// `sync`: queues op and waits until it, and everything queued before
    /// it, is committed: many concurrent callers share one transaction.
    pub(crate) async fn sync(&self, mut op: WriteOp<L>) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        op.done = Some(tx);
        self.put(op);
        rx.await.unwrap_or_else(|_| Err(crate::plain(ERR_WRITER_CLOSED)))
    }

    /// `sync` from a thread that is not async.
    #[cfg(test)]
    pub(crate) fn sync_blocking(&self, mut op: WriteOp<L>) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        op.done = Some(tx);
        self.put(op);
        rx.blocking_recv().unwrap_or_else(|_| Err(crate::plain(ERR_WRITER_CLOSED)))
    }

    /// `close`: what is queued is written; then the writer stops.
    pub(crate) fn close(&self) {
        self.ch.write().unwrap().take();
        if let Some(t) = self.thread.lock().unwrap().take() {
            let _ = t.join();
        }
    }
}

impl<L> Drop for Writer<L> {
    fn drop(&mut self) {
        self.ch.write().unwrap().take();
        if let Some(t) = self.thread.lock().unwrap().take() {
            let _ = t.join();
        }
    }
}

fn run<L>(
    rx: Receiver<Box<WriteOp<L>>>,
    write: WriteFn<L>,
    log: Log,
    deliver: DeliverFn<L>,
    stored: StoredFn,
    retries: Vec<Duration>,
) {
    let mut batch: Vec<Box<WriteOp<L>>> = Vec::new();
    while let Ok(op) = rx.recv() {
        batch.push(op);
        while batch.len() < MAX_BATCH {
            match rx.try_recv() {
                Ok(op) => batch.push(op),
                Err(_) => break,
            }
        }
        let mut err: Option<Error> = None;
        if stores(&batch) {
            let start = Instant::now();
            let mut res = write(&batch);
            for wait in &retries {
                let Err(e) = &res else { break };
                log(
                    "WARN",
                    "persist batch, trying again",
                    &[("ops", batch.len().to_string()), ("in", format!("{wait:?}")), ("err", go_text(e))],
                );
                M.batch_retries.inc();
                std::thread::sleep(*wait);
                res = write(&batch);
            }
            if let Err(e) = res {
                log(
                    "ERROR",
                    "persist batch: its events are not stored",
                    &[("ops", batch.len().to_string()), ("err", go_text(&e))],
                );
                err = Some(e);
            }
            M.batch.since(start);
            M.batches.inc();
            M.batch_ops.add(batch.len() as i64);
        }
        // The ops (a tool's whole output among them) go now, not when the
        // next batch writes over them (work order #40).
        for mut op in batch.drain(..) {
            if let Some(ev) = op.ev.take() {
                deliver(op.live.as_ref(), ev);
            }
            if let Some(d) = op.draft.take() {
                deliver(op.live.as_ref(), d);
            }
            if let Some(r) = &op.row {
                stored(&r.id);
            }
            if let Some(done) = op.done.take() {
                let _ = done.send(match &err {
                    None => Ok(()),
                    Some(e) => Err(e.clone()),
                });
            }
        }
    }
}

/// `stores`: whether a batch has anything to store (not only drafts).
fn stores<L>(batch: &[Box<WriteOp<L>>]) -> bool {
    batch.iter().any(|op| op.draft.is_none())
}

/// `snapshotRow`: a copy of a session row for persistence. The row is
/// stored because it changed, so it is stamped updated now.
pub(crate) fn snapshot_row(r: &mut SessionRow) -> SessionRow {
    r.updated_at = SystemTime::now();
    r.clone()
}

/// `cloneRow`: a copy of a session row, without stamping it.
pub(crate) fn clone_row(r: &SessionRow) -> SessionRow {
    r.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// TestWriterTriesARefusedBatchAgain: a batch the store refuses is
    /// written again: while it is refused nothing is delivered, and once it
    /// is stored its events are, with no error for whoever waited. A batch
    /// refused every time is delivered all the same, and its waiter gets
    /// the error.
    #[test]
    fn writer_tries_a_refused_batch_again() {
        for (name, refusals, want_tries, stored) in
            [("refused twice", 2, 3, true), ("refused every time", 100, 4, false)]
        {
            let tries = Arc::new(AtomicUsize::new(0));
            let delivered = Arc::new(AtomicUsize::new(0));
            let early = Arc::new(AtomicUsize::new(0));
            let (t, d, e) = (tries.clone(), delivered.clone(), early.clone());
            let write: WriteFn<()> = Box::new(move |_| {
                let n = t.fetch_add(1, Ordering::SeqCst) + 1;
                if d.load(Ordering::SeqCst) > 0 {
                    e.fetch_add(1, Ordering::SeqCst);
                }
                if n <= refusals { Err(crate::plain("disk I/O error")) } else { Ok(()) }
            });
            let d = delivered.clone();
            let w: Writer<()> = Writer::with(
                write,
                Arc::new(|_, _, _| {}),
                Box::new(move |_, _| {
                    d.fetch_add(1, Ordering::SeqCst);
                }),
                Box::new(|_| {}),
                vec![Duration::from_millis(20); 3],
            );
            let err = w.sync_blocking(WriteOp {
                live: Some(Arc::new(())),
                ev: Some(SessionEvent { seq: 1, ..Default::default() }),
                ..Default::default()
            });
            w.close();
            assert_eq!(stored, err.is_ok(), "{name}: the waiter got {err:?}");
            assert_eq!(tries.load(Ordering::SeqCst), want_tries, "{name}: writes");
            assert_eq!(early.load(Ordering::SeqCst), 0, "{name}: delivered while its batch was still being tried");
            assert_eq!(delivered.load(Ordering::SeqCst), 1, "{name}: delivered");
        }
    }

    /// While the store takes nothing and the queue is full, an op is queued
    /// without waiting, and only `room` waits, holding up no other task of
    /// its thread; it goes on once the store takes them, and all are stored.
    #[tokio::test]
    async fn a_full_queue_holds_no_thread() {
        let (go, held) = channel::<()>();
        let stored = Arc::new(AtomicUsize::new(0));
        let n = stored.clone();
        let write: WriteFn<()> = Box::new(move |ops| {
            let _ = held.recv();
            n.fetch_add(ops.len(), Ordering::SeqCst);
            Ok(())
        });
        let w = Writer::with(write, Arc::new(|_, _, _| {}), Box::new(|_, _| {}), Box::new(|_| {}), vec![]);
        w.room().await;
        for _ in 0..QUEUE + 5 {
            w.put(WriteOp::default());
        }
        let wait = tokio::time::timeout(Duration::from_millis(50), w.room()).await;
        assert!(wait.is_err(), "a full queue has room");
        drop(go);
        w.room().await;
        w.sync(WriteOp::default()).await.unwrap();
        assert_eq!(stored.load(Ordering::SeqCst), QUEUE + 6);
    }

    /// A put after close is dropped, and its waiter told the store is
    /// closed.
    #[test]
    fn put_after_close() {
        let w: Writer<()> =
            Writer::with(Box::new(|_| Ok(())), Arc::new(|_, _, _| {}), Box::new(|_, _| {}), Box::new(|_| {}), vec![]);
        w.close();
        let err = w.sync_blocking(WriteOp::default()).unwrap_err();
        assert_eq!(crate::text(&err), ERR_WRITER_CLOSED);
    }
}
