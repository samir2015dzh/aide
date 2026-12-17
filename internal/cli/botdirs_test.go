package cli

import (
	"errors"
	"testing"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
)

// 工单 #297 条目 13: a bot directions policy that doesn't verify refuses
// every message between bots, never lets them all through; a machine's
// messages are not between bots.
func TestDirectionRefused(t *testing.T) {
	bot, other, machine := &inboxv1.Address{Inbox: "c_a"}, &inboxv1.Address{Inbox: "c_b", Session: "x"}, &inboxv1.Address{Inbox: "m_1"}
	if why := (&app{}).directionRefused(bot, other); why != "" {
		t.Fatalf("no policy: %s", why)
	}
	off := &app{botDirs: &identityv1.BotDirectionPolicy{Disabled: []*identityv1.BotDirection{{FromBotKey: "c:c_a", ToBotKey: "c:c_b"}}}}
	if off.directionRefused(bot, other) == "" || off.directionRefused(other, bot) != "" {
		t.Fatal("the policy's direction")
	}
	bad := &app{botDirsErr: errors.New("wrong owner")}
	if bad.directionRefused(bot, other) == "" {
		t.Fatal("a policy that doesn't verify let a message between bots through")
	}
	if why := bad.directionRefused(machine, bot); why != "" {
		t.Fatalf("a machine's message refused: %s", why)
	}
}
