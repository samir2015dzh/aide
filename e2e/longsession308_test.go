//go:build unix

package e2e

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// segment is how many events the apps ask for at a time (eventSegment in the
// desktop's session/segments.ts and in Android's SessionFeed.kt).
const segment = 200

// TestLongSessionSegments opens a conversation of a few thousand events as
// the apps do (工单 #308), from a phone 150 ms away from the relay: the last
// segment first, the earlier ones page by page, and, through a network that
// goes away three times while the agent writes, only what was missed. Every
// event comes once and in order. It logs what the first screen costs, whole
// (as it was read before) and by segment.
func TestLongSessionSegments(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	const oneWay = 150 * time.Millisecond
	w := newFarOwnerMac(t, oneWay, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	turn := func(n int) string {
		var b strings.Builder
		for i := range 150 {
			fmt.Fprintf(&b, "say turn %d, step %d: looking at the next part of the change, which is long enough to read like a real reply\n", n, i)
			fmt.Fprintf(&b, "shell go test ./internal/part%d\n", i)
		}
		return b.String()
	}
	ctx := context.Background()
	app := w.app.client
	st, err := app.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	started, err := app.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId, Session: &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "claude", Prompt: turn(0)}})
	if err != nil {
		t.Fatal(err)
	}
	id := started.Session.SessionId
	turns := func(n uint32) func() bool {
		return func() bool {
			res, err := app.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			return slices.ContainsFunc(res.Sessions, func(x *sessionv1.Session) bool {
				return x.SessionId == id && x.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && x.Progress.GetTurnCount() >= n
			})
		}
	}
	for n := 1; n < 8; n++ {
		eventually(t, time.Minute, "a turn done", turns(uint32(n)))
		if _, err := app.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: turn(n)}); err != nil {
			t.Fatal(err)
		}
	}
	eventually(t, time.Minute, "the turns done", turns(8))

	network, phoneRelay := newCutProxy(t, strings.TrimPrefix(st.RelayUrl, "http://"), 4*oneWay)
	m := joinMobile(t, w, "http://"+phoneRelay, t.TempDir())
	scr := watchScreenOf(ctx, t, m.client)
	lastSeq := func() uint64 {
		scr.mu.Lock()
		defer scr.mu.Unlock()
		return scr.sessions[id].GetProgress().GetLastEventSeq()
	}
	eventually(t, time.Minute, "the session on the phone", func() bool { return lastSeq() > 3000 })
	last := lastSeq()
	time.Sleep(time.Second) // what the world still sends is not counted below

	follow := func(ctx context.Context, after uint64, each func(*sessionv1.SessionEvent) bool) error {
		sctx, stop := context.WithCancel(ctx)
		defer stop()
		stream, err := m.client.StreamSessionEvents(sctx, &localv1.StreamSessionEventsRequest{SessionId: id, AfterSeq: after, Follow: true, Partial: true, View: sessionv1.EventView_EVENT_VIEW_BASIC})
		if err != nil {
			return err
		}
		defer stream.Close()
		for stream.Receive() {
			if e := stream.Msg(); e.Seq > 0 && !each(e) {
				return nil
			}
		}
		return stream.Err()
	}
	page := func(before uint64) *localv1.ListSessionEventsResponse {
		t.Helper()
		res, err := m.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: id, BeforeSeq: before, Limit: segment, View: sessionv1.EventView_EVENT_VIEW_BASIC})
		if err != nil {
			t.Fatal(err)
		}
		return res
	}

	// The whole conversation, as it was read before; the phone gets 1 Mbit/s,
	// a weak mobile network's.
	network.rate.Store(128 << 10)
	down, began := network.down.Load(), time.Now()
	n := 0
	if err := follow(ctx, 0, func(e *sessionv1.SessionEvent) bool { n++; return e.Seq < last }); err != nil {
		t.Fatal(err)
	}
	wholeTook, wholeBytes := time.Since(began), network.down.Load()-down
	time.Sleep(time.Second)

	// Its last segment: the first screen.
	down, began = network.down.Load(), time.Now()
	first := page(0)
	firstTook, firstBytes := time.Since(began), network.down.Load()-down
	t.Logf("whole:         %4d events, %4d KB, %v", n, wholeBytes>>10, wholeTook.Round(time.Millisecond))
	t.Logf("first segment: %4d events, %4d KB, %v", len(first.Events), firstBytes>>10, firstTook.Round(time.Millisecond))
	if len(first.Events) != segment || !first.HasMoreBefore || first.Events[segment-1].Seq != last {
		t.Fatalf("first segment: %d events up to %d of %d, more before: %v", len(first.Events), first.Events[len(first.Events)-1].Seq, last, first.HasMoreBefore)
	}
	if firstBytes*5 > wholeBytes {
		t.Errorf("the first segment cost %d bytes of the whole's %d", firstBytes, wholeBytes)
	}

	network.rate.Store(0)

	// Scrolled up to the start: the pages join on, back to the first event.
	held := first.Events
	for more := true; more; {
		p := page(held[0].Seq)
		held, more = append(p.Events, held...), p.HasMoreBefore
	}

	// The agent writes on while the network goes away and comes back.
	var b strings.Builder
	for i := range 60 {
		fmt.Fprintf(&b, "say more %d\nsleep 200ms\n", i)
	}
	if _, err := app.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: b.String()}); err != nil {
		t.Fatal(err)
	}
	cuts := 0
	deadline := time.Now().Add(2 * time.Minute)
	for done := false; !done; {
		if time.Now().After(deadline) {
			t.Fatalf("the turn's end did not come; at %d", held[len(held)-1].Seq)
		}
		sctx, broke := context.WithCancel(ctx)
		got := 0
		follow(sctx, held[len(held)-1].Seq, func(e *sessionv1.SessionEvent) bool {
			held = append(held, e)
			if got++; got == 8 && cuts < 3 {
				cuts++
				network.setCut(true)
				go func() {
					time.Sleep(2 * time.Second)
					network.setCut(false)
					m.do("network")
					broke()
				}()
			}
			done = e.GetTurnCompleted() != nil
			return !done
		})
		broke()
		time.Sleep(100 * time.Millisecond)
	}
	if cuts != 3 {
		t.Errorf("the network was cut %d times, want 3", cuts)
	}
	for i, e := range held {
		if e.Seq != uint64(i+1) {
			t.Fatalf("event %d has seq %d: one was lost, doubled or out of order", i+1, e.Seq)
		}
	}
	t.Logf("%d events, each once and in order, after %d cuts", len(held), cuts)
}
