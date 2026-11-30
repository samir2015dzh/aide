package e2e

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// TestAntigravityCheckSteady (工单 #201): Antigravity's ACP server answers
// its check late now and then (a cold start of 15–20 s on a busy machine).
// One check with no answer does not show it unavailable, nor keep work from
// it: it shows as before, with that check's failure (why, when, how many in
// a row); a few in a row show "no answer". Stopped (it ends before
// answering, saying why), it shows so at once; back, at once. Each change
// is in the machine's log with why, so what the screen said and the log
// agree.
func TestAntigravityCheckSteady(t *testing.T) {
	unixOnly(t, "its stand-in's start is scripted with a file")
	if testing.Short() {
		t.Skip("e2e")
	}
	gemini := t.TempDir()
	os.Mkdir(filepath.Join(gemini, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(gemini, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	start := filepath.Join(t.TempDir(), "start")
	w := newOwnerMac(t, []string{"GEMINI_HOME=" + gemini, "AIDE_ANTIGRAVITY_BIN=" + filepath.Join(binaries(t), "fakeacp"),
		"FAKE_ACP_STATE=" + t.TempDir(), "FAKE_ACP_RESUME=resume", "FAKE_ACP_START=" + start,
		"AIDE_ACP_CHECK_TIMEOUT=2s"}, // the check's bound, scaled down: a start of 5 s is past it
		&localv1.GrantSpec{Agents: []string{"antigravity"}})
	ctx := context.Background()
	status := func() *machinev1.AgentStatus {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(res.Machines) == 0 {
			return nil
		}
		for _, a := range res.Machines[0].Status.GetAgents() {
			if a.Name == "antigravity" {
				return a
			}
		}
		return nil
	}
	// check asks for a check on purpose (the owner's Check Again) and waits
	// for the status it ends with. One asked while the last is still
	// reading the agent's release channel joins it: asked again, as the
	// owner would.
	check := func(what string, ok func(a *machinev1.AgentStatus) bool) *machinev1.AgentStatus {
		t.Helper()
		before := status().GetCheckedAt().AsTime()
		var asked time.Time
		var a *machinev1.AgentStatus
		eventually(t, 90*time.Second, what, func() bool {
			a = status()
			if a != nil && !a.Checking && a.GetCheckedAt().AsTime().After(before) {
				return ok(a)
			}
			if time.Since(asked) > 3*time.Second {
				asked = time.Now()
				if _, err := w.app.client.CheckAgents(ctx, &localv1.CheckAgentsRequest{OnPurpose: true}); err != nil {
					t.Fatal(err)
				}
			}
			return false
		})
		return a
	}
	eventually(t, 30*time.Second, "antigravity checked", func() bool { a := status(); return a != nil && a.Available })
	time.Sleep(1100 * time.Millisecond) // checkedAt has whole seconds: the next check's is later

	// Late, twice: held, with why and when, and work still goes to it.
	os.WriteFile(start, []byte("sleep 5s"), 0o600)
	for i := uint32(1); i <= 2; i++ {
		a := check("a held check", func(a *machinev1.AgentStatus) bool { return a.LastFailure.GetInARow() == i })
		if !a.Available || !a.LastFailure.Held || !strings.Contains(a.LastFailure.Reason, "no answer to ACP's handshake within 2s") || a.LastFailure.At == nil {
			t.Fatalf("one check with no answer (%d): %+v", i, a)
		}
		time.Sleep(1100 * time.Millisecond)
	}
	if s, r := w.startSession(time.Minute, "--agent", "antigravity", "--wait", "--prompt", "say still-works"); r.code != 0 || s.Status != "idle" {
		t.Fatalf("a session while a failed check is held: %+v", r)
	}
	// The third in a row: no answer (not "can't run"), and why.
	a := check("no answer three times", func(a *machinev1.AgentStatus) bool { return !a.Available })
	if a.Problem != machinev1.AgentProblem_AGENT_PROBLEM_TIMED_OUT || a.LastFailure.GetInARow() != 3 || a.LastFailure.Held {
		t.Fatalf("no answer three times in a row: %+v", a)
	}
	if out := w.owner.output(); !strings.Contains(out, "agent check failed; still shown as it was") || !strings.Contains(out, "agent status changed") {
		t.Fatalf("the log does not say what the screen did:\n%s", out)
	}

	// It answers: at once.
	os.Remove(start)
	time.Sleep(1100 * time.Millisecond)
	if a := check("answering again", func(a *machinev1.AgentStatus) bool { return a.Available }); a.LastFailure != nil {
		t.Fatalf("answered again: %+v", a)
	}

	// Stopped: it ends before answering, saying why — shown at once, with why and when, and logged.
	os.WriteFile(start, []byte("fail the ACP server was stopped"), 0o600)
	time.Sleep(1100 * time.Millisecond)
	a = check("stopped", func(a *machinev1.AgentStatus) bool { return !a.Available })
	if a.Problem != machinev1.AgentProblem_AGENT_PROBLEM_FAILED || a.LastFailure.GetInARow() != 1 || !strings.Contains(a.LastFailure.GetReason(), "the ACP server was stopped") {
		t.Fatalf("stopped: %+v", a)
	}
	at := a.LastFailure.At.AsTime()
	if time.Since(at) > time.Minute {
		t.Fatalf("its failure's time: %v", at)
	}
	eventually(t, 10*time.Second, "the stop in the log", func() bool {
		for _, l := range strings.Split(w.owner.output(), "\n") {
			if strings.Contains(l, "agent status changed") && strings.Contains(l, "available=false") && strings.Contains(l, "the ACP server was stopped") {
				return true
			}
		}
		return false
	})
	// Started again: back at once, and logged.
	os.Remove(start)
	time.Sleep(1100 * time.Millisecond)
	check("started again", func(a *machinev1.AgentStatus) bool { return a.Available && a.LastFailure == nil })
	eventually(t, 10*time.Second, "the recovery in the log", func() bool {
		for _, l := range strings.Split(w.owner.output(), "\n") {
			if strings.Contains(l, "agent status changed") && strings.Contains(l, "available=true") && strings.Contains(l, "was=failed") {
				return true
			}
		}
		return false
	})
}
