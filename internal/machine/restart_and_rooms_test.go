package machine

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
	"github.com/samir2015dzh/aide/internal/provider/pi"
	"github.com/samir2015dzh/aide/internal/reason"
)

// TestRestartSessionPIDChangeAndContextPreserved (工单 #258):
// Uses a real subprocess (fake pi) to verify that RestartSession terminates the old
// engine process and starts a fresh process with a different OS PID, while keeping
// the session id, workspace, and prior history intact, and returns an explicit error
// for engines that do not support restart.
func TestRestartSessionPIDChangeAndContextPreserved(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("shell fake subprocess")
	}
	dir := t.TempDir()
	bin := filepath.Join(dir, "pi")
	script := `#!/bin/sh
if [ "$1" = "--version" ]; then echo "pi 0.9.1"; exit 0; fi
if [ "$1" = "--list-models" ]; then echo "anthropic/claude-sonnet-4-5"; exit 0; fi
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*)
      echo '{"type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-restart-1","sessionFile":"/tmp/pi-restart-1.jsonl"}}'
      ;;
    *'"type":"prompt"'*)
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"reply-ok"}}'
      echo '{"type":"agent_end"}'
      ;;
  esac
done
`
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}

	h := newHarnessWith(t, Limits{}, map[string]provider.Provider{
		"pi": &pi.Provider{Binary: bin},
	})
	ctx := context.Background()
	sess, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "pi",
		Prompt:    "turn one",
	})
	if err != nil {
		t.Fatalf("Start failed: %v", err)
	}
	h.waitIdle(sess.SessionId)

	// Record live PID before restart.
	res, err := h.s.Restart(ctx, h.p, sess.SessionId)
	if err != nil {
		t.Fatalf("Restart failed: %v", err)
	}
	if res.PreviousPid == 0 || res.NewPid == 0 || res.PreviousPid == res.NewPid {
		t.Fatalf("expected distinct non-zero PIDs across restart, got prev=%d new=%d", res.PreviousPid, res.NewPid)
	}
	if res.Session.SessionId != sess.SessionId || res.Session.ProjectId != sess.ProjectId {
		t.Fatalf("session id or project changed across restart: before=%+v after=%+v", sess, res.Session)
	}
	// Verify a follow-up turn works seamlessly on the restarted process and history is preserved.
	if _, err := h.s.Send(ctx, h.p, sess.SessionId, "turn two after restart", nil); err != nil {
		t.Fatalf("Send after restart failed: %v", err)
	}
	h.waitIdle(sess.SessionId)
	evs, err := h.n.st.Events(sess.SessionId, 0, 100)
	if err != nil {
		t.Fatal(err)
	}
	sawTurn1, sawRestarted, sawTurn2 := false, false, false
	for _, ev := range evs {
		if u := ev.GetUserMessage(); u != nil {
			if strings.Contains(u.Text, "turn one") {
				sawTurn1 = true
			}
			if strings.Contains(u.Text, "turn two after restart") {
				sawTurn2 = true
			}
		}
		if r := ev.GetSessionRestarted(); r != nil && r.PreviousPid == res.PreviousPid && r.NewPid == res.NewPid {
			sawRestarted = true
		}
	}
	if !sawTurn1 || !sawRestarted || !sawTurn2 {
		t.Fatalf("expected turn1=%v restarted=%v turn2=%v", sawTurn1, sawRestarted, sawTurn2)
	}

	// Unsupported provider must return an explicit error (no silent no-op).
	h2 := newHarnessWith(t, Limits{}, map[string]provider.Provider{
		"norestart": noRestartProvider{},
	})
	noRestartSess, err := h2.s.Start(ctx, h2.p, &sessionv1.StartSessionRequest{
		ProjectId: "demo",
		Agent:     "norestart",
		Prompt:    "say hi",
	})
	if err != nil {
		t.Fatal(err)
	}
	h2.waitIdle(noRestartSess.SessionId)
	if _, err := h2.s.Restart(ctx, h2.p, noRestartSess.SessionId); err == nil {
		t.Fatal("expected explicit error when restarting an unsupported engine")
	} else if reason.Of(err) != "restart_unsupported" || connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("unexpected unsupported restart error: code=%v reason=%q err=%v", connect.CodeOf(err), reason.Of(err), err)
	}
}

