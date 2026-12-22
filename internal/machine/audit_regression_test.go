package machine

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/pkg/identity"
)

func TestWorkspaceRemoveBlocksGitdirTraversal(t *testing.T) {
	ctx := context.Background()
	repo := testRepo(t)
	ws := NewWorkspace(filepath.Join(t.TempDir(), "wt"))
	if _, _, err := ws.Create(ctx, repo, "HEAD", "s_escape"); err != nil {
		t.Fatal(err)
	}
	victim := t.TempDir()
	marker := filepath.Join(victim, "keep.txt")
	if err := os.WriteFile(marker, []byte("precious"), 0o600); err != nil {
		t.Fatal(err)
	}
	common, err := filepath.EvalSymlinks(filepath.Join(repo, ".git"))
	if err != nil {
		t.Fatal(err)
	}
	rel, err := filepath.Rel(filepath.Join(common, "worktrees"), victim)
	if err != nil {
		t.Fatal(err)
	}
	poisoned := filepath.Join(common, "worktrees") + string(filepath.Separator) + rel
	if err := os.WriteFile(filepath.Join(ws.Path("s_escape"), ".git"), []byte("gitdir: "+filepath.ToSlash(poisoned)+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	_ = ws.Remove(ctx, repo, "s_escape")
	if _, err := os.Stat(marker); err != nil {
		t.Fatalf("victim directory was deleted via gitdir traversal: %v", err)
	}
}

func TestPutSessionPersistsModeEffortSpeedAccount(t *testing.T) {
	st, err := OpenStore(filepath.Join(t.TempDir(), "m.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	now := time.Now()
	row := &sessionRow{
		ID:        "s_mode_1",
		ProjectID: "demo",
		Agent:     "claude",
		Status:    sessionv1.SessionStatus_SESSION_STATUS_IDLE,
		CreatedBy: "owner",
		Mode:      "danger-full-access",
		Effort:    "high",
		Speed:     identityv1.AgentSpeed_AGENT_SPEED_FAST,
		Account:   "acct-a",
		Progress:  &sessionv1.SessionProgress{},
		CreatedAt: now,
		UpdatedAt: now,
	}
	if err := putSession(st.db, row); err != nil {
		t.Fatal(err)
	}
	row.Mode = "read-only"
	row.Effort = "low"
	row.Speed = identityv1.AgentSpeed_AGENT_SPEED_STANDARD
	row.Account = "acct-b"
	if err := putSession(st.db, row); err != nil {
		t.Fatal(err)
	}
	got, err := st.Session("s_mode_1")
	if err != nil || got == nil {
		t.Fatalf("reload session: %v %v", got, err)
	}
	if got.Mode != "read-only" || got.Effort != "low" || got.Speed != identityv1.AgentSpeed_AGENT_SPEED_STANDARD || got.Account != "acct-b" {
		t.Fatalf("updated columns not persisted: mode=%q effort=%q speed=%v account=%q", got.Mode, got.Effort, got.Speed, got.Account)
	}
}

func TestFileNameLongExtensionNoPanic(t *testing.T) {
	got := fileName("a." + strings.Repeat("x", 130))
	if len([]rune(got)) != 120 {
		t.Fatalf("fileName length = %d, want 120 (%q)", len([]rune(got)), got)
	}
}

func TestPruneDefaultProjectOnNarrowing(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	n := h.n
	n.adoptDefaultProject("demo", []string{"fake"})
	if got := n.defaultProject("fake"); got != "demo" {
		t.Fatalf("default before prune = %q, want demo", got)
	}
	n.pruneDefaultProject("demo", []string{"claude"})
	if got := n.defaultProject("fake"); got != "" {
		t.Fatalf("default after narrowing = %q, want empty", got)
	}
}

func TestMoveRoomSkipsShadowAndDedupes(t *testing.T) {
	st := &roomState{
		room: &machinev1.Room{
			RoomId: "room_g",
			Members: []*machinev1.RoomMember{
				{BotKey: "c:c_old", Address: "c_old", Name: "Bot"},
				{BotKey: "c:c_new", Address: "c_new", Name: "Bot"},
			},
		},
		msgs: []*machinev1.RoomMessage{
			{
				MessageId: "msg_1",
				From:      "owner",
				Deliveries: []*machinev1.RoomDelivery{
					{BotKey: "c:c_old", CopyId: "copy_1", State: machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED},
					{BotKey: "c:c_new", CopyId: "copy_2", State: machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REPLIED},
				},
				Mentions: []string{"c:c_old", "c:c_new"},
				Asks:     []string{"c:c_old", "c:c_new"},
			},
			{
				MessageId: "msg_2",
				From:      "owner",
				Deliveries: []*machinev1.RoomDelivery{
					{BotKey: "c:c_old", CopyId: "copy_q1", State: machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED},
					{BotKey: "c:c_new", CopyId: "copy_q2", State: machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED},
				},
			},
		},
		queue: []roomQueued{
			{Msg: "msg_1", Copy: "copy_1", Bot: "c:c_old"},
			{Msg: "msg_1", Copy: "copy_2", Bot: "c:c_new"},
			{Msg: "msg_2", Copy: "copy_q1", Bot: "c:c_old"},
			{Msg: "msg_2", Copy: "copy_q2", Bot: "c:c_new"},
		},
	}
	moved := moveRoom(st, map[string]string{"c_old": "c_new"})
	if len(moved) != 1 {
		t.Fatalf("moved = %v", moved)
	}
	if len(st.msgs[0].Deliveries) != 1 || st.msgs[0].Deliveries[0].State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REPLIED {
		t.Fatalf("deliveries not deduped to best state: %+v", st.msgs[0].Deliveries)
	}
	if len(st.msgs[0].Mentions) != 1 || len(st.msgs[0].Asks) != 1 || len(st.queue) != 1 || st.queue[0].Msg != "msg_2" || st.queue[0].Copy != st.msgs[1].Deliveries[0].CopyId {
		t.Fatalf("mentions=%v asks=%v queue=%+v", st.msgs[0].Mentions, st.msgs[0].Asks, st.queue)
	}
}

func TestResendPartialPreservesOrderAndExpiryInWords(t *testing.T) {
	if !inWords("在邮局放太久过期了，对方一直没来取") {
		t.Fatal("inWords did not recognize post-office expiry message")
	}
	h := newResendHarness(t, "c_a", "c_b")
	n, ctx := h.n, context.Background()
	r, err := n.CreateRoom(&machinev1.CreateRoomRequest{Name: "两个", Members: []*machinev1.CreateRoomMember{{BotKey: "c:c_a"}, {BotKey: "c:c_b"}}})
	if err != nil {
		t.Fatal(err)
	}
	h.set("c_b", true)
	m1, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "第一条", IdempotencyKey: "k1", Mentions: []string{"c:c_a", "c:c_b"}})
	if err != nil {
		t.Fatal(err)
	}
	h.set("c_b", false)
	m2, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "第二条", IdempotencyKey: "k2", Mentions: []string{"c:c_a"}})
	if err != nil {
		t.Fatal(err)
	}
	beforeResend := h.count("c_b")
	// Reusing original IdempotencyKey "k1" for resend must still resend, and m1 must stay BEFORE m2.
	if _, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, ResendOf: m1.MessageId, IdempotencyKey: "k1"}); err != nil {
		t.Fatal(err)
	}
	list, err := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: r.RoomId})
	if err != nil {
		t.Fatal(err)
	}
	if len(list.Messages) != 2 || list.Messages[0].MessageId != m1.MessageId || list.Messages[1].MessageId != m2.MessageId {
		t.Fatalf("partial resend reordered messages: got [%s, %s], want [%s, %s]", list.Messages[0].MessageId, list.Messages[1].MessageId, m1.MessageId, m2.MessageId)
	}
	if h.count("c_b") != beforeResend+1 {
		t.Fatalf("c_b send count = %d, want %d", h.count("c_b"), beforeResend+1)
	}
}

