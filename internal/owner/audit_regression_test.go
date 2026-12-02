package owner

import (
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

func TestClientsFromRejectsForgedGrantKeepsVerifiedExpired(t *testing.T) {
	root, err := identity.GenerateKey()
	if err != nil {
		t.Fatal(err)
	}
	attacker, err := identity.GenerateKey()
	if err != nil {
		t.Fatal(err)
	}
	rootSPKI := identity.MarshalPublicKey(root.Public())
	ownerID := identity.OwnerID(rootSPKI)
	rc, err := identity.Sign(&identityv1.RootCert{
		OwnerId:  ownerID,
		Version:  1,
		IssuedAt: timestamppb.Now(),
		RootKeys: []*identityv1.RootKey{{PublicKey: rootSPKI}},
	}, root)
	if err != nil {
		t.Fatal(err)
	}
	trust := identity.NewTrust(ownerID)
	if _, err := trust.AcceptRootChain(&identityv1.RootChain{Certs: []*identityv1.Signed{rc}}); err != nil {
		t.Fatal(err)
	}

	legitKey, _ := identity.GenerateKey()
	evilKey, _ := identity.GenerateKey()
	pubLegit := identity.MarshalPublicKey(legitKey.Public())
	pubEvil := identity.MarshalPublicKey(evilKey.Public())

	expiredGrant := &identityv1.Grant{
		GrantId:         "g_1",
		Version:         1,
		OwnerId:         ownerID,
		ClientId:        identity.ClientID(pubLegit),
		ClientPublicKey: pubLegit,
		ClientLabel:     "Legit",
		ExpiresAt:       timestamppb.New(time.Now().Add(-time.Hour)),
	}
	signedLegit, err := identity.Sign(expiredGrant, root)
	if err != nil {
		t.Fatal(err)
	}
	// Forged higher-version grant with attacker key signed by untrusted key.
	forgedGrant := &identityv1.Grant{
		GrantId:         "g_1",
		Version:         99,
		OwnerId:         ownerID,
		ClientId:        identity.ClientID(pubEvil),
		ClientPublicKey: pubEvil,
		ClientLabel:     "Evil",
		MachineIds:      []string{"*"},
		MachineExec:     true,
		ExpiresAt:       timestamppb.New(time.Now().Add(time.Hour)),
	}
	signedForged, err := identity.Sign(forgedGrant, attacker)
	if err != nil {
		t.Fatal(err)
	}
	res := &relayv1.ListClientsResponse{
		Clients: []*relayv1.ClientEntry{
			{Grant: signedLegit, Online: true},
			{Grant: signedForged, Online: true},
		},
	}
	got := clientsFrom(res, ownerID, trust, nil)
	if len(got) != 1 {
		t.Fatalf("clientsFrom returned %d clients, want 1: %+v", len(got), got)
	}
	if got[0].ClientId != expiredGrant.ClientId || got[0].GrantVersion != 1 || got[0].Online {
		t.Fatalf("clientsFrom accepted forged grant or failed expiry check: %+v", got[0])
	}
}
