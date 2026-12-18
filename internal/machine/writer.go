package machine

import (
	"errors"
	"log/slog"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/pkg/metrics"
)

// writeOp is one event, session row, idempotency key and/or turn commit to
// persist. done, if set, receives the commit result.
type writeOp struct {
	l    *live
	ev   *sessionv1.SessionEvent
	row  *sessionRow
	idem *idemKey
	turn *turnRec
	// dropTurns: a rollback forgets the turns after dropTurns.turn.
	dropTurns *turnRec
	done      chan error

	// draft is delivered in order with the events around it, never stored.
	draft *sessionv1.SessionEvent
	// output: ev's tool output, whole (its event holds the first part).
	output string
	// who: for a turn's start and end, the session's creator, agent and
	// project, which its work is counted under (work.go).
	who *workWho
	// workTick: a quarter in which the sessions with a turn in progress are
	// marked at work (Sessions.CountWork).
	workTick int64
	// merge: projects merged into another (工单 #298), kept and their work
	// counts folded, in order with the turns counted around it.
	merge *projectMerge
}

type idemKey struct{ clientID, key, sessionID string }

type turnRec struct {
	sessionID string
	turn      uint32
	commit    string
}

// writer persists events and session rows in batched transactions (one
// fsync per batch instead of per event) and hands each event to deliver
// only after it is committed, so subscribers never see an event that a
// crash could lose. A batch the store refuses is written again a few
// times (writeRetries): a passing failure loses nothing and shows nothing
// early. One it keeps refusing is delivered all the same, so that whoever
// waits for a turn's end is not left waiting; its events are then missing
// from the store.
type writer struct {
	// write stores a batch (Store.WriteBatch, whose statements can be run
	// again).
	write   func([]writeOp) error
	ch      chan writeOp
	deliver func(*live, *sessionv1.SessionEvent)
	done    chan struct{}
	log     *slog.Logger
	// stored is told of each session row committed.
	stored func(id string)

	// closeMu orders put against close: writes after close (from session
	// goroutines still finishing at shutdown) are dropped, not a panic.
	closeMu sync.RWMutex
	closed  bool
}

var errWriterClosed = errors.New("the session store is closed")

var (
	mBatch     = metrics.Default.Histogram("aide_machine_write_batch_seconds")
	mBatchOps  = metrics.Default.Counter("aide_machine_write_ops_total")
	mBatches   = metrics.Default.Counter("aide_machine_write_batches_total")
	mWriteWait = metrics.Default.Histogram("aide_machine_write_enqueue_seconds")
	// begin covers waiting for the writer connection; commit is the WAL
	// append (plus any automatic checkpoint).
	mBatchBegin  = metrics.Default.Histogram("aide_machine_write_begin_seconds")
	mBatchCommit = metrics.Default.Histogram("aide_machine_write_commit_seconds")
)

const maxBatch = 2048

// writeRetries: how long the writer waits before each new try of a batch
// the store refused.
var writeRetries = []time.Duration{100 * time.Millisecond, 400 * time.Millisecond, 1600 * time.Millisecond}

var mBatchRetries = metrics.Default.Counter("aide_machine_write_retries_total")

func newWriter(st *Store, log *slog.Logger, deliver func(*live, *sessionv1.SessionEvent), stored func(id string)) *writer {
	w := &writer{write: st.WriteBatch, ch: make(chan writeOp, 8192), deliver: deliver, stored: stored, done: make(chan struct{}), log: log}
	go w.run()
	return w
}

func (w *writer) put(op writeOp) {
	w.closeMu.RLock()
	defer w.closeMu.RUnlock()
	if w.closed {
		if op.done != nil {
			op.done <- errWriterClosed
		}
		return
	}
	select {
	case w.ch <- op:
	default:
		start := time.Now()
		w.ch <- op // backpressure: the writer is behind
		mWriteWait.Since(start)
	}
}

// sync enqueues op and waits until it, and everything queued before it, is
// committed: many concurrent callers share one transaction.
func (w *writer) sync(op writeOp) error {
	op.done = make(chan error, 1)
	w.put(op)
	return <-op.done
}

func (w *writer) close() {
	w.closeMu.Lock()
	w.closed = true
	close(w.ch)
	w.closeMu.Unlock()
	<-w.done
}

func (w *writer) run() {
	defer close(w.done)
	batch := make([]writeOp, 0, maxBatch)
	for op := range w.ch {
		batch = append(batch[:0], op)
	drain:
		for len(batch) < maxBatch {
			select {
			case op, ok := <-w.ch:
				if !ok {
					break drain
				}
				batch = append(batch, op)
			default:
				break drain
			}
		}
		var err error
		if stores(batch) {
			start := time.Now()
			err = w.write(batch)
			for _, wait := range writeRetries {
				if err == nil {
					break
				}
				w.log.Warn("persist batch, trying again", "ops", len(batch), "in", wait, "err", err)
				mBatchRetries.Inc()
				time.Sleep(wait)
				err = w.write(batch)
			}
			if err != nil {
				w.log.Error("persist batch: its events are not stored", "ops", len(batch), "err", err)
			}
			mBatch.Since(start)
			mBatches.Inc()
			mBatchOps.Add(int64(len(batch)))
		}
		for _, op := range batch {
			if op.ev != nil {
				w.deliver(op.l, op.ev)
			}
			if op.draft != nil {
				w.deliver(op.l, op.draft)
			}
			if op.row != nil {
				w.stored(op.row.ID)
			}
			if op.done != nil {
				op.done <- err
			}
		}
		// The ops (a tool's whole output among them) go now, not when the
		// next batch writes over them (work order #40).
		clear(batch)
	}
}

// stores tells whether a batch has anything to store (not only drafts).
func stores(batch []writeOp) bool {
	for _, op := range batch {
		if op.draft == nil {
			return true
		}
	}
	return false
}

// snapshotRow copies a session row for persistence (caller holds l.mu).
// The row is stored because it changed, so it is stamped updated now.
func snapshotRow(r *sessionRow) *sessionRow {
	r.UpdatedAt = time.Now()
	return cloneRow(r)
}

// cloneRow copies a session row (and nested proto fields) without mutating UpdatedAt.
func cloneRow(r *sessionRow) *sessionRow {
	c := *r
	if r.Progress != nil {
		c.Progress = proto.Clone(r.Progress).(*sessionv1.SessionProgress)
	}
	if r.Seen != nil {
		c.Seen = proto.Clone(r.Seen).(*sessionv1.SessionSeen)
	}
	return &c
}
