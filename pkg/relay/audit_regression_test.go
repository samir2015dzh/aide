package relay

import (
	"context"
	"fmt"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

func TestConcurrentApplyRevocationsNoLostUpdate(t *testing.T) {
	s, pub := newTestServer(t)
	ctx := context.Background()
	code, _ := s.SetupCode()
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	set, err := pub.SetUp(ctx, &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}

	const n = 12
	var wg sync.WaitGroup
	errs := make(chan error, n)
	for i := range n {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			if err := s.ApplyRevocations(set.OwnerId, &identityv1.RevocationList{
				RevokedGrantIds: []string{fmt.Sprintf("g_%d", i)},
			}); err != nil {
				errs <- err
			}
		}(i)
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Fatalf("ApplyRevocations: %v", err)
	}

	rev, err := s.store.Revocations(set.OwnerId)
	if err != nil {
		t.Fatal(err)
	}
	got := setOf(rev.RevokedGrantIds)
	for i := range n {
		id := fmt.Sprintf("g_%d", i)
		if !got[id] {
			t.Fatalf("lost concurrent revocation %s (have %v)", id, rev.RevokedGrantIds)
		}
	}
}

func TestRevokedDevicePushTargetPruned(t *testing.T) {
	s, pub := newTestServer(t)
	ctx := context.Background()
	code, _ := s.SetupCode()
	devKey, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	set, err := pub.SetUp(ctx, &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	ten, err := s.tenantFor(set.OwnerId)
	if err != nil {
		t.Fatal(err)
	}
	reg := &identityv1.PushRegistration{
		OwnerId:         set.OwnerId,
		DevicePublicKey: identity.MarshalPublicKey(devKey.Public()),
		Token:           "apns-token-1",
		Environment:     "production",
		NoticePublicKey: make([]byte, 32),
		Kinds:           []string{"question"},
	}
	signedReg, err := identity.Sign(reg, devKey)
	if err != nil {
		t.Fatal(err)
	}
	keyID := identity.KeyID(devKey.Public())
	if err := s.pushStore().PutPushTarget(set.OwnerId, keyID, &relayv1.PushTarget{
		Registration: signedReg,
		DeviceCert:   set.Credential,
	}); err != nil {
		t.Fatal(err)
	}
	if got := s.pushTargets(ten); len(got) != 1 {
		t.Fatalf("before revocation: %d push targets, want 1", len(got))
	}

	if err := s.ApplyRevocations(set.OwnerId, &identityv1.RevocationList{
		RevokedDeviceKeys: []string{keyID},
	}); err != nil {
		t.Fatal(err)
	}
	if got := s.pushTargets(ten); len(got) != 0 {
		t.Fatalf("after revocation: %d push targets, want 0", len(got))
	}
}

func TestEraseOwnerClearsBoundaryPolicy(t *testing.T) {
	s, pub := newTestServer(t)
	ctx := context.Background()
	code, _ := s.SetupCode()
	devKey, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	set, err := pub.SetUp(ctx, &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	pol, err := identity.Sign(&identityv1.BoundaryPolicy{OwnerId: set.OwnerId, IssuedAt: timestamppb.Now()}, devKey)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.sqlite.PutBoundary(set.OwnerId, StoredCard{Card: pol, DeviceCert: set.Credential}); err != nil {
		t.Fatal(err)
	}
	if _, ok, err := s.sqlite.Boundary(set.OwnerId); err != nil || !ok {
		t.Fatalf("stored boundary missing: ok=%v err=%v", ok, err)
	}
	order, err := identity.Sign(&identityv1.EraseOrder{OwnerId: set.OwnerId, EraseId: "e1"}, devKey)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.sqlite.EraseOwner(set.OwnerId, "e1", order, set.RootChain, time.Now()); err != nil {
		t.Fatal(err)
	}
	if _, ok, err := s.sqlite.Boundary(set.OwnerId); err != nil || ok {
		t.Fatalf("boundary persisted after EraseOwner: ok=%v err=%v", ok, err)
	}
}

func TestGrantExpiredCheck(t *testing.T) {
	now := time.Now()
	live := &identity.Subject{Kind: identity.SubjectClient, Grant: &identityv1.Grant{ExpiresAt: timestamppb.New(now.Add(time.Hour))}}
	if grantExpired(live, now) {
		t.Fatal("live grant reported expired")
	}
	expired := &identity.Subject{Kind: identity.SubjectClient, Grant: &identityv1.Grant{ExpiresAt: timestamppb.New(now.Add(-time.Hour))}}
	if !grantExpired(expired, now) {
		t.Fatal("expired grant reported live")
	}
}

func TestTruncateUTF8PreservesValidUTF8(t *testing.T) {
	s := strings.Repeat("中", 30) // 90 bytes
	got := truncateUTF8(s, 64)
	if len(got) > 64 || !utf8.ValidString(got) || len(got) != 63 {
		t.Fatalf("truncateUTF8(90B Chinese, 64) = %q (len=%d, valid=%v)", got, len(got), utf8.ValidString(got))
	}
}
