package relay

import (
	"context"
	"log/slog"
	"net/http/httptest"
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// Regression tests for the concurrency audit of 2026-12-03 (工单 #239),
// pkg/relay part.

// setUpTestServer is a server set up with account "me" and its URL.
func setUpTestServer(t *testing.T) (*Server, relayv1connect.RelayPublicServiceClient, string, *relayv1.LogInResponse) {
	t.Helper()
	s, err := New(Config{DataDir: t.TempDir(), Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	hs := httptest.NewServer(s.Handler())
	t.Cleanup(func() { hs.Close(); s.Close() })
	pub := relayv1connect.NewRelayPublicServiceClient(hs.Client(), hs.URL)
	code, _ := s.SetupCode()
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	set, err := pub.SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	return s, pub, hs.URL, set
}

// #239 L-01: a device or a machine revoked while it is being admitted
// (once admit checked it, before it is registered) is not left connected,
// and a removed machine's cert is not written back.
func TestL01RevokedWhileAdmitted(t *testing.T) {
	for _, kind := range []relayv1.JoinKind{relayv1.JoinKind_JOIN_KIND_DEVICE, relayv1.JoinKind_JOIN_KIND_MACHINE} {
		t.Run(kind.String(), func(t *testing.T) {
			s, pub, url, set := setUpTestServer(t)
			ctx := context.Background()
			key, j := joiner(kind)
			res, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: j})
			if err != nil {
				t.Fatal(err)
			}
			creds := &identityv1.Credentials{RootChain: res.RootChain}
			role, rev := relayv1.Role_ROLE_OWNER, &identityv1.RevocationList{RevokedDeviceKeys: []string{identity.KeyID(key.Public())}}
			machineID := identity.MachineID(j.PublicKey)
			if kind == relayv1.JoinKind_JOIN_KIND_MACHINE {
				creds.Subject = &identityv1.Credentials_MachineCert{MachineCert: res.Credential}
				role, rev = relayv1.Role_ROLE_MACHINE, &identityv1.RevocationList{RevokedMachineIds: []string{machineID}}
			} else {
				creds.Subject = &identityv1.Credentials_DeviceCert{DeviceCert: res.Credential}
			}
			s.admitHook = func() {
				if err := s.ApplyRevocations(set.OwnerId, rev); err != nil {
					t.Error(err)
				}
			}
			d := &transport.Dialer{RelayURL: url, Role: role, Key: key, Credentials: func() *identityv1.Credentials { return creds }}
			if c, err := d.Dial(ctx); err == nil {
				select {
				case <-c.Done():
				case <-time.After(5 * time.Second):
					c.Close()
					t.Error("revoked while it was admitted, it stays connected")
				}
			}
			if certs, err := s.store.MachineCerts(set.OwnerId); err != nil || certs[machineID] != nil {
				t.Fatalf("the removed machine's cert is kept: %v", err)
			}
		})
	}
}

// #239 L-01, as chainChanged: an owner device whose root key leaves the
// root chain while it is being admitted is not left connected.
func TestL01RemovedFromChainWhileAdmitted(t *testing.T) {
	s, _, url, set := setUpTestServer(t)
	ctx := context.Background()
	ten, err := s.tenantFor(set.OwnerId)
	if err != nil {
		t.Fatal(err)
	}
	// A device from before accounts: its own root key in the root cert.
	serverKey, err := s.sqlite.ServerKey()
	if err != nil {
		t.Fatal(err)
	}
	rootKey, _ := identity.GenerateKey()
	devKey, _ := identity.GenerateKey()
	cur := ten.trust.Root()
	next, err := identity.Sign(&identityv1.RootCert{OwnerId: set.OwnerId, Version: cur.Version + 1, IssuedAt: timestamppb.Now(),
		RootKeys: append(cur.RootKeys, &identityv1.RootKey{PublicKey: identity.MarshalPublicKey(rootKey.Public()), Label: "old phone", Platform: "ios"})}, serverKey)
	if err != nil {
		t.Fatal(err)
	}
	chain := ten.trust.RootChain()
	chain.Certs = append(chain.Certs, next)
	if err := s.acceptRootChain(ten, chain); err != nil {
		t.Fatal(err)
	}
	dc, err := identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: set.OwnerId, DevicePublicKey: identity.MarshalPublicKey(devKey.Public()), Label: "old phone", IssuedAt: timestamppb.Now()}, rootKey)
	if err != nil {
		t.Fatal(err)
	}
	creds := &identityv1.Credentials{RootChain: chain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: dc}}
	s.admitHook = func() {
		if _, err := s.removeDevice(ten, identity.KeyID(rootKey.Public())); err != nil {
			t.Error(err)
		}
	}
	d := &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_OWNER, Key: devKey, Credentials: func() *identityv1.Credentials { return creds }}
	if c, err := d.Dial(ctx); err == nil {
		select {
		case <-c.Done():
		case <-time.After(5 * time.Second):
			c.Close()
			t.Fatal("removed from the root chain while it was admitted, it stays connected")
		}
	}
}
