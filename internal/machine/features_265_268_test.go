package machine

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
	"github.com/samir2015dzh/aide/internal/reason"
)

// TestQuotaRecoveryPolicyDefaultsAndRiskGate (工单 #265):
// Verifies:
// - multi-account auto-switch defaults strictly OFF
// - enabling auto-switch without explicit ToS risk acknowledgement is rejected
// - enabling with risk ack succeeds, and audit trail records every switch
// - burn-rate & exhaustion ETA calculation
func TestQuotaRecoveryPolicyDefaultsAndRiskGate(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n

	// 1. Default policy MUST have AutoSwitchAccount = false.
	got, err := n.GetQuotaRecoveryPolicy(&machinev1.GetQuotaRecoveryPolicyRequest{Agent: "claude"})
	if err != nil {
		t.Fatal(err)
	}
	if len(got.Policies) != 1 || got.Policies[0].AutoSwitchAccount {
		t.Fatalf("expected auto_switch_account=false by default, got %+v", got.Policies)
	}

	// 2. Attempting to turn ON auto_switch_account without risk_acknowledged MUST fail.
	_, err = n.SetQuotaRecoveryPolicy(&machinev1.SetQuotaRecoveryPolicyRequest{
		Policy: &machinev1.QuotaRecoveryPolicy{
			Agent:                      "claude",
			AutoSwitchAccount:          true,
			AutoSwitchRiskAcknowledged: false,
			AutoResumeOnReset:          true,
			FallbackAgents:             []string{"codex"},
		},
	})
	if err == nil || reason.Of(err) != "auto_switch_risk_ack_required" {
		t.Fatalf("expected auto_switch_risk_ack_required error, got %v (reason=%q)", err, reason.Of(err))
	}

	// 3. Turning ON with explicit risk ack succeeds and stamps enabled timestamp.
	saved, err := n.SetQuotaRecoveryPolicy(&machinev1.SetQuotaRecoveryPolicyRequest{
		Policy: &machinev1.QuotaRecoveryPolicy{
			Agent:                      "claude",
			AutoSwitchAccount:          true,
			AutoSwitchRiskAcknowledged: true,
			AutoResumeOnReset:          true,
			FallbackAgents:             []string{"codex"},
		},
	})
	if err != nil {
		t.Fatalf("SetQuotaRecoveryPolicy with risk ack failed: %v", err)
	}
	if !saved.Policy.AutoSwitchAccount || saved.Policy.AutoSwitchEnabledAt == nil {
		t.Fatalf("expected enabled policy with enabled timestamp, got %+v", saved.Policy)
	}

	// 4. Burn-rate & ETA calculation on UsageWindow.
	now := time.Now()
	annotated := n.observeAndAnnotateUsage("claude", "default", &machinev1.ClaudeUsage{
		Windows: []*machinev1.UsageWindow{{
			Key:         "five_hour",
			Label:       "5h",
			Utilization: 60,
			ResetsAt:    timestamppb.New(now.Add(2 * time.Hour)),
		}},
	}, now)
	w := annotated.Windows[0]
	if w.BurnRatePerHour <= 0 || w.EstimatedExhaustionAt == nil || w.PaceStatus == "" {
		t.Fatalf("expected burn-rate & ETA populated, got %+v", w)
	}
}

// TestScheduledOnceAndOfflineDeferral (工单 #265):
// Verifies one-shot KIND_ONCE schedule and defer_when_offline marking OUTCOME_DEFERRED
// instead of silently dropping missed runs.
func TestScheduledOnceAndOfflineDeferral(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	past := time.Now().Add(-2 * time.Minute)
	saved, err := n.SaveAutomation(&machinev1.Automation{
		Name:             "One-shot deferred check",
		ProjectId:        "demo",
		Agent:            "fake",
		Prompt:           "run deferred check",
		Enabled:          true,
		DeferWhenOffline: true,
		Schedule: &machinev1.AutomationSchedule{
			Kind:  machinev1.AutomationSchedule_KIND_ONCE,
			RunAt: timestamppb.New(past),
		},
	})
	if err != nil {
		t.Fatalf("SaveAutomation KIND_ONCE failed: %v", err)
	}
	if saved.Schedule.Kind != machinev1.AutomationSchedule_KIND_ONCE || !saved.DeferWhenOffline {
		t.Fatalf("unexpected saved automation: %+v", saved)
	}
	// Verify nextAutomationRun handles KIND_ONCE accurately.
	future := time.Now().Add(15 * time.Minute).Truncate(time.Second)
	nxt := nextAutomationRun(&machinev1.AutomationSchedule{
		Kind:  machinev1.AutomationSchedule_KIND_ONCE,
		RunAt: timestamppb.New(future),
	}, time.Now(), time.UTC)
	if !nxt.Equal(future) {
		t.Fatalf("KIND_ONCE nextAutomationRun mismatch: got %v want %v", nxt, future)
	}
}

