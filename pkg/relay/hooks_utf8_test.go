package relay

import (
	"context"
	"testing"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// An event that can't be sealed (text not in UTF-8 fails proto's check) is
// the request's fault, not a moment's unavailability: InvalidArgument, so
// the gateway answers 400, not a 503 retried forever (工单 #297 条目 9).
func TestDeliverHookEventUnsealableIsInvalidArgument(t *testing.T) {
	s, pub := newTestServer(t)
	code, _ := s.SetupCode()
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	if _, err := pub.SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj}); err != nil {
		t.Fatal(err)
	}
	owner := s.SingleOwner()
	key := make([]byte, 32)
	key[0] = 9
	reg := &identityv1.InboxRegistration{OwnerId: owner, Inbox: "m_one", InboxPublicKey: key}
	body, _ := proto.Marshal(reg)
	if err := s.messageStore().PutRegistration(owner, "m_one", &identityv1.Signed{Type: identity.MessageType(reg), Body: body}); err != nil {
		t.Fatal(err)
	}
	const id = "msg_01jf0000000000000000000000"
	if err := s.DeliverHookEvent(owner, "m_one", id, &inboxv1.HookEvent{HookId: "hk_1", Text: "ok"}); err != nil {
		t.Fatalf("a good event: %v", err)
	}
	err := s.DeliverHookEvent(owner, "m_one", "msg_01jf0000000000000000000001", &inboxv1.HookEvent{HookId: "hk_1", Text: "\xb2\xbf\xca\xf0"})
	if connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("text not in UTF-8: %v (code %v), want InvalidArgument", err, connect.CodeOf(err))
	}
}