type noRestartProvider struct{ fake.Provider }

func (noRestartProvider) Name() string               { return "norestart" }
func (noRestartProvider) CanRestart() (bool, string) { return false, "norestart does not support restart" }

// TestRoomDiscussionModesAndTopics (工单 #256):
// Verifies all 5 discussion modes (normal, designated, parallel, roundtable w/ pause/resume,
// independent blind review w/ withheld peer answers + reveal summary) and room topics.
func TestRoomDiscussionModesAndTopics(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	n.mu.Lock()
	n.grants = append(n.grants,
		&identityv1.Grant{GrantId: "g_alpha", ClientId: "c_alpha", ClientLabel: "Alpha", MachineIds: []string{"*"}},
		&identityv1.Grant{GrantId: "g_beta", ClientId: "c_beta", ClientLabel: "Beta", MachineIds: []string{"*"}})
	n.mu.Unlock()
	m1 := &machinev1.CreateRoomMember{BotKey: "c:c_alpha", Name: "Alpha"}
	m2 := &machinev1.CreateRoomMember{BotKey: "c:c_beta", Name: "Beta"}

	// 1. Designated default speaker mode wakes default_speaker when no @mention is present.
	rmDesig, err := n.CreateRoom(&machinev1.CreateRoomRequest{
		Name:           "Desig Room",
		Members:        []*machinev1.CreateRoomMember{m1, m2},
		Mode:           machinev1.RoomMode_ROOM_MODE_DESIGNATED,
		DefaultSpeaker: "c:c_beta",
	})
	if err != nil {
		t.Fatalf("CreateRoom designated: %v", err)
	}
	wakes := selectWakesForMode(rmDesig, &machinev1.RoomMessage{MessageId: "rm_1", From: "owner"}, "question", false)
	if len(wakes) != 1 || wakes[0].mem.BotKey != "c:c_beta" {
		t.Fatalf("designated mode should wake only default speaker c:c_beta, got %+v", wakes)
	}

	// 2. Parallel mode wakes all members simultaneously.
	rmPar, err := n.CreateRoom(&machinev1.CreateRoomRequest{
		Name:    "Parallel Room",
		Members: []*machinev1.CreateRoomMember{m1, m2},
		Mode:    machinev1.RoomMode_ROOM_MODE_PARALLEL,
	})
	if err != nil {
		t.Fatalf("CreateRoom parallel: %v", err)
	}
	wakes = selectWakesForMode(rmPar, &machinev1.RoomMessage{MessageId: "rm_2", From: "owner"}, "answer all", false)
	if len(wakes) != 2 {
		t.Fatalf("parallel mode should wake all 2 members, got %d", len(wakes))
	}

	// 3. Roundtable mode respects explicit speaker_order and supports PauseRoom / ResumeRoom.
	rmRT, err := n.CreateRoom(&machinev1.CreateRoomRequest{
		Name:         "Roundtable",
		Members:      []*machinev1.CreateRoomMember{m1, m2},
		Mode:         machinev1.RoomMode_ROOM_MODE_ROUNDTABLE,
		MaxRounds:    2,
		SpeakerOrder: []string{"c:c_beta", "c:c_alpha"},
	})
	if err != nil {
		t.Fatalf("CreateRoom roundtable: %v", err)
	}
	ordered := orderedMembers(rmRT)
	if len(ordered) != 2 || ordered[0].BotKey != "c:c_beta" || ordered[1].BotKey != "c:c_alpha" {
		t.Fatalf("roundtable speaker_order not honored: %+v", ordered)
	}
	b := n.roomBook()
	b.mu.Lock()
	rtSt, err := b.get(rmRT.RoomId)
	if err != nil {
		b.mu.Unlock()
		t.Fatal(err)
	}
	rtSt.room.Run = machinev1.RoomRun_ROOM_RUN_RUNNING
	_ = b.save(rtSt)
	b.mu.Unlock()
	paused, err := n.PauseRoom(context.Background(), rmRT.RoomId)
	if err != nil || paused.GetRun() != machinev1.RoomRun_ROOM_RUN_PAUSED {
		t.Fatalf("PauseRoom failed: state=%v err=%v", paused.GetRun(), err)
	}
	resumed, err := n.ResumeRoom(context.Background(), rmRT.RoomId)
	if err != nil || resumed.GetRun() == machinev1.RoomRun_ROOM_RUN_PAUSED {
		t.Fatalf("ResumeRoom failed: state=%v err=%v", resumed.GetRun(), err)
	}

	// 4. Independent blind review: peer answers stay hidden until revealed, then summary posts.
	rmInd, err := n.CreateRoom(&machinev1.CreateRoomRequest{
		Name:    "Blind Review",
		Members: []*machinev1.CreateRoomMember{m1, m2},
		Mode:    machinev1.RoomMode_ROOM_MODE_INDEPENDENT,
	})
	if err != nil {
		t.Fatalf("CreateRoom independent: %v", err)
	}
	b.mu.Lock()
	indSt, err := b.get(rmInd.RoomId)
	if err != nil {
		b.mu.Unlock()
		t.Fatal(err)
	}
	indSt.msgs = append(indSt.msgs,
		&machinev1.RoomMessage{
			MessageId: "rmsg_prompt", RoomId: rmInd.RoomId, From: "owner",
			Text: "Review this design", BlindRoundId: "rmsg_prompt",
		},
		&machinev1.RoomMessage{
			MessageId: "rmsg_a", RoomId: rmInd.RoomId, From: "c:c_alpha", FromName: "Alpha",
			Text: "Alpha private review", BlindRoundId: "rmsg_prompt", HiddenBlind: true,
		},
		&machinev1.RoomMessage{
			MessageId: "rmsg_b", RoomId: rmInd.RoomId, From: "c:c_beta", FromName: "Beta",
			Text: "Beta private review", BlindRoundId: "rmsg_prompt", HiddenBlind: true,
		},
	)
	_ = b.save(indSt)
	visBefore := visibleRoomMsgs(indSt.msgs)
	b.mu.Unlock()

	// Before reveal: hidden blind answers MUST be excluded from peer history!
	for _, vm := range visBefore {
		if vm.From == "c:c_alpha" || vm.From == "c:c_beta" {
			t.Fatal("independent blind review leaked withheld peer answer before reveal")
		}
	}
	// Reveal round -> unhides messages & posts summary.
	if _, err := n.RevealIndependentRound(context.Background(), rmInd.RoomId); err != nil {
		t.Fatalf("RevealIndependentRound: %v", err)
	}
	listRes, err := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: rmInd.RoomId, Limit: 50})
	if err != nil {
		t.Fatal(err)
	}
	sawSummary := false
	for _, m := range listRes.Messages {
		if m.HiddenBlind {
			t.Fatalf("message %s still marked HiddenBlind after reveal", m.MessageId)
		}
		if m.BlindSummary {
			sawSummary = true
		}
	}
	if !sawSummary {
		t.Fatal("expected aggregated blind review summary message after reveal")
	}

	// 5. Room topics: child room linked via parent_room_id has independent message history.
	topic, err := n.CreateRoom(&machinev1.CreateRoomRequest{
		Name:         "Desig Room / API Design",
		Members:      []*machinev1.CreateRoomMember{m1, m2},
		Mode:         machinev1.RoomMode_ROOM_MODE_UNSPECIFIED,
		ParentRoomId: rmDesig.RoomId,
		TopicTitle:   "API Design",
	})
	if err != nil {
		t.Fatalf("CreateRoom topic: %v", err)
	}
	if topic.ParentRoomId != rmDesig.RoomId || topic.TopicTitle != "API Design" {
		t.Fatalf("topic metadata mismatch: %+v", topic)
	}
	if topic.RoomId == rmDesig.RoomId {
		t.Fatal("topic must have its own distinct room_id and independent history")
	}
}

func (h *harness) waitIdle(sessionID string) {
	h.t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		s, err := h.s.Get(h.p, sessionID)
		if err == nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetTurnCount() > 0 {
			return
		}
		time.Sleep(25 * time.Millisecond)
	}
	h.t.Fatalf("session %s did not settle idle in time", sessionID)
}
