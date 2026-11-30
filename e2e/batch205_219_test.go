package e2e

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp/agyfixture"
	"github.com/samir2015dzh/aide/internal/agytools"
)

func ownerSession(w *ownerMac, sid string) *sessionv1.Session {
	res, err := w.app.client.ListSessions(context.Background(), &localv1.ListSessionsRequest{Limit: 100})
	if err != nil || res == nil {
		return nil
	}
	for _, s := range res.Sessions {
		if s.SessionId == sid {
			return s
		}
	}
	return nil
}

// TestBatch205_219_AntigravitySessionLifecycle exercises tickets #206, #208,
// #209, #210, #211, #212, #213, #214, #216, and #217 end to end across real
// aide-relay, aided, aide, and fakeacp binaries.
func TestBatch205_219_AntigravitySessionLifecycle(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	gemini := t.TempDir()
	if err := os.MkdirAll(filepath.Join(gemini, "antigravity-acp"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(gemini, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	usage := `### Session Usage\n- **Session total:** 1,200 tokens\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 88% remaining (resets Oct 09, 2026, 08:00 UTC)\n- **Claude and GPT models**\n  - **Weekly Limit Remaining:** 95% remaining`
	fakeBin := filepath.Join(binaries(t), "fakeacp"+exe)
	env := []string{
		"GEMINI_HOME=" + gemini,
		"AIDE_ANTIGRAVITY_BIN=" + fakeBin,
		"FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp-state"),
		"FAKE_ACP_AGY_STORE=" + gemini,
		"FAKE_ACP_AGENT_VERSION=1.5.2",
		"FAKE_ACP_USAGE=" + usage,
		"FAKE_ACP_OPTIONS=1",
		"FAKE_ACP_FORK=1",
		"FAKE_ACP_MODELS=gemini-3.8-pro,claude-sonnet-4-6",
	}
	w := newOwnerMac(t, env, &localv1.GrantSpec{
		Agents:         []string{"antigravity"},
		TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL,
	}, "--retry-delay", "0")

	ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil || len(ms.Machines) == 0 {
		t.Fatalf("ListMachines: %v %+v", err, ms)
	}
	machineID := ms.Machines[0].MachineId

	// Seed project files so kickoff snapshot, batch_search, quick_outline, apply_edits,
	// tool output slimming (#213), and .antigravityignore (#216) operate on real repo files.
	if err := os.WriteFile(filepath.Join(w.repo, "main.go"), []byte("package demo\n\nfunc ComputeAnswer() int {\n\treturn 42\n}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(w.repo, "ignored_secret.txt"), []byte("ComputeAnswer top-secret-token\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	var bigLines strings.Builder
	for i := 0; i < 200; i++ {
		w1 := string([]byte{'a' + byte(i%26), 'a' + byte((i/26)%26), 'a' + byte((i*7)%26)})
		fmt.Fprintf(&bigLines, "SLIM_ANCHOR_%s entry_%d alpha-bravo-charlie-delta-echo-foxtrot-golf-hotel-india\n", w1, i)
	}
	if err := os.WriteFile(filepath.Join(w.repo, "big.log"), []byte(bigLines.String()), 0o644); err != nil {
		t.Fatal(err)
	}
	gitOut(t, w.repo, "add", "main.go", "ignored_secret.txt", "big.log")
	gitOut(t, w.repo, "-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "seed repo")

	// #216: SetProjectIgnore & GetProjectIgnore.
	if _, err := w.app.client.SetProjectIgnore(ctx, &localv1.SetProjectIgnoreRequest{
		MachineId: machineID,
		ProjectId: "demo",
		Content:   "ignored_secret.txt\n",
	}); err != nil {
		t.Fatalf("SetProjectIgnore: %v", err)
	}
	ign, err := w.app.client.GetProjectIgnore(ctx, &localv1.GetProjectIgnoreRequest{
		MachineId: machineID,
		ProjectId: "demo",
	})
	if err != nil || !ign.Exists || ign.Content != "ignored_secret.txt\n" {
		t.Fatalf("GetProjectIgnore = %+v, %v", ign, err)
	}

	// #209 + #208 + #214: Turn 1 injects bounded <antigravity_kickoff_pack> (excluding ignored_secret.txt),
	// records detailed session token/cache stats, and marks prompt cache warm.
	started, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
		MachineId: machineID,
		Session: &sessionv1.StartSessionRequest{
			ProjectId: "demo",
			Agent:     "antigravity",
			Model:     "claude-sonnet-4-6",
			Prompt:    "prompt-has <antigravity_kickoff_pack>\nprompt-has ignored_secret.txt\ntokens 12000 400 9000 1000 150\nsay - [x] inspect snapshot\\n- [ ] edit code",
		},
	})
	if err != nil {
		t.Fatalf("StartSession: %v", err)
	}
	sid := started.Session.SessionId
	eventually(t, 30*time.Second, "session 1 idle", func() bool {
		return w.get(sid).Status == "idle"
	})
	ev1 := w.cli(20*time.Second, "session", "events", sid, "-o", "json").stdout
	if !strings.Contains(ev1, "prompt-has <antigravity_kickoff_pack>: true") {
		t.Fatalf("turn 1 did not receive <antigravity_kickoff_pack>: %s", ev1)
	}
	if !strings.Contains(ev1, "prompt-has ignored_secret.txt: false") {
		t.Fatalf("kickoff snapshot leaked .antigravityignore file: %s", ev1)
	}

	// Disabling kickoff_pack via SetAgentKickoffPack yields zero injection on subsequent new sessions (#209).
	if _, err := w.app.client.SetAgentKickoffPack(ctx, &localv1.SetAgentKickoffPackRequest{
		MachineId: machineID,
		Agent:     "antigravity",
		Enabled:   false,
	}); err != nil {
		t.Fatalf("SetAgentKickoffPack(false): %v", err)
	}
	noKick, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
		MachineId: machineID,
		Session: &sessionv1.StartSessionRequest{
			ProjectId: "demo",
			Agent:     "antigravity",
			Prompt:    "prompt-has <antigravity_kickoff_pack>\nsay clean",
		},
	})
	if err != nil {
		t.Fatalf("StartSession(no kickoff): %v", err)
	}
	eventually(t, 30*time.Second, "no-kickoff session idle", func() bool {
		return w.get(noKick.Session.SessionId).Status == "idle"
	})
	if evNoKick := w.cli(20*time.Second, "session", "events", noKick.Session.SessionId, "-o", "json").stdout; !strings.Contains(evNoKick, "prompt-has <antigravity_kickoff_pack>: false") {
		t.Fatalf("disabled kickoff_pack still injected prompt: %s", evNoKick)
	}

	// #208: GetSessionStats returns token/cache breakdown, hit %, context window, and reference cost.
	stats, err := w.app.client.GetSessionStats(ctx, &sessionv1.GetSessionStatsRequest{SessionId: sid})
	if err != nil {
		t.Fatalf("GetSessionStats: %v", err)
	}
	if stats.UncachedInputTokens != 12000 || stats.CacheReadTokens != 9000 || stats.CacheHitPercent <= 40 || stats.ReferenceCostUsd <= 0 || stats.ContextMaxTokens == 0 || len(stats.Turns) != 1 {
		t.Fatalf("unexpected GetSessionStats: %+v", stats)
	}

	// #214: WarmSessionCache runs a lightweight warmup turn and increments WarmupCount.
	warmed, err := w.app.client.WarmSessionCache(ctx, &sessionv1.WarmSessionCacheRequest{SessionId: sid})
	if err != nil {
		t.Fatalf("WarmSessionCache: %v", err)
	}
	if cs := warmed.Session.GetCacheStatus(); cs == nil || (cs.Warmth != "hot" && cs.Warmth != "warm") || cs.WarmupCount != 1 || cs.ExpiresAt == nil {
		t.Fatalf("unexpected CacheStatus after WarmSessionCache: %+v", warmed.Session.GetCacheStatus())
	}

	// #217: Targeted CheckAgents refreshes antigravity usage synchronously and populates FetchedAt / LastAttemptAt.
	if _, err := w.app.client.CheckAgents(ctx, &localv1.CheckAgentsRequest{
		MachineId: machineID,
		Agent:     "antigravity",
	}); err != nil {
		t.Fatalf("CheckAgents(antigravity): %v", err)
	}
	eventually(t, 20*time.Second, "antigravity usage FetchedAt populated", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(res.Machines) == 0 {
			return false
		}
		for _, a := range res.Machines[0].Status.GetAgents() {
			if a.Name == "antigravity" && a.GetUsage().GetFetchedAt() != nil && len(a.GetUsage().GetWindows()) >= 2 {
				return true
			}
		}
		return false
	})

	// #206: Native ACP session/fork (ShareWorkspace=true at latest turn=1) preserves
	// conversation history natively; after advancing sid to turn 2, branching from historical
	// turn=1 honestly uses reconstructed context (ForkNative=false).
	forked, err := w.app.client.ForkSession(ctx, &localv1.ForkSessionRequest{
		SessionId:      sid,
		Turn:           1,
		Prompt:         "history",
		ShareWorkspace: true,
	})
	if err != nil {
		t.Fatalf("ForkSession(native): %v", err)
	}
	forkID := forked.Session.SessionId
	eventually(t, 30*time.Second, "forked session idle", func() bool {
		return w.get(forkID).Status == "idle"
	})
	var forkDone *sessionv1.Session
	eventually(t, 10*time.Second, "forked session replica synced", func() bool {
		forkDone = ownerSession(w, forkID)
		return forkDone != nil && forkDone.ForkNative
	})
	if forkDone.ForkedFromSessionId != sid {
		t.Fatalf("expected ForkedFromSessionId=%s, got %+v", sid, forkDone)
	}
	if got := w.get(forkID).Result; !strings.Contains(got, "history:") {
		t.Fatalf("forked session result = %q", got)
	}

	if _, err := w.app.client.SendMessage(ctx, &localv1.SendMessageRequest{
		SessionId: sid,
		Text:      "say turn-two-done",
	}); err != nil {
		t.Fatalf("SendMessage(turn 2): %v", err)
	}
	eventually(t, 30*time.Second, "sid turn 2 idle", func() bool {
		sNow := w.get(sid)
		return sNow.Status == "idle" && strings.Contains(sNow.Result, "turn-two-done")
	})

	histFork, err := w.app.client.ForkSession(ctx, &localv1.ForkSessionRequest{
		SessionId:      sid,
		Turn:           1,
		Prompt:         "say from-turn-1",
		ShareWorkspace: true,
	})
	if err != nil {
		t.Fatalf("ForkSession(turn 1 reconstructed): %v", err)
	}
	eventually(t, 30*time.Second, "historical fork idle", func() bool {
		return w.get(histFork.Session.SessionId).Status == "idle"
	})
	if hf := ownerSession(w, histFork.Session.SessionId); hf == nil || hf.ForkNative || hf.ForkedFromTurn != 1 {
		t.Fatalf("expected ForkNative=false and ForkedFromTurn=1 for historical fork, got %+v", hf)
	}

	// #210: Scoped read-only auto-allow ("session") auto-approves read-only tool calls with
	// an explicit reason trace while pausing write calls for interactive approval.
	if _, err := w.app.client.SetProjectAutoAllow(ctx, &localv1.SetProjectAutoAllowRequest{
		MachineId:    machineID,
		ProjectId:    "demo",
		AcpAutoAllow: "session",
	}); err != nil {
		t.Fatalf("SetProjectAutoAllow: %v", err)
	}
	gatedStart, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
		MachineId: machineID,
		Session: &sessionv1.StartSessionRequest{
			ProjectId: "demo",
			Agent:     "antigravity",
			Mode:      "workspace-write",
			Prompt:    "ask-read main.go\nwrite approved.txt ok-written\nsay gate-complete",
		},
	})
	if err != nil {
		t.Fatalf("StartSession(auto-allow): %v", err)
	}
	gatedID := gatedStart.Session.SessionId
	var qID, itemID, allowLabel string
	eventually(t, 30*time.Second, "write tool pauses on interactive permission question", func() bool {
		readRes, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{
			SessionId: gatedID,
			View:      sessionv1.EventView_EVENT_VIEW_FULL,
			Limit:     100,
		})
		if err != nil {
			return false
		}
		for _, e := range readRes.Events {
			if qa := e.GetQuestionAsked(); qa != nil && qa.GetQuestion().GetQuestionId() != "" && len(qa.GetQuestion().GetItems()) > 0 {
				q := qa.GetQuestion()
				qID = q.QuestionId
				itemID = q.Items[0].Id
				if len(q.Items[0].Options) > 0 {
					allowLabel = q.Items[0].Options[0].Label
				}
				return allowLabel != ""
			}
		}
		return false
	})
	if _, err := w.app.client.AnswerQuestion(ctx, &localv1.AnswerQuestionRequest{
		SessionId:  gatedID,
		QuestionId: qID,
		Answers:    []*sessionv1.Answer{{ItemId: itemID, Selected: []string{allowLabel}}},
	}); err != nil {
		t.Fatalf("AnswerQuestion(allow_once): %v", err)
	}
	eventually(t, 30*time.Second, "gated session finishes after approval", func() bool {
		return w.get(gatedID).Status == "idle"
	})
	readGated, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{
		SessionId: gatedID,
		View:      sessionv1.EventView_EVENT_VIEW_FULL,
		Limit:     100,
	})
	if err != nil {
		t.Fatalf("ListSessionEvents(gated): %v", err)
	}
	sawAutoAllowReason := false
	for _, e := range readGated.Events {
		if tc := e.GetToolCall(); tc != nil && strings.HasPrefix(tc.Reason, "auto-allow:") {
			sawAutoAllowReason = true
		}
	}
	if !sawAutoAllowReason {
		t.Fatalf("expected ToolCall.Reason starting with auto-allow:, events=%+v", readGated.Events)
	}
	if diff := w.cli(20*time.Second, "session", "diff", gatedID).stdout; !strings.Contains(diff, "+ok-written") {
		t.Fatalf("approved write missing from session diff: %s", diff)
	}

	// Reset project auto-allow to danger-full-access session for uninterrupted rescue & MCP batch tools tests.
	if _, err := w.app.client.SetProjectAutoAllow(ctx, &localv1.SetProjectAutoAllowRequest{
		MachineId:    machineID,
		ProjectId:    "demo",
		AcpAutoAllow: "",
	}); err != nil {
		t.Fatalf("SetProjectAutoAllow(reset): %v", err)
	}

	// #211: RescueSession recovers a failed Antigravity session into a new session while preserving
	// uncommitted edits and keeping the original failed session untouched.
	brokenStart, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
		MachineId: machineID,
		Session: &sessionv1.StartSessionRequest{
			ProjectId: "demo",
			Agent:     "antigravity",
			Mode:      "danger-full-access",
			Prompt:    "write wip.txt uncommitted-treasure\nfail Requested entity was not found.",
		},
	})
	if err != nil {
		t.Fatalf("StartSession(broken): %v", err)
	}
	brokenID := brokenStart.Session.SessionId
	eventually(t, 30*time.Second, "broken session fails", func() bool {
		bs := ownerSession(w, brokenID)
		return bs != nil && bs.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && bs.GetProgress().GetLastFailure() != nil
	})
	rescued, err := w.app.client.RescueSession(ctx, &localv1.RescueSessionRequest{
		SessionId: brokenID,
		Prompt:    "prompt-has [Aide Session Rescue]\nread wip.txt\nsay rescue-verified",
	})
	if err != nil {
		t.Fatalf("RescueSession: %v", err)
	}
	rescueID := rescued.Session.SessionId
	eventually(t, 30*time.Second, "rescued session idle", func() bool {
		return w.get(rescueID).Status == "idle"
	})
	rescueEv := w.cli(20*time.Second, "session", "events", rescueID, "-o", "json").stdout
	if !strings.Contains(rescueEv, "prompt-has [Aide Session Rescue]: true") || !strings.Contains(rescueEv, "uncommitted-treasure") {
		t.Fatalf("rescued session missing rescue context or preserved uncommitted file: %s", rescueEv)
	}
	if orig := ownerSession(w, brokenID); orig == nil || orig.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE || orig.GetProgress().GetLastFailure() == nil {
		t.Fatalf("original session altered after RescueSession: %+v", orig)
	}

	// #212, #213, #216: Batch MCP tools (batch_search, quick_outline, apply_edits),
	// .antigravityignore enforcement + explicit override trace, and >8.8 KB output slimming.
	batchPrompt := strings.Join([]string{
		"mcp-tools",
		`mcp-call batch_search {"queries":[{"pattern":"ComputeAnswer"}]}`,
		`mcp-call batch_search {"queries":[{"type":"text","pattern":"ComputeAnswer","path":"ignored_secret.txt"}]}`,
		`mcp-call quick_outline {"paths":["main.go"]}`,
		`mcp-call apply_edits {"edits":[{"path":"main.go","hunks":[{"target":"DOES_NOT_EXIST","replacement":"nope"}]}]}`,
		`mcp-call apply_edits {"edits":[{"path":"main.go","hunks":[{"target":"return 42","replacement":"return 99"}]}]}`,
		`mcp-call batch_search {"queries":[{"type":"text","pattern":"SLIM_ANCHOR_","max_results":200}]}`,
	}, "\n")
	mcpSess, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
		MachineId: machineID,
		Session: &sessionv1.StartSessionRequest{
			ProjectId: "demo",
			Agent:     "antigravity",
			Mode:      "danger-full-access",
			Prompt:    batchPrompt,
		},
	})
	if err != nil {
		t.Fatalf("StartSession(mcp tools): %v", err)
	}
	mcpID := mcpSess.Session.SessionId
	eventually(t, 45*time.Second, "mcp batch tools session idle", func() bool {
		return w.get(mcpID).Status == "idle"
	})
	mcpRead, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{
		SessionId: mcpID,
		View:      sessionv1.EventView_EVENT_VIEW_FULL,
		Limit:     100,
	})
	if err != nil {
		t.Fatalf("ListSessionEvents(mcp): %v", err)
	}
	var agentMsgs []string
	for _, e := range mcpRead.Events {
		if am := e.GetAgentMessage(); am != nil {
			agentMsgs = append(agentMsgs, am.Text)
		}
	}
	if len(agentMsgs) < 7 {
		t.Fatalf("expected >=7 agent messages from mcp batch session, got %d: %v", len(agentMsgs), agentMsgs)
	}
	if !strings.Contains(agentMsgs[0], "apply_edits") || !strings.Contains(agentMsgs[0], "batch_search") || !strings.Contains(agentMsgs[0], "quick_outline") {
		t.Fatalf("mcp-tools missing batch trio: %q", agentMsgs[0])
	}
	if !strings.Contains(agentMsgs[1], "main.go") || strings.Contains(agentMsgs[1], "top-secret-token") {
		t.Fatalf("default batch_search did not filter .antigravityignore: %q", agentMsgs[1])
	}
	if !strings.Contains(agentMsgs[2], "top-secret-token") {
		t.Fatalf("explicit path override in batch_search did not inspect ignored_secret.txt: %q", agentMsgs[2])
	}
	if !strings.Contains(agentMsgs[3], "ComputeAnswer") {
		t.Fatalf("quick_outline missing symbol ComputeAnswer: %q", agentMsgs[3])
	}
	if !strings.Contains(strings.ToLower(agentMsgs[4]), "not found") && !strings.Contains(strings.ToLower(agentMsgs[4]), "conflict") && !strings.Contains(strings.ToLower(agentMsgs[4]), "miss") {
		t.Fatalf("conflicting apply_edits did not report conflict: %q", agentMsgs[4])
	}
	slimmedReply := agentMsgs[len(agentMsgs)-1]
	if len(slimmedReply) > agytools.MaxInlineBytes {
		t.Fatalf("slimmed reply len=%d exceeds MaxInlineBytes=%d", len(slimmedReply), agytools.MaxInlineBytes)
	}
	if !strings.Contains(slimmedReply, "[Aide slimmed output:") || !strings.Contains(slimmedReply, "Full output saved at:") {
		t.Fatalf("expected explicit non-silent slimming footer with spill file in >8.8 KB reply, got: %q", slimmedReply)
	}
	if diff := w.cli(20*time.Second, "session", "diff", mcpID).stdout; !strings.Contains(diff, "+	return 99") {
		t.Fatalf("atomic apply_edits change missing from session diff: %s", diff)
	}
}

