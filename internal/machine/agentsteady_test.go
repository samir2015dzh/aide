package machine

import (
	"bytes"
	"context"
	"log/slog"
	"strings"
	"sync"
	"testing"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// scripted is a coding agent whose checks find what next says.
type scripted struct {
	mu   sync.Mutex
	next provider.Info
}

func (p *scripted) Name() string { return "antigravity" }

func (p *scripted) Discover(context.Context) provider.Info {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.next
}

func (p *scripted) set(i provider.Info) {
	p.mu.Lock()
	p.next = i
	p.mu.Unlock()
}

func (p *scripted) Start(context.Context, provider.StartSpec) (provider.Session, error) {
	panic("not started in these tests")
}

type syncBuf struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (w *syncBuf) Write(p []byte) (int, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	return w.b.Write(p)
}

func (w *syncBuf) take() string {
	w.mu.Lock()
	defer w.mu.Unlock()
	s := w.b.String()
	w.b.Reset()
	return s
}

// One check with no answer does not show an agent that worked as not
// answering, nor refuse its sessions (工单 #201): a few in a row do, each
// logged with why, and the status says what it rests on (why, when, how
// many in a row). A check that ends with evidence (the agent ended before
// answering, saying why) shows at once; an answer shows at once, and the
// count starts again.
func TestOneCheckAloneDoesNotDecide(t *testing.T) {
	p := &scripted{}
	ok := provider.Info{Name: "antigravity", Available: true, Version: "1.2.3", LoginUnconfirmed: true}
	silent := provider.Info{Name: "antigravity", Problem: provider.ProblemTimedOut, Detail: "no answer to ACP's handshake within 45s"}
	p.set(ok)
	logs := &syncBuf{}
	n, err := Open(Config{DataDir: t.TempDir(), Providers: map[string]provider.Provider{"antigravity": p},
		Logger: slog.New(slog.NewTextHandler(logs, nil))})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { n.Close() })
	check := func() *machinev1.AgentStatus {
		t.Helper()
		<-n.CheckAgents(true, 0)
		return agent(n.Status(), "antigravity")
	}
	if a := check(); !a.Available || a.LastFailure != nil {
		t.Fatalf("first check: %+v", a)
	}
	logs.take()

	p.set(silent)
	for i := 1; i < failsToShow; i++ {
		a := check()
		if !a.Available || a.Version != "1.2.3" {
			t.Fatalf("no answer %d time(s) shows it unavailable: %+v", i, a)
		}
		f := a.LastFailure
		if f == nil || !f.Held || f.InARow != uint32(i) || f.Reason != silent.Detail || f.At == nil || f.Problem != machinev1.AgentProblem_AGENT_PROBLEM_TIMED_OUT {
			t.Fatalf("held failure %d: %+v", i, f)
		}
		if got := n.providerInfo("antigravity"); !got.Available {
			t.Fatalf("a session refused on a held failure: %+v", got)
		}
		if l := logs.take(); !strings.Contains(l, "agent check failed; still shown as it was") || !strings.Contains(l, "failed_in_a_row="+string(rune('0'+i))) {
			t.Fatalf("held failure %d not logged:\n%s", i, l)
		}
	}
	a := check()
	if a.Available || a.Problem != machinev1.AgentProblem_AGENT_PROBLEM_TIMED_OUT || a.LastFailure == nil || a.LastFailure.Held || a.LastFailure.InARow != failsToShow {
		t.Fatalf("no answer %d times in a row: %+v", failsToShow, a)
	}
	if l := logs.take(); !strings.Contains(l, "agent status changed") || !strings.Contains(l, "available=false") || !strings.Contains(l, "no answer to ACP") {
		t.Fatalf("the change not logged with why:\n%s", l)
	}

	// It answers: shown at once, and logged.
	p.set(ok)
	if a := check(); !a.Available || a.LastFailure != nil {
		t.Fatalf("answered again: %+v", a)
	}
	if l := logs.take(); !strings.Contains(l, "agent status changed") || !strings.Contains(l, "available=true") || !strings.Contains(l, "was=timed_out") {
		t.Fatalf("the recovery not logged:\n%s", l)
	}

	// One with no answer, then one that answers: nothing changed.
	p.set(silent)
	check()
	p.set(ok)
	if a := check(); !a.Available || a.LastFailure != nil {
		t.Fatalf("after one held failure: %+v", a)
	}
	if l := logs.take(); strings.Contains(l, "agent status changed") || !strings.Contains(l, "agent answered its check again") {
		t.Fatalf("a held failure and an answer:\n%s", l)
	}

	// Evidence shows at once: it ended before answering, saying why.
	p.set(provider.Info{Name: "antigravity", Problem: provider.ProblemFailed, Detail: "initialize: it ended before answering (exit status 1); it printed: cannot open its database"})
	a = check()
	if a.Available || a.LastFailure == nil || a.LastFailure.Held || a.LastFailure.InARow != 1 || !strings.Contains(a.LastFailure.Reason, "cannot open its database") {
		t.Fatalf("a failure with evidence: %+v", a)
	}
	if l := logs.take(); !strings.Contains(l, "agent status changed") || !strings.Contains(l, "because=evidence") {
		t.Fatalf("the change not logged:\n%s", l)
	}
}
