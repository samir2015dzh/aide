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
		},
		queue: []roomQueued{
			{Msg: "msg_1", Copy: "copy_1", Bot: "c:c_old"},
			{Msg: "msg_1", Copy: "copy_2", Bot: "c:c_new"},
		},
	}
	moved := moveRoom(st, map[string]string{"c_old": "c_new"})
	if len(moved) != 1 {
		t.Fatalf("moved = %v", moved)
	}
	if len(st.msgs[0].Deliveries) != 1 || st.msgs[0].Deliveries[0].State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REPLIED {
		t.Fatalf("deliveries not deduped to best state: %+v", st.msgs[0].Deliveries)
	}
	if len(st.msgs[0].Mentions) != 1 || len(st.msgs[0].Asks) != 1 || len(st.queue) != 1 {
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

	// Push targets for revoked devices are pruned.
	n.notices.mu.Lock()
	n.notices.targets = []pushTarget{{keyID: "dev_bad"}, {keyID: "dev_ok"}}
	n.notices.mu.Unlock()
	n.applyRevocations(&identityv1.RevocationList{RevokedDeviceKeys: []string{"dev_bad"}, RevokedMachineIds: []string{"m_bad"}})
	n.notices.mu.Lock()
	remaining := len(n.notices.targets)
	n.notices.mu.Unlock()
	if remaining != 1 {
		t.Fatalf("push targets after revocation = %d, want 1", remaining)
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

	// dshVisible requires deepseek in client grant Agents.
	noDSH := &Principal{
		Kind:     PrincipalClient,
		ClientID: "c_1",
		Grant: &identityv1.Grant{
			TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL,
			ProjectIds:     []string{"*"},
			Agents:         []string{"claude"},
		},
	}
	vis, err := n.dshVisible(noDSH)
	if err != nil || vis != nil {
		t.Fatalf("dshVisible allowed client without deepseek grant: vis=%v err=%v", vis != nil, err)
	}
	// Non-owner cannot override DSH permission mode.
	if _, err := n.sendDSHMessage(context.Background(), &machinev1.SendDSHMessageRequest{
		SessionId:  "dsh_1",
		Text:       "hi",
		Permission: "danger-full-access",
	}, noDSH); err == nil {
		t.Fatal("non-owner allowed to set DSH permission mode")
	}
}