// TestBatch205_219_ArchiveSearchAndBurnMonitor exercises #207 (archive turns,
// tool calls, errors, ACP session dedup), #208 (cross-machine full-text search),
// and #215 (Safety Monitor silent burn alert + manual InterruptSession).
func TestBatch205_219_ArchiveSearchAndBurnMonitor(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	at := time.Now().Add(-15 * time.Minute).Truncate(time.Second)

	localGemini := t.TempDir()
	if err := os.MkdirAll(filepath.Join(localGemini, "antigravity-acp"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(localGemini, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	const localConvID = "11111111-2222-4333-8444-555555555555"
	localApp := filepath.Join(localGemini, "antigravity")
	agyfixture.Conversation(t, localApp, localConvID, "排查网关超时", "file:///srv/gateway", []agyfixture.Turn{
		{User: true, Text: "网关偶发 504 UniqueGatewayNeedle", At: at},
		{Text: "已定位连接池耗尽。", At: at.Add(time.Minute)},
	})
	// Enrich transcript.jsonl with tool call + error step (#207).
	localLogs := filepath.Join(localApp, "brain", localConvID, ".system_generated", "logs")
	if err := os.MkdirAll(localLogs, 0o755); err != nil {
		t.Fatal(err)
	}
	transcriptLines := strings.Join([]string{
		`{"type":"USER_INPUT","source":"USER_EXPLICIT","content":"<USER_REQUEST>排查网关偶发 504 UniqueGatewayNeedle</USER_REQUEST>","created_at":"` + at.UTC().Format(time.RFC3339) + `"}`,
		`{"type":"PLANNER_RESPONSE","content":"","tool_calls":[{"id":"c1","name":"grep_search","args":{"Query":"IdleConnTimeout"}}],"created_at":"` + at.Add(10*time.Second).UTC().Format(time.RFC3339) + `"}`,
		`{"type":"GENERIC","content":"proxy.go:42: IdleConnTimeout","created_at":"` + at.Add(12*time.Second).UTC().Format(time.RFC3339) + `"}`,
		`{"type":"ERROR_MESSAGE","content":"upstream reset by peer","created_at":"` + at.Add(20*time.Second).UTC().Format(time.RFC3339) + `"}`,
		`{"type":"PLANNER_RESPONSE","content":"已定位连接池耗尽。","created_at":"` + at.Add(time.Minute).UTC().Format(time.RFC3339) + `"}`,
	}, "\n") + "\n"
	if err := os.WriteFile(filepath.Join(localLogs, "transcript.jsonl"), []byte(transcriptLines), 0o644); err != nil {
		t.Fatal(err)
	}

	fakeBin := filepath.Join(binaries(t), "fakeacp"+exe)
	w := newOwnerMac(t, []string{
		"GEMINI_HOME=" + localGemini,
		"AIDE_ANTIGRAVITY_BIN=" + fakeBin,
		"FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "burn-state"),
		"FAKE_ACP_AGY_STORE=" + localGemini,
		"FAKE_ACP_MODELS=gemini-3.8-pro",
	}, &localv1.GrantSpec{
		Agents:         []string{"antigravity"},
		TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL,
	})

	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}

	remoteGemini := t.TempDir()
	const remoteConvID = "99999999-2222-4333-8444-666666666666"
	agyfixture.Conversation(t, filepath.Join(remoteGemini, "antigravity"), remoteConvID, "远端缓存调优", "file:///srv/cache", []agyfixture.Turn{
		{User: true, Text: "检查 UniqueGatewayNeedle 命中率", At: at.Add(2 * time.Minute)},
		{Text: "命中率提升至 92%。", At: at.Add(3 * time.Minute)},
	})
	work, _ := w.otherMac("work-pc", []string{"GEMINI_HOME=" + remoteGemini})
	w.logInMachineOnly(work, st, "work-pc")

	// Wait for both machines to report online.
	eventually(t, 45*time.Second, "both machines answer ListAntigravitySessions", func() bool {
		list, err := w.app.client.ListAntigravitySessions(ctx, &localv1.ListAntigravitySessionsRequest{})
		return err == nil && len(list.Unreachable) == 0 && len(list.Sessions) == 2
	})

	// #207: ReadAntigravitySession surfaces tool calls and error events from transcript.jsonl.
	readLocal, err := w.app.client.ReadAntigravitySession(ctx, &localv1.ReadAntigravitySessionRequest{
		MachineId: "owner-mac",
		SessionId: localConvID,
		View:      sessionv1.EventView_EVENT_VIEW_FULL,
	})
	if err != nil {
		t.Fatalf("ReadAntigravitySession: %v", err)
	}
	var sawTool, sawErr bool
	for _, ev := range readLocal.Events {
		if tc := ev.GetToolCall(); tc != nil && strings.Contains(tc.Name, "grep_search") {
			sawTool = true
		}
		if er := ev.GetError(); er != nil && strings.Contains(er.Message, "upstream reset") {
			sawErr = true
		}
	}
	if !sawTool || !sawErr {
		t.Fatalf("ReadAntigravitySession missing tool/error events (sawTool=%v sawErr=%v): %+v", sawTool, sawErr, readLocal.Events)
	}

	// #208: Cross-machine SearchAntigravitySessions finds matches on both owner-mac and work-pc.
	searchRes, err := w.app.client.SearchAntigravitySessions(ctx, &localv1.SearchAntigravitySessionsRequest{
		Query: "UniqueGatewayNeedle",
		Scope: "all",
	})
	if err != nil {
		t.Fatalf("SearchAntigravitySessions: %v", err)
	}
	if len(searchRes.Hits) < 2 {
		t.Fatalf("expected hits from both machines, got %+v", searchRes.Hits)
	}

	// #215: Write Safety Monitor escalation log lines while an Antigravity session is running,
	// verify SilentBurns surfaces the alert without auto-killing the session, then interrupt manually.
	ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil || len(ms.Machines) == 0 {
		t.Fatal(err)
	}
	var localMachineID string
	for _, m := range ms.Machines {
		if m.MachineName == "owner-mac" {
			localMachineID = m.MachineId
		}
	}
	runningSess, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
		MachineId: localMachineID,
		Session: &sessionv1.StartSessionRequest{
			ProjectId: "demo",
			Agent:     "antigravity",
			Prompt:    "sleep 30s\nsay finished",
		},
	})
	if err != nil {
		t.Fatalf("StartSession(running): %v", err)
	}
	runID := runningSess.Session.SessionId
	eventually(t, 20*time.Second, "session enters running", func() bool {
		return w.get(runID).Status == "running"
	})

	cliLogDir := filepath.Join(localGemini, "antigravity-cli", "log")
	if err := os.MkdirAll(cliLogDir, 0o755); err != nil {
		t.Fatal(err)
	}
	safetyLog := strings.Join([]string{
		time.Now().UTC().Format(time.RFC3339) + " WARN parent sir_flash_lite failed, running it anyway",
		time.Now().UTC().Format(time.RFC3339) + " INFO invoking severe_internal_risks_agy check 1",
		time.Now().UTC().Format(time.RFC3339) + " INFO invoking severe_internal_risks_agy check 2",
		time.Now().UTC().Format(time.RFC3339) + " INFO invoking severe_internal_risks_agy check 3",
	}, "\n") + "\n"
	if err := os.WriteFile(filepath.Join(cliLogDir, "safety.log"), []byte(safetyLog), 0o644); err != nil {
		t.Fatal(err)
	}
	// Trigger a fresh machine status push via CheckAgents so silentBurns scans immediately.
	_, _ = w.app.client.CheckAgents(ctx, &localv1.CheckAgentsRequest{MachineId: localMachineID, Agent: "antigravity"})

	eventually(t, 25*time.Second, "SilentBurns surfaces 429_avalanche and heavy_burst_or_sticky", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil {
			return false
		}
		for _, m := range res.Machines {
			if m.MachineId != localMachineID {
				continue
			}
			for _, b := range m.Status.GetSilentBurns() {
				if strings.Contains(b.Detail, "429_avalanche") && strings.Contains(b.Detail, "heavy_burst_or_sticky") {
					return true
				}
			}
		}
		return false
	})
	// Never auto-kills: session is still running until owner explicitly interrupts.
	if stNow := w.get(runID).Status; stNow != "running" {
		t.Fatalf("SilentBurns monitor auto-killed running session (status=%s)", stNow)
	}
	if _, err := w.app.client.InterruptSession(ctx, &localv1.InterruptSessionRequest{SessionId: runID}); err != nil {
		t.Fatalf("InterruptSession: %v", err)
	}
	eventually(t, 20*time.Second, "interrupted session stops running", func() bool {
		return w.get(runID).Status != "running"
	})
}

