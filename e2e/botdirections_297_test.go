package e2e

import (
	"context"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// 工单 #297 条目 13: the owner's bot directions hold where a message
// arrives too. One sent while its direction was on, still waiting when the
// owner turns it off, is refused, not handed to the agent; and a new one is
// refused before it goes.
func TestBotDirectionsHoldWhereMessagesArrive(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	helper := w.addAgent("helper", &localv1.GrantSpec{})
	var d sentDoc
	slowly(t, 30*time.Second, "helper reachable", func() bool {
		d, _ = sendMessage(t, w, w.cliEnv, 30*time.Second, "--to", "helper", "--message", "sent while allowed")
		return d.OK
	})
	l := listMessages(t, w, helper)
	if len(l.Messages) != 1 || l.Messages[0].ID != d.Message.ID {
		t.Fatalf("helper's inbox while allowed: %+v", l)
	}
	from, to := "c:"+l.Messages[0].From.Inbox, "c:"+d.Message.To

	if _, err := w.app.client.SetBotDirections(context.Background(), &localv1.SetBotDirectionsRequest{
		Disable: []*identityv1.BotDirection{{FromBotKey: from, ToBotKey: to}}}); err != nil {
		t.Fatal(err)
	}
	if l := listMessages(t, w, helper); len(l.Messages) != 0 {
		t.Fatalf("a message of a direction turned off, handed to the agent: %+v", l.Messages)
	}
	if d, r := sendMessage(t, w, w.cliEnv, 30*time.Second, "--to", "helper", "--message", "sent while off"); d.OK || d.Error == nil || d.Error.Kind != "direction_disabled" {
		t.Fatalf("sent while its direction is off: %+v", r)
	}
}
