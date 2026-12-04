package machine

import (
	"context"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
)

// slowSendCtx is the fake agent whose Send takes a while and gives up when
// its context ends, as Codex's turn/start does; sending says when one is
// under way.
type slowSendCtx struct {
	fake.Provider
	sending chan struct{}
}

type slowSendCtxSession struct {
	provider.Session
	sending chan struct{}
}

func (p slowSendCtx) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	s, err := p.Provider.Start(ctx, spec)
	if err != nil {
		return nil, err
	}
	return slowSendCtxSession{s, p.sending}, nil
}

func (s slowSendCtxSession) Send(ctx context.Context, in provider.Input) error {
	select {
	case s.sending <- struct{}{}:
	default:
	}
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-time.After(300 * time.Millisecond):
	}
	return s.Session.Send(ctx, in)
}

// A caller that goes away while its message is handed to the agent does
// not crash the turn the message started: the session keeps it going
// (工单 #239 S-06).
func TestS06CallerGoneDuringSendKeepsTheTurn(t *testing.T) {
	p := slowSendCtx{sending: make(chan struct{}, 1)}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"slow": p})
	id := h.startAgent("slow", "say one")
	h.wait(id, idle)
	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		<-p.sending
		cancel() // the caller's connection drops
	}()
	h.mark[id] = len(h.events(id))
	h.s.Send(ctx, h.p, id, "say two", nil)
	sess := h.wait(id, idle)
	if tc := h.lastTurn(id); tc.IsError || tc.Result != "two" || sess.Progress.LastFailure != nil {
		t.Fatalf("turn %v\n%s", tc, h.dump(id))
	}
}