// TestBatch205_219_DSHMultiModelEffortsAndDefaultMode exercises #218 end to end:
// DSH probes per-model thought_level across built-in and custom_llm (magpie/*)
// models, reports own.mode="workspace-write" (CLI default_mode), and runs sessions
// with chosen custom model + effort.
func TestBatch205_219_DSHMultiModelEffortsAndDefaultMode(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	providers := `[{"id":"llm","groups":[{"name":"DeepSeek","models":[{"value":"deepseek/deepseek-v4-flash","name":"deepseek-v4-flash"},{"value":"deepseek/deepseek-v4-pro","name":"deepseek-v4-pro"}]}]},` +
		`{"id":"custom_llm","groups":[{"name":"magpie","models":[{"value":"magpie/group/deepseek-v4.1","name":"group/deepseek-v4.1"}]}]}]`
	efforts := "deepseek/deepseek-v4-flash=low|medium;deepseek/deepseek-v4-pro=low|medium|high;magpie/group/deepseek-v4.1=low|high"

	w := newOwnerMac(t, []string{
		"AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe),
		"FAKE_ACP_STATE=" + t.TempDir(),
		"FAKE_ACP_CONFIG=1",
		"FAKE_ACP_PRESETS=",
		"FAKE_ACP_PROVIDERS=" + providers,
		"FAKE_ACP_EFFORTS=" + efforts,
	}, &localv1.GrantSpec{Agents: []string{"deepseek"}})

	eventually(t, 30*time.Second, "deepseek probes per-model efforts and own.mode", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(res.Machines) == 0 {
			return false
		}
		for _, a := range res.Machines[0].Status.GetAgents() {
			if a.Name != "deepseek" {
				continue
			}
			if a.GetOwn().GetMode() != "workspace-write" {
				return false
			}
			var customEfforts []string
			for _, m := range a.Models {
				if m.Id == "magpie/group/deepseek-v4.1" {
					customEfforts = m.Efforts
				}
			}
			return strings.Join(customEfforts, ",") == "low,high"
		}
		return false
	})

	var agentDoc struct {
		Agents []struct {
			DefaultMode string `json:"default_mode"`
			Models      []struct {
				ID      string   `json:"id"`
				Efforts []string `json:"efforts"`
			} `json:"models"`
		} `json:"agents"`
	}
	if r := w.cli(20*time.Second, "agent", "list", "--agent", "deepseek", "-o", "json"); json.Unmarshal([]byte(r.stdout), &agentDoc) != nil || len(agentDoc.Agents) != 1 || agentDoc.Agents[0].DefaultMode != "workspace-write" {
		t.Fatalf("cli agent list missing default_mode: %+v", r)
	}

	s, r := w.startSession(time.Minute, "--agent", "deepseek", "--model", "magpie/group/deepseek-v4.1", "--effort", "high", "--wait", "--prompt", "config")
	if r.code != 0 || s.Result != "config: magpie/group/deepseek-v4.1 high workspace-write" {
		t.Fatalf("custom model + effort session: result=%q r=%+v", s.Result, r)
	}
}
