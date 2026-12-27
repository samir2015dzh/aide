package machine

import (
	"errors"
	"io"
	"log/slog"
	"sync"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A batch the store refuses is written again: while it is refused nothing
// is delivered, and once it is stored its events are, with no error for
// whoever waited. A batch refused every time is delivered all the same,
// and its waiter gets the error.
func TestWriterTriesARefusedBatchAgain(t *testing.T) {
	saved := writeRetries
	writeRetries = []time.Duration{20 * time.Millisecond, 20 * time.Millisecond, 20 * time.Millisecond}
	t.Cleanup(func() { writeRetries = saved })

	for _, tc := range []struct {
		name     string
		refusals int // how many writes fail before one is taken
		tries    int
		stored   bool
	}{
		{"refused twice", 2, 3, true},
		{"refused every time", 100, 4, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var mu sync.Mutex
			tries, delivered := 0, 0
			earlyDelivery := false
			w := &writer{ch: make(chan writeOp, 8), done: make(chan struct{}), log: slog.New(slog.NewTextHandler(io.Discard, nil)),
				stored: func(string) {},
				deliver: func(*live, *sessionv1.SessionEvent) {
					mu.Lock()
					delivered++
					mu.Unlock()
				},
			}
			w.write = func([]writeOp) error {
				mu.Lock()
				defer mu.Unlock()
				tries++
				if delivered > 0 {
					earlyDelivery = true
				}
				if tries <= tc.refusals {
					return errors.New("disk I/O error")
				}
				return nil
			}
			go w.run()
			err := w.sync(writeOp{l: &live{}, ev: &sessionv1.SessionEvent{Seq: 1}})
			w.close()
			if tc.stored != (err == nil) {
				t.Fatalf("the waiter got %v, stored: %v", err, tc.stored)
			}
			if tries != tc.tries {
				t.Errorf("%d writes, want %d", tries, tc.tries)
			}
			if earlyDelivery {
				t.Error("an event was delivered while its batch was still being tried")
			}
			if delivered != 1 {
				t.Errorf("delivered %d times, want once", delivered)
			}
		})
	}
}

// A stream that does not follow reads the last events of a turn seen to end,
// though the store has not taken them yet, as a page of them does.
func TestStreamWaitsForWhatIsStored(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("say one")
	h.wait(id, idle)
	w := h.s.w
	if err := w.sync(writeOp{}); err != nil { // the writer is at rest: its write can be changed
		t.Fatal(err)
	}
	var stuck sync.RWMutex // held: the store takes nothing
	write := w.write
	w.write = func(ops []writeOp) error { stuck.RLock(); defer stuck.RUnlock(); return write(ops) }
	h.send(id, "sleep 300ms\nsay two")
	stuck.Lock()
	release := sync.OnceFunc(stuck.Unlock)
	defer release()
	deadline := time.Now().Add(10 * time.Second)
	for {
		s, err := h.s.Get(h.p, id)
		if err != nil {
			t.Fatal(err)
		}
		if s.Status == idle && s.Progress.GetTurnCount() == 2 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("not idle: %v", s.Status)
		}
		time.Sleep(10 * time.Millisecond)
	}
	time.AfterFunc(200*time.Millisecond, release)
	if tc := h.lastTurn(id); tc.Turn != 2 {
		t.Fatalf("turn 2 seen to end, but the last one read is %d", tc.Turn)
	}
}
