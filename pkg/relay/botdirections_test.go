package relay

import (
	"testing"

	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

func TestBotDirectionsPolicyAndStore(t *testing.T) {
	root, err := identity.GenerateKey()
	if err != nil {
		t.Fatal(err)
	}
	dev, err := identity.GenerateKey()
	if err != nil {
		t.Fatal(err)
	}
	ownerID := identity.OwnerID(identity.MarshalPublicKey(root.Public()))
	rc, err := identity.Sign(&identityv1.RootCert{
		OwnerId:  ownerID,
		Version:  1,
		IssuedAt: timestamppb.Now(),
		RootKeys: []*identityv1.RootKey{{PublicKey: identity.MarshalPublicKey(root.Public())}},
	}, root)
	if err != nil {
		t.Fatal(err)
	}
	dc, err := identity.Sign(&identityv1.OwnerDeviceCert{
		OwnerId:         ownerID,
		DevicePublicKey: identity.MarshalPublicKey(dev.Public()),
		IssuedAt:        timestamppb.Now(),
	}, root)
	if err != nil {
		t.Fatal(err)
	}
	trust := identity.NewTrust(ownerID)
	if _, err := trust.AcceptRootChain(&identityv1.RootChain{Certs: []*identityv1.Signed{rc}}); err != nil {
		t.Fatal(err)
	}

	// Default nil policy preserves Aide's open allow-all default (#257).
	if !identity.IsBotDirectionAllowed(nil, "m:m1/claude", "m:m2/codex") {
		t.Fatal("nil policy should allow all directions by default")
	}

	pol := &identityv1.BotDirectionPolicy{
		OwnerId:  ownerID,
		IssuedAt: timestamppb.Now(),
		Disabled: []*identityv1.BotDirection{
			{FromBotKey: "m:m1/claude", ToBotKey: "m:m2/codex"},
		},
	}
	signed, err := identity.Sign(pol, dev)
	if err != nil {
		t.Fatal(err)
	}
	verified, err := trust.VerifyBotDirections(signed, dc)
	if err != nil {
		t.Fatalf("VerifyBotDirections failed: %v", err)
	}
	if identity.IsBotDirectionAllowed(verified, "m:m1/claude", "m:m2/codex") {
		t.Fatal("disabled direction m1/claude -> m2/codex should be blocked")
	}
	// Reverse direction remains open unless explicitly disabled!
	if !identity.IsBotDirectionAllowed(verified, "m:m2/codex", "m:m1/claude") {
		t.Fatal("reverse direction m2/codex -> m1/claude should remain allowed")
	}

	// Verify memoryMessages store persistence.
	mm := &memoryMessages{}
	if err := mm.PutBotDirections(ownerID, StoredCard{Card: signed, DeviceCert: dc}); err != nil {
		t.Fatalf("PutBotDirections: %v", err)
	}
	got, ok, err := mm.BotDirections(ownerID)
	if err != nil || !ok || got.Card == nil {
		t.Fatalf("BotDirections: got=%v ok=%v err=%v", got, ok, err)
	}
	v2, err := trust.VerifyBotDirections(got.Card, got.DeviceCert)
	if err != nil || len(v2.Disabled) != 1 {
		t.Fatalf("stored policy mismatch: %v %v", v2, err)
	}
}
