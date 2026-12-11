package owner

import (
	"context"
	"path/filepath"
	"testing"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

func newTestOwner(t *testing.T) *Owner {
	t.Helper()
	o, err := openProfile(Config{DataDir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		o.st.db.Close()
		o.lock.Release()
	})
	return o
}

func TestOwnerBotDirections(t *testing.T) {
	o := newTestOwner(t)
	ctx := context.Background()

	// Default is open allow-all (#257).
	got, err := o.GetBotDirections(ctx)
	if err != nil || len(got.Disabled) != 0 {
		t.Fatalf("expected empty default disabled list, got %+v err=%v", got, err)
	}

	setRes, err := o.SetBotDirections(ctx, &localv1.SetBotDirectionsRequest{
		Disable: []*identityv1.BotDirection{
			{FromBotKey: "m:m1/claude", ToBotKey: "m:m2/codex"},
			{FromBotKey: "m:m1/claude", ToBotKey: "m:m1/codex"},
		},
	})
	if err != nil || len(setRes.Disabled) != 2 {
		t.Fatalf("expected 2 disabled directions, got %+v err=%v", setRes, err)
	}

	// One-click AllowAllLocal clears local m1->m1 pair while preserving cross-machine m1->m2 rule.
	afterLocal, err := o.SetBotDirections(ctx, &localv1.SetBotDirectionsRequest{
		AllowAllLocal:  true,
		LocalMachineId: "m1",
	})
	if err != nil || len(afterLocal.Disabled) != 1 || afterLocal.Disabled[0].ToBotKey != "m:m2/codex" {
		t.Fatalf("AllowAllLocal mismatch: %+v err=%v", afterLocal, err)
	}
}

func TestOwnerChatCommands(t *testing.T) {
	o := newTestOwner(t)

	// #268c: Chat Commands enforce max 3 pinned commands.
	for i, name := range []string{"review", "tests", "changelog"} {
		_, err := o.SaveChatCommand(&localv1.SaveChatCommandRequest{
			Command: &localv1.ChatCommand{
				Name:         name,
				Prompt:       "Run " + name,
				Pinned:       true,
				SendDirectly: i%2 == 0,
			},
		})
		if err != nil {
			t.Fatalf("SaveChatCommand %s failed: %v", name, err)
		}
	}
	// 4th pinned command MUST fail with chat_command_pin_limit.
	_, err := o.SaveChatCommand(&localv1.SaveChatCommandRequest{
		Command: &localv1.ChatCommand{
			Name:   "fourth",
			Prompt: "Fourth pinned",
			Pinned: true,
		},
	})
	if err == nil || reason.Of(err) != "chat_command_pin_limit" {
		t.Fatalf("expected chat_command_pin_limit on 4th pin, got %v (reason=%q)", err, reason.Of(err))
	}
	// Unpinned 4th command succeeds!
	c4, err := o.SaveChatCommand(&localv1.SaveChatCommandRequest{
		Command: &localv1.ChatCommand{
			Name:   "fourth",
			Prompt: "Fourth unpinned",
			Pinned: false,
		},
	})
	if err != nil || c4.CommandId == "" {
		t.Fatalf("unpinned command should succeed: %+v err=%v", c4, err)
	}
	listed, err := o.ListChatCommands(&localv1.ListChatCommandsRequest{})
	if err != nil || len(listed.Commands) != 4 {
		t.Fatalf("expected 4 commands, got %d err=%v", len(listed.Commands), err)
	}
}

// 工单 #270 ④: what 团队协作画布 (#260) and 主控工单 (#261) kept goes with them when the profile opens; the rest stays.
func TestOwnerForgetsRetiredFeatureState(t *testing.T) {
	dir := t.TempDir()
	st, err := openStore(filepath.Join(dir, "owner.db"))
	if err != nil {
		t.Fatal(err)
	}
	for _, k := range retiredKeys {
		if err := st.set(k, []byte("[]")); err != nil {
			t.Fatal(err)
		}
	}
	if err := st.set(kAccount, []byte("someone")); err != nil {
		t.Fatal(err)
	}
	st.db.Close()

	o, err := openProfile(Config{DataDir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		o.st.db.Close()
		o.lock.Release()
	}()
	for _, k := range retiredKeys {
		if v, err := o.st.get(k); err != nil || v != nil {
			t.Errorf("%s still kept: %q err=%v", k, v, err)
		}
	}
	if v, _ := o.st.get(kAccount); string(v) != "someone" {
		t.Errorf("account = %q, want it kept", v)
	}
	// Nothing to forget is no error either.
	if err := o.load(); err != nil {
		t.Fatal(err)
	}
}