func TestMachineRevocationAndDSHGrantChecks(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	n := h.n

	// Push targets for revoked devices are pruned without mutating prior slice views.
	n.notices.mu.Lock()
	orig := []pushTarget{{keyID: "dev_bad"}, {keyID: "dev_ok"}}
	n.notices.targets = orig
	n.notices.mu.Unlock()
	n.applyRevocations(&identityv1.RevocationList{RevokedDeviceKeys: []string{"dev_bad"}, RevokedMachineIds: []string{"m_bad"}})
	n.notices.mu.Lock()
	remaining := len(n.notices.targets)
	n.notices.mu.Unlock()
	if remaining != 1 {
		t.Fatalf("push targets after revocation = %d, want 1", remaining)
	}
	if orig[0].keyID != "dev_bad" {
		t.Fatalf("prunePushTargets mutated caller backing array: %+v", orig)
	}

	// Revoked machine wake is refused.
	got := n.takeRoomWake(context.Background(), &inboxv1.Message{
		MessageId: "msg_revoked",
		To:        &inboxv1.Address{Inbox: n.machineID, Session: "room_1"},
		RoomWake:  &inboxv1.RoomWake{Agent: "fake", ProjectId: "demo"},
	}, &identity.ContactInfo{Kind: "machine", Inbox: "m_bad"})
	if got != "refused" {
		t.Fatalf("takeRoomWake from revoked machine = %q, want refused", got)
	}

	// externalVisible checks the requested agent ("deepseek" vs "claude").
	onlyClaude := &Principal{
		Kind:     PrincipalClient,
		ClientID: "c_1",
		Grant: &identityv1.Grant{
			TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL,
			ProjectIds:     []string{"*"},
			Agents:         []string{"claude"},
		},
	}
	if vis, err := n.dshVisible(onlyClaude); err != nil || vis != nil {
		t.Fatalf("dshVisible allowed client without deepseek grant: vis=%v err=%v", vis != nil, err)
	}
	if vis, err := n.externalVisible(onlyClaude, "claude"); err != nil || vis == nil {
		t.Fatalf("externalVisible(claude) denied claude-granted client: vis=%v err=%v", vis != nil, err)
	}
	// Non-owner cannot override DSH permission mode.
	if _, err := n.sendDSHMessage(context.Background(), &machinev1.SendDSHMessageRequest{
		SessionId:  "dsh_1",
		Text:       "hi",
		Permission: "danger-full-access",
	}, onlyClaude); err == nil {
		t.Fatal("non-owner allowed to set DSH permission mode")
	}
}

