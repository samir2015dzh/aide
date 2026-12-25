package e2e

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestQuotaResetShown (工单 #293) is a session that stops on its agent's
// quota, as the owner's phone reads it from a real machine (the Android
// app's core, protojson): its failure carries when the quota is back, an
// exact time when the agent said it (the scripted agent's `quota 2h`) and
// an estimate, marked as one, when it did not; the session carries when
// the machine resumes it by itself, with the owner's policy on, and none
// with it off, the machine's agent saying which; a message drops the
// resume. A turn waiting to retry after a rate limit says when it retries
// (#4). What the phone read is recorded for the app's QuotaResetUiTest
// (AIDE_ANDROID_QUOTA_RECORD names the file;
// apps/android/app/src/test/resources/quota293-recorded.json holds one).
func TestQuotaResetShown(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{}, "--retry-delay", "10m")
	ctx := context.Background()
	phone, st := newPhone(t, w)
	machineID := st.LocalMachineId

	start := func(title, prompt string) string {
		t.Helper()
		var id string
		eventually(t, time.Minute, "a session started from the phone: "+title, func() bool {
			r, err := phone.StartSession(ctx, &localv1.StartSessionRequest{MachineId: machineID,
				Session: &sessionv1.StartSessionRequest{IdempotencyKey: title, ProjectId: "demo", Agent: "claude", Title: title, Prompt: prompt}})
			id = r.GetSession().GetSessionId()
			return err == nil && id != ""
		})
		return id
	}
	listed := func(id, what string, cond func(*sessionv1.Session) bool) *sessionv1.Session {
		t.Helper()
		var s *sessionv1.Session
		eventually(t, time.Minute, what, func() bool {
			list, err := phone.ListSessions(ctx, &localv1.ListSessionsRequest{})
			if err != nil {
				return false
			}
			i := slices.IndexFunc(list.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id })
			if i < 0 || !cond(list.Sessions[i]) {
				return false
			}
			s = list.Sessions[i]
			return true
		})
		return s
	}
	events := func(id string) []*sessionv1.SessionEvent {
		t.Helper()
		stream, err := phone.StreamSessionEvents(ctx, &localv1.StreamSessionEventsRequest{SessionId: id, View: sessionv1.EventView_EVENT_VIEW_BASIC})
		if err != nil {
			t.Fatal(err)
		}
		var out []*sessionv1.SessionEvent
		for stream.Receive() {
			out = append(out, stream.Msg())
		}
		if err := stream.Err(); err != nil {
			t.Fatal(err)
		}
		return out
	}
	// failedEvents are a session's events once its turn's failure, with its
	// reset, is among them: the list can say so a moment before.
	failedEvents := func(id string, f *sessionv1.Failure) []*sessionv1.SessionEvent {
		t.Helper()
		var out []*sessionv1.SessionEvent
		eventually(t, 30*time.Second, "the turn's failure with its reset", func() bool {
			out = events(id)
			return slices.ContainsFunc(out, func(e *sessionv1.SessionEvent) bool {
				return e.GetTurnCompleted().GetFailure().GetResetsAt().AsTime().Equal(f.ResetsAt.AsTime())
			})
		})
		return out
	}
	agent := func(what string, cond func(*machinev1.AgentStatus) bool) *localv1.Machine {
		t.Helper()
		var m *localv1.Machine
		eventually(t, time.Minute, what, func() bool {
			res, err := phone.ListMachines(ctx, &localv1.ListMachinesRequest{})
			if err != nil {
				return false
			}
			for _, x := range res.Machines {
				for _, a := range x.GetStatus().GetAgents() {
					if x.MachineId == machineID && a.Name == "claude" && cond(a) {
						m = x
						return true
					}
				}
			}
			return false
		})
		return m
	}
	idle := func(s *sessionv1.Session) bool {
		return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetLastFailure() != nil
	}
	near := func(what string, got, want time.Time, slack time.Duration) {
		t.Helper()
		if got.Before(want.Add(-slack)) || got.After(want.Add(slack)) {
			t.Fatalf("%s: %v, want about %v", what, got, want)
		}
	}

	// The agent says when (in two hours); the owner's policy is off.
	offMachine := agent("Claude Code's auto-resume off", func(a *machinev1.AgentStatus) bool { return !a.GetQuotaRecovery().GetAutoResumeOnReset() })
	before := time.Now()
	exact := start("额度用完（确切）", "quota 2h")
	exactS := listed(exact, "the exact session failed on its quota", idle)
	f := exactS.Progress.LastFailure
	if f.Kind != sessionv1.FailureKind_FAILURE_KIND_QUOTA || f.ResetSource != sessionv1.ResetSource_RESET_SOURCE_AGENT {
		t.Fatalf("exact failure: %v", f)
	}
	near("the exact reset", f.ResetsAt.AsTime(), before.Add(2*time.Hour), time.Minute)
	if exactS.QuotaResumeAt != nil {
		t.Fatalf("a resume scheduled with the policy off: %v", exactS.QuotaResumeAt)
	}
	exactEvents := failedEvents(exact, f)

	// The owner's policy on; the agent says nothing of when: an estimate, and the resume scheduled.
	if _, err := phone.SetQuotaRecoveryPolicy(ctx, &localv1.SetQuotaRecoveryPolicyRequest{MachineId: machineID,
		Policy: &machinev1.QuotaRecoveryPolicy{Agent: "claude", AutoResumeOnReset: true}}); err != nil {
		t.Fatal(err)
	}
	onMachine := agent("Claude Code's auto-resume on", func(a *machinev1.AgentStatus) bool { return a.GetQuotaRecovery().GetAutoResumeOnReset() })
	// Turned on after it stopped (所有者 2026-12-18 裁定，工单 #293 跟进): the
	// session the quota stopped before resumes too, when the agent said.
	resumed := listed(exact, "the session stopped before the policy was on, its resume scheduled", func(s *sessionv1.Session) bool { return s.QuotaResumeAt != nil })
	near("the resume of the session stopped before", resumed.QuotaResumeAt.AsTime(), f.ResetsAt.AsTime(), time.Minute)
	before = time.Now()
	guess := start("额度用完（估算）", "fail you've hit your limit")
	guessS := listed(guess, "the estimated session failed, its resume scheduled", func(s *sessionv1.Session) bool { return idle(s) && s.QuotaResumeAt != nil })
	g := guessS.Progress.LastFailure
	if g.Kind != sessionv1.FailureKind_FAILURE_KIND_QUOTA || g.ResetSource != sessionv1.ResetSource_RESET_SOURCE_ESTIMATE {
		t.Fatalf("estimated failure: %v", g)
	}
	near("the estimated reset", g.ResetsAt.AsTime(), before.Add(15*time.Minute), time.Minute)
	near("the scheduled resume", guessS.QuotaResumeAt.AsTime(), g.ResetsAt.AsTime(), time.Minute)
	guessEvents := failedEvents(guess, g)

	// A rate limit the machine retries in ten minutes: the note says when.
	before = time.Now()
	retry := start("限流重试", "fail-times 1 Selected model is at capacity. Please try a different model.\nsay done")
	var retryEvents []*sessionv1.SessionEvent
	var note *sessionv1.Failure
	eventually(t, time.Minute, "the retry note", func() bool {
		retryEvents = events(retry)
		for _, e := range retryEvents {
			if x := e.GetError(); x != nil && strings.Contains(x.Message, "retrying in") {
				note = x.Failure
			}
		}
		return note != nil
	})
	if note.ResetSource != sessionv1.ResetSource_RESET_SOURCE_RETRY {
		t.Fatalf("retry note: %v", note)
	}
	near("the retry", note.ResetsAt.AsTime(), before.Add(10*time.Minute), time.Minute)
	retryS := listed(retry, "the retrying session", func(s *sessionv1.Session) bool { return s.Status == sessionv1.SessionStatus_SESSION_STATUS_RUNNING })

	// A message drops the scheduled resume.
	if _, err := phone.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: guess, Text: "say by hand"}); err != nil {
		t.Fatal(err)
	}
	listed(guess, "the resume dropped by a message", func(s *sessionv1.Session) bool { return s.QuotaResumeAt == nil })
	if _, err := phone.InterruptSession(ctx, &localv1.InterruptSessionRequest{SessionId: retry}); err != nil {
		t.Fatal(err)
	}

	// As the app reads them (api/Models.kt: Failure.resetsAt and resetSource, Session.quotaResumeAt, AgentStatus.quotaRecovery).
	doc := map[string]json.RawMessage{
		"exact":       appJSON(t, exactS),
		"exactEvents": appJSONs(t, exactEvents),
		"offMachine":  appJSON(t, offMachine),
		"guess":       appJSON(t, guessS),
		"guessEvents": appJSONs(t, guessEvents),
		"onMachine":   appJSON(t, onMachine),
		"retry":       appJSON(t, retryS),
		"retryEvents": appJSONs(t, retryEvents),
	}
	for key, want := range map[string]string{
		"exact":       `"resetSource":"RESET_SOURCE_AGENT"`,
		"guess":       `"resetSource":"RESET_SOURCE_ESTIMATE"`,
		"retryEvents": `"resetSource":"RESET_SOURCE_RETRY"`,
		"onMachine":   `"quotaRecovery":{"agent":"claude","autoResumeOnReset":true}`,
	} {
		if !strings.Contains(string(doc[key]), want) {
			t.Fatalf("the app reads %s in %s: %s", want, key, doc[key])
		}
	}
	if !strings.Contains(string(doc["guess"]), `"quotaResumeAt":`) || strings.Contains(string(doc["exact"]), `"quotaResumeAt":`) {
		t.Fatalf("quotaResumeAt: guess %s, exact %s", doc["guess"], doc["exact"])
	}
	if out := os.Getenv("AIDE_ANDROID_QUOTA_RECORD"); out != "" {
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
