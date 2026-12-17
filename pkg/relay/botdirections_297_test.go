package relay

import (
	"context"
	"testing"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// 工单 #297 条目 13: an older bot directions policy never replaces a newer
// one kept, even when the one kept no longer verifies (its device was let
// go): its time is still the one it was kept with.
func TestOlderBotDirectionsNotKept(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	devKey, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	dev, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	octx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_OWNER, deviceCert: dev.Credential})
	o := &ownerControl{s: s}
	policy := func(at time.Time) *identityv1.Signed {
		sp, err := identity.Sign(&identityv1.BotDirectionPolicy{OwnerId: set.OwnerId, IssuedAt: timestamppb.New(at)}, devKey)
		if err != nil {
			t.Fatal(err)
		}
		return sp
	}
	now := time.Now()
	newer := policy(now)
	// Kept with a device certificate that no longer verifies.
	if err := s.botDirectionStore().PutBotDirections(set.OwnerId, StoredCard{Card: newer, DeviceCert: &identityv1.Signed{}}); err != nil {
		t.Fatal(err)
	}
	_, err = o.PublishBotDirections(octx, &relayv1.PublishBotDirectionsRequest{BotDirections: &relayv1.BotDirections{Policy: policy(now.Add(-time.Hour))}})
	if connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("an older policy published: %v", err)
	}
	kept, _, _ := s.botDirectionStore().BotDirections(set.OwnerId)
	if !proto.Equal(kept.Card, newer) {
		t.Fatal("the older policy replaced the newer one")
	}
	// A newer one still replaces it.
	if _, err := o.PublishBotDirections(octx, &relayv1.PublishBotDirectionsRequest{BotDirections: &relayv1.BotDirections{Policy: policy(now.Add(time.Minute))}}); err != nil {
		t.Fatal(err)
	}
}