func TestNarrowedGrantBlocksCanWriteAndBridgeProject(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	narrowed := &Principal{
		Kind:     PrincipalClient,
		ClientID: "c_1",
		Grant: &identityv1.Grant{
			ProjectIds: []string{"other"},
			Agents:     []string{"fake"},
		},
	}
	row := &sessionRow{ID: "s_1", ProjectID: "demo", Agent: "fake", CreatedBy: "c_1"}
	if h.s.canWrite(narrowed, row) {
		t.Fatal("canWrite allowed client after project was removed from its grant")
	}
	narrowedAgent := &Principal{
		Kind:     PrincipalClient,
		ClientID: "c_1",
		Grant: &identityv1.Grant{
			ProjectIds: []string{"demo"},
			Agents:     []string{"claude"},
		},
	}
	if h.s.canWrite(narrowedAgent, row) {
		t.Fatal("canWrite allowed client after agent was removed from its grant")
	}
	wildcard := &Principal{
		Kind:     PrincipalClient,
		ClientID: "c_wild",
		Grant: &identityv1.Grant{
			ProjectIds: []string{"*"},
			Agents:     []string{"*"},
		},
	}
	if _, err := h.s.Start(context.Background(), wildcard, &sessionv1.StartSessionRequest{
		ProjectId: aideBridgeProject,
		Agent:     "fake",
		Prompt:    "hi",
	}); err == nil {
		t.Fatal("non-owner wildcard client was allowed to start session in aide-dsh-bridge")
	}
}

func TestSessionWritePolicyFailClosed(t *testing.T) {
	cases := []struct {
		name       string
		row        *sessionRow
		proj       *Project
		wantWrite  bool
		wantVerify bool
	}{
		{"claude-plan", &sessionRow{Agent: "claude", Mode: "plan"}, nil, false, false},
		{"claude-default", &sessionRow{Agent: "claude", Mode: "default"}, nil, false, false},
		{"claude-dontAsk", &sessionRow{Agent: "claude", Mode: "dontAsk"}, nil, false, false},
		{"claude-acceptEdits", &sessionRow{Agent: "claude", Mode: "acceptEdits"}, nil, true, false},
		{"claude-ceiling-ro", &sessionRow{Agent: "claude", Mode: "acceptEdits"}, &Project{DSHPreset: "read-only"}, false, false},
		{"claude-ceiling-ww", &sessionRow{Agent: "claude", Mode: ""}, &Project{DSHPreset: "workspace-write"}, true, false},
		{"dsh-proj-ro", &sessionRow{Agent: dshAgent, Mode: ""}, &Project{DSHPreset: "read-only"}, false, false},
		{"dsh-custom-preset", &sessionRow{Agent: dshAgent, Mode: "custom-ro"}, nil, false, false},
		{"dsh-ww", &sessionRow{Agent: dshAgent, Mode: "workspace-write"}, nil, true, false},
		{"dsh-full", &sessionRow{Agent: dshAgent, Mode: "danger-full-access"}, nil, true, true},
	}
	for _, tc := range cases {
		w, v := sessionWritePolicy(tc.row, tc.proj, provider.Info{})
		if w != tc.wantWrite || v != tc.wantVerify {
			t.Errorf("%s: got (write=%v, verify=%v), want (%v, %v)", tc.name, w, v, tc.wantWrite, tc.wantVerify)
		}
	}
}