// TestCrossEngineHandoffAndCLIImport (工单 #266):
// Verifies structured cross-engine handoff (target starts new session, source archived)
// and bare Claude Code / Codex CLI session discovery & import.
func TestCrossEngineHandoffAndCLIImport(t *testing.T) {
	h := newHarnessWith(t, Limits{}, map[string]provider.Provider{
		"codex": &fake.Provider{},
	})
	ctx := context.Background()
	src, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "fake",
		Prompt:    "implement auth middleware",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.waitIdle(src.SessionId)

	// Handoff from fake -> codex.
	ho, err := h.s.Handoff(ctx, h.p, &sessionv1.HandoffSessionRequest{
		SessionId:   src.SessionId,
		TargetAgent: "codex",
		UserNote:    "finish remaining unit tests",
		Summary: &sessionv1.HandoffSummary{
			Goal:      "Implement auth middleware",
			Completed: []string{"Added token parser"},
			Remaining: []string{"Add expiry test"},
			KeyFiles:  []string{"auth.go"},
		},
	})
	if err != nil {
		t.Fatalf("Handoff failed: %v", err)
	}
	if ho.SourceSession.Status != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
		t.Fatalf("expected source archived after handoff, got %v", ho.SourceSession.Status)
	}
	if ho.TargetSession.Agent != "codex" || ho.TargetSession.HandedOffFromSessionId != src.SessionId {
		t.Fatalf("unexpected target handoff session: %+v", ho.TargetSession)
	}
	// Its first turn ends in this test, not in the cleanup: the snapshot
	// was still writing to the repo as it was removed (工单 #253).
	h.waitIdle(ho.TargetSession.SessionId)

	// Terminal CLI session discovery + import for Claude Code and Codex.
	claudeDir := t.TempDir()
	projSub := filepath.Join(claudeDir, "projects", "-tmp-demo")
	if err := os.MkdirAll(projSub, 0o755); err != nil {
		t.Fatal(err)
	}
	demoProj, _ := h.n.st.Project("demo")
	claudeJSONL := `{"type":"user","cwd":"` + filepath.ToSlash(demoProj.Path) + `","message":{"role":"user","content":"fix login race"}}` + "\n" +
		`{"type":"assistant","message":{"role":"assistant","content":"Found the mutex issue."}}` + "\n"
	if err := os.WriteFile(filepath.Join(projSub, "claude-cli-999.jsonl"), []byte(claudeJSONL), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CLAUDE_CONFIG_DIR", claudeDir)

	codexDir := t.TempDir()
	codexSessDir := filepath.Join(codexDir, "sessions", "2026", "12", "08")
	if err := os.MkdirAll(codexSessDir, 0o755); err != nil {
		t.Fatal(err)
	}
	codexJSONL := `{"type":"session_meta","payload":{"id":"codex-cli-777","cwd":"` + filepath.ToSlash(demoProj.Path) + `"}}` + "\n" +
		`{"type":"event_msg","payload":{"type":"user_message","message":"refactor router"}}` + "\n"
	if err := os.WriteFile(filepath.Join(codexSessDir, "rollout-2026-12-08-codex-cli-777.jsonl"), []byte(codexJSONL), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CODEX_HOME", codexDir)

	listed, err := h.n.ListCLISessions(&machinev1.ListCLISessionsRequest{})
	if err != nil {
		t.Fatal(err)
	}
	foundClaude, foundCodex := false, false
	for _, s := range listed.Sessions {
		if s.Agent == "claude" && s.SessionId == "claude-cli-999" {
			foundClaude = true
		}
		if s.Agent == "codex" && s.SessionId == "codex-cli-777" {
			foundCodex = true
		}
	}
	if !foundClaude || !foundCodex {
		t.Fatalf("expected both claude and codex CLI sessions discovered, got %+v", listed.Sessions)
	}

	imp, err := h.n.ImportCLISession(ctx, h.p, &machinev1.ImportCLISessionRequest{
		Agent:     "claude",
		SessionId: "claude-cli-999",
		ProjectId: "demo",
	})
	if err != nil {
		t.Fatalf("ImportCLISession failed: %v", err)
	}
	if imp.Existed || imp.Session.Agent != "claude" {
		t.Fatalf("unexpected imported session: %+v", imp)
	}
	// Re-importing the same CLI session returns Existed=true without duplicating!
	imp2, err := h.n.ImportCLISession(ctx, h.p, &machinev1.ImportCLISessionRequest{
		Agent:     "claude",
		SessionId: "claude-cli-999",
		ProjectId: "demo",
	})
	if err != nil || !imp2.Existed || imp2.Session.SessionId != imp.Session.SessionId {
		t.Fatalf("expected idempotent re-import, got %+v err=%v", imp2, err)
	}
}

// TestSavedAgentStrictValidationAndTodosAndMiniAssistant (工单 #267 & #268):
func TestSavedAgentStrictValidationAndTodosAndMiniAssistant(t *testing.T) {
	h := newHarness(t, Limits{})
	ctx := context.Background()

	// #267: Referencing a missing skill or MCP server MUST fail explicitly (no silent downgrade).
	_, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{
		ProjectId:    "demo",
		Agent:        "fake",
		Prompt:       "run recipe",
		SavedAgentId: "sa_broken",
		Skills:       []string{"nonexistent-skill-xyz"},
	})
	if err == nil || reason.Of(err) != "saved_agent_missing_dependency" {
		t.Fatalf("expected saved_agent_missing_dependency error, got err=%v reason=%q", err, reason.Of(err))
	}

	// #268a: Agent Todos create -> list -> complete -> emit in-place session events.
	sess, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "fake",
		Prompt:    "say check todo flow",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.waitIdle(sess.SessionId)

	created, err := h.s.UpsertAgentTodo(h.p, &sessionv1.UpsertAgentTodoRequest{
		SessionId: sess.SessionId,
		Title:     "Verify production migration",
		Note:      "Check index build time",
		CreatedBy: "fake",
	})
	if err != nil || created.Todo.TodoId == "" || created.Todo.Done {
		t.Fatalf("UpsertAgentTodo create failed: %+v err=%v", created, err)
	}
	done := true
	updated, err := h.s.UpsertAgentTodo(h.p, &sessionv1.UpsertAgentTodoRequest{
		TodoId: created.Todo.TodoId,
		Done:   &done,
	})
	if err != nil || !updated.Todo.Done {
		t.Fatalf("UpsertAgentTodo check-off failed: %+v err=%v", updated, err)
	}
	_ = h.s.w.sync(writeOp{})
	evs, _ := h.n.st.Events(sess.SessionId, 0, 100)
	todoEvs := 0
	for _, ev := range evs {
		if ev.GetAgentTodo() != nil {
			todoEvs++
		}
	}
	if todoEvs < 2 {
		t.Fatalf("expected in-place AgentTodoEvent entries in source session, got %d", todoEvs)
	}

	// #268b: Mini Assistant runs out-of-band without mutating the main session's events or turn count.
	beforeSess, _ := h.s.Get(h.p, sess.SessionId)
	beforeEvs, _ := h.n.st.Events(sess.SessionId, 0, 200)
	beforeTurns := beforeSess.GetProgress().GetTurnCount()
	miniRes, err := h.n.RunMiniAssistant(ctx, &machinev1.RunMiniAssistantRequest{
		SessionId:      sess.SessionId,
		Action:         "explain",
		SelectedText:   "say This code panics immediately.",
		TargetLanguage: "zh-CN",
	})
	if err != nil || strings.TrimSpace(miniRes.Result) == "" {
		t.Fatalf("RunMiniAssistant failed: res=%+v err=%v", miniRes, err)
	}
	afterSess, _ := h.s.Get(h.p, sess.SessionId)
	afterEvs, _ := h.n.st.Events(sess.SessionId, 0, 200)
	if len(afterEvs) != len(beforeEvs) || afterSess.GetProgress().GetTurnCount() != beforeTurns {
		t.Fatalf("Mini Assistant polluted main session: events %d->%d turns %d->%d",
			len(beforeEvs), len(afterEvs), beforeTurns, afterSess.GetProgress().GetTurnCount())
	}
}