func TestReadPictureInAllowsSessionTmpBlocksHostTmp(t *testing.T) {
	png := []byte("\x89PNG\r\n\x1a\n" + strings.Repeat("\x00", 32))
	workDir := t.TempDir()
	sessTmp := t.TempDir()
	hostTmp := t.TempDir()
	inWork := filepath.Join(workDir, "a.png")
	inSessTmp := filepath.Join(sessTmp, "b.png")
	inHostTmp := filepath.Join(hostTmp, "c.png")
	for _, p := range []string{inWork, inSessTmp, inHostTmp} {
		if err := os.WriteFile(p, png, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if _, _, ok := readPictureIn(inWork, workDir, sessTmp); !ok {
		t.Fatal("workDir image should be allowed")
	}
	if _, _, ok := readPictureIn(inSessTmp, workDir, sessTmp); !ok {
		t.Fatal("session tmp image should be allowed")
	}
	if _, _, ok := readPictureIn(inHostTmp, workDir, sessTmp); ok {
		t.Fatal("host tmp image outside session roots must be rejected")
	}
}

func TestDeletePreservesSharedWorktreeAndRollbackUniqueTurnID(t *testing.T) {
	ctx := context.Background()
	h := newHarness(t, DefaultLimits())
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner

	s1, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "turn1"})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, idle)
	// Turn 2 so we can roll back to turn 1.
	if _, err := h.s.Send(ctx, owner, s1.SessionId, "turn2", nil); err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, idle)
	evsBefore, err := h.s.st.Events(s1.SessionId, 0, 500)
	if err != nil {
		t.Fatal(err)
	}
	var turn2IDBefore string
	for _, e := range evsBefore {
		if tc := e.GetTurnCompleted(); tc != nil && tc.Turn == 2 {
			turn2IDBefore = e.TurnId
		}
	}
	if _, err := h.s.Rollback(ctx, owner, &sessionv1.RollbackSessionRequest{SessionId: s1.SessionId, Turn: 1}); err != nil {
		t.Fatal(err)
	}
	if _, err := h.s.Send(ctx, owner, s1.SessionId, "turn2-after-rollback", nil); err != nil {
		t.Fatal(err)
	}
	h.wait(s1.SessionId, idle)
	evsAfter, err := h.s.st.Events(s1.SessionId, 0, 500)
	if err != nil {
		t.Fatal(err)
	}
	var turn2IDAfter string
	for _, e := range evsAfter {
		if tc := e.GetTurnCompleted(); tc != nil && tc.Turn == 2 {
			turn2IDAfter = e.TurnId
		}
	}
	if turn2IDBefore == "" || turn2IDAfter == "" || turn2IDBefore == turn2IDAfter {
		t.Fatalf("rollback reused TurnId: before=%q after=%q", turn2IDBefore, turn2IDAfter)
	}

	// Fork sharing worktree, then delete original session: shared worktree must survive.
	forked, err := h.s.Fork(ctx, owner, &sessionv1.ForkSessionRequest{
		SessionId:      s1.SessionId,
		ShareWorkspace: true,
		Prompt:         "forked",
	})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(forked.SessionId, idle)
	sharedDir := h.s.ws.Path(s1.SessionId)
	if err := h.s.Delete(ctx, owner, s1.SessionId); err != nil {
		t.Fatal(err)
	}
	if fi, err := os.Stat(sharedDir); err != nil || !fi.IsDir() {
		t.Fatalf("Delete removed worktree shared with active forked session: %v", err)
	}
}
