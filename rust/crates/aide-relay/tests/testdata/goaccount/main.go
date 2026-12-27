// Command goaccount is the Go end of aide-relay's account tests
// (rust/crates/aide-relay/tests/account.rs): an owner's device, machines and
// agents that set a relay up with its setup code and log in to it as the
// apps do (the public service, internal/machine's checks of the answer, a
// device's control calls over pkg/transport), and check every answer, the
// refusals word for word. Run with -go DIR it does the same against the Go
// relay on that data directory first, so what it checks is what Go does.
// It exits 0 when all went as it should.
//
//	goaccount [-go DIR] [-url URL] scenario CODE STATE   set up, log in, sign, sign out
//	goaccount [-go DIR] [-url URL] verify STATE PASSWORD  log in again on a relay set up before
//	goaccount [-go DIR] [-url URL] login PASSWORD         an agent logs in to account "owner"
//	goaccount [-go DIR] [-url URL] setup CODE             one SetUp: prints "ok" or "code: message"
//	goaccount old DIR                                     a relay.db from before accounts
//	goaccount [-go DIR] [-url URL] old-login DIR          its first login, converting it
//
// CODE "-" is the Go relay's own setup code (with -go).
package main

import (
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdsa"
	"crypto/rand"
	"crypto/sha256"
	"crypto/x509"
	"database/sql"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"time"

	"connectrpc.com/connect"
	"golang.org/x/crypto/argon2"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"
	_ "modernc.org/sqlite"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/legacy"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// State is what a scenario leaves for verify: the device that stays
// logged in.
type State struct {
	OwnerID    string `json:"owner_id"`
	Chain      []byte `json:"chain"`
	DeviceKey  []byte `json:"device_key"` // PKCS#8
	DeviceCert []byte `json:"device_cert"`
}

var url string

func pub() relayv1connect.RelayPublicServiceClient {
	return relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, url)
}

// pubFrom is pub, its calls from another loopback address: the relay
// limits logins per address.
func pubFrom(ip string) relayv1connect.RelayPublicServiceClient {
	d := &net.Dialer{LocalAddr: &net.TCPAddr{IP: net.ParseIP(ip)}}
	hc := &http.Client{Transport: &http.Transport{DialContext: d.DialContext}}
	return relayv1connect.NewRelayPublicServiceClient(hc, url)
}

func newKey() *identity.SoftwareKey {
	k, err := identity.GenerateKey()
	if err != nil {
		panic(err)
	}
	return k
}

func spki(k *identity.SoftwareKey) []byte { return identity.MarshalPublicKey(k.Public()) }

func joiner(kind relayv1.JoinKind, label string) (*identity.SoftwareKey, *relayv1.Joiner) {
	k := newKey()
	return k, &relayv1.Joiner{Kind: kind, PublicKey: spki(k), Label: label, Platform: "linux"}
}

// expect checks that err is code with message msg.
func expect(what string, err error, code connect.Code, msg string) error {
	var ce *connect.Error
	if !errors.As(err, &ce) || ce.Code() != code || ce.Message() != msg {
		return fmt.Errorf("%s: %v, want %v %q", what, err, code, msg)
	}
	return nil
}

// refused is expect for what a call returns.
func refused(what string, code connect.Code, msg string) func(any, error) error {
	return func(_ any, err error) error { return expect(what, err, code, msg) }
}

func dialOwner(ctx context.Context, key *identity.SoftwareKey, chain *identityv1.RootChain, cert *identityv1.Signed) (*transport.RelayConn, relayv1connect.OwnerControlServiceClient, error) {
	creds := &identityv1.Credentials{RootChain: chain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: cert}}
	d := &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_OWNER, Key: key, Credentials: func() *identityv1.Credentials { return creds }}
	c, err := d.Dial(ctx)
	if err != nil {
		return nil, nil, fmt.Errorf("owner device: %w", err)
	}
	hc, err := c.Control()
	if err != nil {
		c.Close()
		return nil, nil, err
	}
	return c, relayv1connect.NewOwnerControlServiceClient(hc, "http://relay", transport.ClientNoCompression), nil
}

func dialMachine(ctx context.Context, key *identity.SoftwareKey, chain *identityv1.RootChain, cert *identityv1.Signed) (*transport.RelayConn, relayv1connect.MachineControlServiceClient, error) {
	creds := &identityv1.Credentials{RootChain: chain, Subject: &identityv1.Credentials_MachineCert{MachineCert: cert}}
	d := &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_MACHINE, Key: key, Credentials: func() *identityv1.Credentials { return creds }}
	c, err := d.Dial(ctx)
	if err != nil {
		return nil, nil, fmt.Errorf("machine: %w", err)
	}
	hc, err := c.Control()
	if err != nil {
		c.Close()
		return nil, nil, err
	}
	return c, relayv1connect.NewMachineControlServiceClient(hc, "http://relay", transport.ClientNoCompression), nil
}

func unsigned(m proto.Message) *relayv1.Unsigned {
	b, _ := proto.Marshal(m)
	return &relayv1.Unsigned{Type: identity.MessageType(m), Body: b}
}

func logIn(ctx context.Context, account, password string, j *relayv1.Joiner) (*relayv1.LogInResponse, error) {
	return machine.LogInTo(ctx, http.DefaultClient, url, account, password, j)
}

// scenario is relay/account_test.go's TestAccountLogIn and
// TestAccountSignsAndSignsOut, through the apps' own calls.
func scenario(code, statePath string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 120*time.Second)
	defer cancel()
	p := pub()
	if info, err := p.GetInfo(ctx, &relayv1.GetInfoRequest{}); err != nil || info.Claimed {
		return fmt.Errorf("info before setup: %v %v", info, err)
	}
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE, "x")
	if err := refused("a login before setup", connect.CodeFailedPrecondition, "this server is not set up yet: set it up with the setup code it printed")(p.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: dj})); err != nil {
		return err
	}
	for _, c := range []struct {
		what string
		req  *relayv1.SetUpRequest
		code connect.Code
		msg  string
	}{
		{"a wrong setup code", &relayv1.SetUpRequest{SetupCode: "WRONG", Account: "me", Password: "correct horse", Joiner: dj}, connect.CodePermissionDenied, "wrong setup code"},
		{"a short password", &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "short", Joiner: dj}, connect.CodeInvalidArgument, "the password needs at least 8 characters"},
		{"the account as password", &relayv1.SetUpRequest{SetupCode: code, Account: "Password1", Password: " password1 ", Joiner: dj}, connect.CodeInvalidArgument, "the password can't be the account name"},
		{"no joiner", &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse"}, connect.CodeInvalidArgument, "say what logs in"},
		{"a joiner without a key", &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_DEVICE}}, connect.CodeInvalidArgument, "its key: asn1: syntax error: sequence truncated"},
	} {
		_, err := p.SetUp(ctx, c.req)
		if err := expect(c.what, err, c.code, c.msg); err != nil {
			return err
		}
	}

	// Set up, as the app does with its own machine.
	keepKey, keep := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE, "phone")
	ownMachine := newKey()
	keep.MachinePublicKey, keep.MachineName = spki(ownMachine), "pc"
	set, err := p.SetUp(ctx, &relayv1.SetUpRequest{SetupCode: " " + code + " ", Account: " Me ", Password: "correct horse", Joiner: keep})
	if err != nil {
		return fmt.Errorf("setup: %w", err)
	}
	if err := machine.CheckLogIn(set, keep); err != nil {
		return fmt.Errorf("setup: %w", err)
	}
	if set.Account != "me" || set.MachineName != "pc" {
		return fmt.Errorf("setup: %v", set)
	}
	trust := identity.NewTrust(set.OwnerId)
	if _, err := trust.AcceptRootChain(set.RootChain); err != nil || len(trust.Root().RootKeys) != 1 ||
		trust.Root().RootKeys[0].Platform != relay.ServerKeyPlatform || trust.Root().RootKeys[0].Label != relay.ServerKeyLabel {
		return fmt.Errorf("the root chain: %v %v", trust.Root(), err)
	}
	if info, err := p.GetInfo(ctx, &relayv1.GetInfoRequest{}); err != nil || !info.Claimed || info.OwnerId != set.OwnerId {
		return fmt.Errorf("info after setup: %v %v", info, err)
	}
	if err := refused("a second setup", connect.CodeAlreadyExists, "this server is set up already: log in with its account")(p.SetUp(ctx, &relayv1.SetUpRequest{SetupCode: code, Account: "evil", Password: "evil password", Joiner: dj})); err != nil {
		return err
	}

	// A device, a machine whose name another has, an agent.
	otherKey, other := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE, "")
	other.Hostname = "laptop"
	ores, err := logIn(ctx, "ME", "correct horse", other)
	if err != nil {
		return fmt.Errorf("another device: %w", err)
	}
	dc := &identityv1.OwnerDeviceCert{}
	identity.Unverified(ores.Credential, dc)
	if dc.Label != "laptop" {
		return fmt.Errorf("a device named by its host: %v", dc)
	}
	boxKey, box := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE, "box")
	bres, err := logIn(ctx, "me", "correct horse", box)
	if err != nil || bres.MachineName != "box" {
		return fmt.Errorf("a machine: %v %v", bres, err)
	}
	bconn, bctl, err := dialMachine(ctx, boxKey, bres.RootChain, bres.Credential)
	if err != nil {
		return err
	}
	defer bconn.Close()
	if _, err := bctl.ReportStatus(ctx, &relayv1.ReportStatusRequest{Name: "box"}); err != nil {
		return fmt.Errorf("report status: %w", err)
	}
	_, box2 := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE, " box ")
	if res, err := logIn(ctx, "me", "correct horse", box2); err != nil || res.MachineName != "box-2" {
		return fmt.Errorf("a machine named as another: %v %v", res, err)
	}
	_, agent := joiner(relayv1.JoinKind_JOIN_KIND_AGENT, "")
	ares, err := logIn(ctx, "me", "correct horse", agent)
	if err != nil {
		return fmt.Errorf("an agent: %w", err)
	}
	g, _, err := trust.VerifyGrant(ares.Credential, time.Now())
	if err != nil || !identity.Allows(g.MachineIds, "m_any") || !identity.Allows(g.ProjectIds, "p") || !identity.Allows(g.Agents, "claude") ||
		g.TaskVisibility != identityv1.TaskVisibility_TASK_VISIBILITY_OWN || g.ClientLabel != "agent" || g.Version != 1 ||
		!g.ExpiresAt.AsTime().Equal(identity.NoExpiry) || len(g.GrantId) != 28 {
		return fmt.Errorf("the agent's grant: %v %v", g, err)
	}
	if err := refused("a machine with a machine", connect.CodeInvalidArgument, "only a device brings a machine of its own")(p.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_MACHINE, PublicKey: spki(newKey()), MachinePublicKey: spki(newKey())}})); err != nil {
		return err
	}

	// The device: signing, the account, the device list.
	conn, o, err := dialOwner(ctx, keepKey, set.RootChain, set.Credential)
	if err != nil {
		return err
	}
	defer conn.Close()
	mk := newKey()
	signed, err := o.Sign(ctx, &relayv1.SignRequest{Messages: []*relayv1.Unsigned{unsigned(&identityv1.MachineCert{OwnerId: set.OwnerId, MachineId: identity.MachineID(spki(mk)), MachinePublicKey: spki(mk)})}})
	if err != nil || len(signed.Signed) != 1 {
		return fmt.Errorf("sign a machine cert: %v %v", signed, err)
	}
	if _, _, err := trust.VerifyMachineCert(signed.Signed[0]); err != nil {
		return err
	}
	rc := &identityv1.RootCert{OwnerId: set.OwnerId, Version: 9}
	for name, c := range map[string]struct {
		u   *relayv1.Unsigned
		msg string
	}{
		"another owner's": {unsigned(&identityv1.Grant{OwnerId: "o_other", GrantId: "g"}), "that is for another owner"},
		"a root cert":     {unsigned(rc), "the server does not sign " + identity.MessageType(rc)},
	} {
		_, err := o.Sign(ctx, &relayv1.SignRequest{Messages: []*relayv1.Unsigned{c.u}})
		if err := expect(name, err, connect.CodeInvalidArgument, c.msg); err != nil {
			return err
		}
	}
	if l, err := o.GetLogin(ctx, &relayv1.GetLoginRequest{}); err != nil || l.Account != "me" || l.Convert || l.Off {
		return fmt.Errorf("get login: %v %v", l, err)
	}
	devs, err := o.ListDevices(ctx, &relayv1.ListDevicesRequest{})
	if err != nil {
		return err
	}
	var listed []string
	for _, d := range devs.Devices {
		listed = append(listed, fmt.Sprintf("%s %s %s online=%v legacy=%v at=%v", d.KeyId, d.Label, d.Platform, d.Online, d.Legacy, d.LoggedInAt.IsValid()))
	}
	slices.Sort(listed)
	want := []string{
		identity.KeyID(keepKey.Public()) + " phone linux online=true legacy=false at=true",
		identity.KeyID(otherKey.Public()) + " laptop linux online=false legacy=false at=true",
	}
	slices.Sort(want)
	if !slices.Equal(listed, want) {
		return fmt.Errorf("the devices: %q, want %q", listed, want)
	}

	// A new password signs out the other device and the agent; the device
	// that changed it and the machines stay.
	if err := refused("a wrong current password", connect.CodePermissionDenied, "the current password is wrong")(o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "wrong", NewPassword: "a new password"})); err != nil {
		return err
	}
	if err := refused("a short new password", connect.CodeInvalidArgument, "the password needs at least 8 characters")(o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "correct horse", NewPassword: "short"})); err != nil {
		return err
	}
	ch, err := o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "correct horse", NewPassword: "a new password", DeviceKey: identity.KeyID(keepKey.Public())})
	if err != nil || ch.SignedOut != 2 || ch.Account != "me" {
		return fmt.Errorf("a new password: %v %v", ch, err)
	}
	if err := refused("the old password", connect.CodePermissionDenied, "wrong account or password")(p.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: agent})); err != nil {
		return err
	}
	if _, err := logIn(ctx, "me", "a new password", agent); err != nil {
		return fmt.Errorf("the new password: %w", err)
	}
	// The machine stays: it reports again.
	if _, err := bctl.ReportStatus(ctx, &relayv1.ReportStatusRequest{Name: "box"}); err != nil {
		return fmt.Errorf("the machine after a new password: %w", err)
	}
	// Renamed, the account is the new name.
	if ch, err := o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "a new password", Account: " Owner "}); err != nil || ch.Account != "owner" || ch.SignedOut != 0 {
		return fmt.Errorf("a new account name: %v %v", ch, err)
	}
	if err := refused("a bad account name", connect.CodeInvalidArgument, "the account name is at most 64 characters, without spaces or slashes")(o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "a new password", Account: "a/b"})); err != nil {
		return err
	}

	// Signing a device out from another removes its own machine too.
	thirdKey, third := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE, "tablet")
	tk := newKey()
	third.MachinePublicKey = spki(tk)
	tres, err := logIn(ctx, "owner", "a new password", third)
	if err != nil || tres.MachineName != "tablet" {
		return fmt.Errorf("a third device: %v %v", tres, err)
	}
	if err := refused("a device signing itself out", connect.CodeInvalidArgument, "sign this device out from another of your devices")(o.RemoveDevice(ctx, &relayv1.RemoveDeviceRequest{KeyId: identity.KeyID(keepKey.Public())})); err != nil {
		return err
	}
	if err := refused("no such device", connect.CodeNotFound, "no such device")(o.RemoveDevice(ctx, &relayv1.RemoveDeviceRequest{KeyId: "nothing"})); err != nil {
		return err
	}
	if _, err := o.RemoveDevice(ctx, &relayv1.RemoveDeviceRequest{KeyId: identity.KeyID(thirdKey.Public())}); err != nil {
		return fmt.Errorf("remove a device: %w", err)
	}
	// Its machine is removed: it can't log in under that key again.
	tm := &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_MACHINE, PublicKey: spki(tk), Label: "tablet"}
	if err := refused("a removed machine", connect.CodeFailedPrecondition, "this machine was removed by its owner; erase it here (aided erase), then log it in again: it comes back under a new key")(p.LogIn(ctx, &relayv1.LogInRequest{Account: "owner", Password: "a new password", Joiner: tm})); err != nil {
		return err
	}
	devs, err = o.ListDevices(ctx, &relayv1.ListDevicesRequest{})
	if err != nil {
		return err
	}
	if len(devs.Devices) != 1 || devs.Devices[0].KeyId != identity.KeyID(keepKey.Public()) {
		return fmt.Errorf("the devices after signing out: %v", devs)
	}

	// Logging in turned off, and on again.
	if _, err := o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "a new password", Off: true}); err != nil {
		return err
	}
	if l, err := o.GetLogin(ctx, &relayv1.GetLoginRequest{}); err != nil || !l.Off || l.Account != "owner" {
		return fmt.Errorf("get login, off: %v %v", l, err)
	}
	if err := refused("logging in off", connect.CodeFailedPrecondition, "logging in is turned off for this account; turn it on from a device that is logged in")(p.LogIn(ctx, &relayv1.LogInRequest{Account: "owner", Password: "a new password", Joiner: agent})); err != nil {
		return err
	}
	if _, err := o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "a new password"}); err != nil {
		return err
	}

	b, _ := proto.Marshal(set.RootChain)
	cb, _ := proto.Marshal(set.Credential)
	kb, _ := x509.MarshalPKCS8PrivateKey(keepKey.Key)
	sb, _ := json.Marshal(State{OwnerID: set.OwnerId, Chain: b, DeviceKey: kb, DeviceCert: cb})
	if err := os.WriteFile(statePath, sb, 0o600); err != nil {
		return err
	}

	// At most 20 logins a minute from one address.
	p3 := pubFrom("127.0.0.3")
	for i := range 20 {
		if err := refused(fmt.Sprintf("login %d", i), connect.CodeInvalidArgument, "say what logs in")(p3.LogIn(ctx, &relayv1.LogInRequest{Account: "owner", Password: "a new password"})); err != nil {
			return err
		}
	}
	if err := refused("too many logins", connect.CodeResourceExhausted, "too many attempts; wait a minute")(p3.LogIn(ctx, &relayv1.LogInRequest{Account: "owner", Password: "a new password"})); err != nil {
		return err
	}

	// Guessing: refused alike, then locked, from any address. (The last: it
	// locks the account for a minute.)
	p2 := pubFrom("127.0.0.2")
	for i := range 5 {
		if err := refused(fmt.Sprintf("guess %d", i), connect.CodePermissionDenied, "wrong account or password")(p2.LogIn(ctx, &relayv1.LogInRequest{Account: "owner", Password: "guess", Joiner: agent})); err != nil {
			return err
		}
	}
	if err := refused("locked", connect.CodeResourceExhausted, "too many wrong passwords; try again in 1 minutes")(pubFrom("127.0.0.4").LogIn(ctx, &relayv1.LogInRequest{Account: "owner", Password: "a new password", Joiner: agent})); err != nil {
		return err
	}
	if err := refused("set login, locked", connect.CodeResourceExhausted, "too many wrong passwords; try again in 1 minutes")(o.SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "a new password", Off: true})); err != nil {
		return err
	}
	return nil
}

// verify logs in on a relay set up before (maybe by the other relay): the
// password kept, the server's key, the device it signed.
func verify(statePath, password string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	b, err := os.ReadFile(statePath)
	if err != nil {
		return err
	}
	var st State
	if err := json.Unmarshal(b, &st); err != nil {
		return err
	}
	_, agent := joiner(relayv1.JoinKind_JOIN_KIND_AGENT, "after")
	res, err := logIn(ctx, "owner", password, agent)
	if err != nil {
		return fmt.Errorf("log in: %w", err)
	}
	if res.OwnerId != st.OwnerID || res.Account != "owner" {
		return fmt.Errorf("log in: %v", res)
	}
	k, err := x509.ParsePKCS8PrivateKey(st.DeviceKey)
	if err != nil {
		return err
	}
	cert := &identityv1.Signed{}
	if err := proto.Unmarshal(st.DeviceCert, cert); err != nil {
		return err
	}
	dk := &identity.SoftwareKey{Key: k.(*ecdsa.PrivateKey)}
	conn, o, err := dialOwner(ctx, dk, res.RootChain, cert)
	if err != nil {
		return err
	}
	defer conn.Close()
	devs, err := o.ListDevices(ctx, &relayv1.ListDevicesRequest{})
	if err != nil || len(devs.Devices) != 1 || devs.Devices[0].KeyId != identity.KeyID(dk.Public()) || !devs.Devices[0].Online {
		return fmt.Errorf("the devices: %v %v", devs, err)
	}
	trust := identity.NewTrust(st.OwnerID)
	if _, err := trust.AcceptRootChain(res.RootChain); err != nil {
		return err
	}
	signed, err := o.Sign(ctx, &relayv1.SignRequest{Messages: []*relayv1.Unsigned{unsigned(&identityv1.AdminCommand{OwnerId: st.OwnerID, TargetMachineId: "m_x"})}})
	if err != nil || len(signed.Signed) != 1 {
		return fmt.Errorf("sign: %v %v", signed, err)
	}
	if err := identity.VerifyWith(signed.Signed[0], mustServerKey(trust), &identityv1.AdminCommand{}); err != nil {
		return fmt.Errorf("the signed command: %w", err)
	}
	if l, err := o.GetLogin(ctx, &relayv1.GetLoginRequest{}); err != nil || l.Account != "owner" || l.Off {
		return fmt.Errorf("get login: %v %v", l, err)
	}
	return nil
}

// login logs an agent in to account "owner".
func login(password string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	_, agent := joiner(relayv1.JoinKind_JOIN_KIND_AGENT, "")
	_, err := logIn(ctx, "owner", password, agent)
	return err
}

func mustServerKey(t *identity.Trust) *ecdsa.PublicKey {
	for _, rk := range t.Root().RootKeys {
		if rk.Platform == relay.ServerKeyPlatform {
			pk, err := identity.ParsePublicKey(rk.PublicKey)
			if err != nil {
				panic(err)
			}
			return pk
		}
	}
	panic("no server key in the root cert")
}

func trySetup(code string) error {
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE, "x")
	_, err := pub().SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	var ce *connect.Error
	switch {
	case err == nil:
		fmt.Println("ok")
	case errors.As(err, &ce):
		fmt.Printf("%v: %s\n", ce.Code(), ce.Message())
	default:
		return err
	}
	return nil
}

// Old is what old writes for old-login: an agent and a machine the password
// key had signed.
type Old struct {
	OwnerID  string `json:"owner_id"`
	ClientID string `json:"client_id"`
	Machine  string `json:"machine"`
}

// old writes into dir the relay.db of a server set up before accounts,
// with a password login (relay/account_test.go's
// TestAccountFromAnOldPasswordLogin): the password key, a root key, sealed
// by the password, for account "me", password "correct horse".
func old(dir string) error {
	device, passwordKey := newKey(), newKey()
	dspki, pspki := spki(device), spki(passwordKey)
	ownerID := identity.OwnerID(dspki)
	v1, _ := identity.Sign(&identityv1.RootCert{OwnerId: ownerID, Version: 1, RootKeys: []*identityv1.RootKey{{PublicKey: dspki, Label: "pc", Platform: "windows"}}}, device)
	v2, _ := identity.Sign(&identityv1.RootCert{OwnerId: ownerID, Version: 2, RootKeys: []*identityv1.RootKey{{PublicKey: dspki, Label: "pc", Platform: "windows"},
		{PublicKey: pspki, Label: "账号密码登录", Platform: "password"}}}, device)
	chain := &identityv1.RootChain{Certs: []*identityv1.Signed{v1, v2}}
	salt := make([]byte, 16)
	rand.Read(salt)
	derived := argon2.IDKey([]byte("correct horse"), salt, 1, 8*1024, 1, 64)
	verifier := sha256.Sum256(derived[:32])
	block, _ := aes.NewCipher(derived[32:])
	gcm, _ := cipher.NewGCM(block)
	nonce := make([]byte, gcm.NonceSize())
	rand.Read(nonce)
	der, _ := x509.MarshalPKCS8PrivateKey(passwordKey.Key)
	sealed := gcm.Seal(nil, nonce, der, append([]byte(legacy.PasswordKey+ownerID+"\x00"), pspki...))
	ol := &relayv1.OldPasswordLogin{Account: "me", Kdf: &relayv1.OldPasswordLogin_Kdf{Salt: salt, Time: 1, MemoryKib: 8 * 1024, Threads: 1},
		Verifier: verifier[:], Nonce: nonce, SealedKey: sealed, PublicKey: pspki}
	aspki := spki(newKey())
	grant := &identityv1.Grant{OwnerId: ownerID, GrantId: "g_old", Version: 1, ClientId: identity.ClientID(aspki), ClientPublicKey: aspki,
		MachineIds: []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"}, ExpiresAt: timestamppb.New(identity.NoExpiry)}
	sg, _ := identity.Sign(grant, passwordKey)
	mspki := spki(newKey())
	mid := identity.MachineID(mspki)
	nc, _ := identity.Sign(&identityv1.MachineCert{OwnerId: ownerID, MachineId: mid, MachinePublicKey: mspki}, passwordKey)
	path := filepath.Join(dir, "relay.db")
	st, err := relay.OpenStore(path)
	if err != nil {
		return err
	}
	if err := st.SaveSetup(ownerID, chain, nil, nil); err != nil {
		return err
	}
	if err := st.PutGrant(ownerID, grant, sg); err != nil {
		return err
	}
	if err := st.PutMachineCert(ownerID, mid, nc); err != nil {
		return err
	}
	st.Close()
	db, err := sql.Open("sqlite", path)
	if err != nil {
		return err
	}
	defer db.Close()
	b, _ := proto.Marshal(ol)
	if _, err := db.Exec(`INSERT INTO meta(key,value) VALUES('password_login',?)`, b); err != nil {
		return err
	}
	ob, _ := json.Marshal(Old{OwnerID: ownerID, ClientID: identity.ClientID(aspki), Machine: mid})
	return os.WriteFile(filepath.Join(dir, "old.json"), ob, 0o600)
}

// oldLogin is the first logins on old's relay: refused for a wrong
// password, converting it for the right one, the root cert then without the
// password key and with the server's.
func oldLogin(dir string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	b, err := os.ReadFile(filepath.Join(dir, "old.json"))
	if err != nil {
		return err
	}
	var o Old
	if err := json.Unmarshal(b, &o); err != nil {
		return err
	}
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE, "x")
	if err := refused("a wrong password before converting", connect.CodePermissionDenied, "wrong account or password")(pub().LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "wrong password", Joiner: dj})); err != nil {
		return err
	}
	if err := refused("a wrong account before converting", connect.CodePermissionDenied, "wrong account or password")(pub().LogIn(ctx, &relayv1.LogInRequest{Account: "you", Password: "correct horse", Joiner: dj})); err != nil {
		return err
	}
	res, err := logIn(ctx, "Me", "correct horse", dj)
	if err != nil {
		return fmt.Errorf("the first login: %w", err)
	}
	trust := identity.NewTrust(o.OwnerID)
	if _, err := trust.AcceptRootChain(res.RootChain); err != nil {
		return err
	}
	var platforms []string
	for _, rk := range trust.Root().RootKeys {
		platforms = append(platforms, rk.Platform)
	}
	if res.OwnerId != o.OwnerID || trust.RootVersion() != 3 || !slices.Equal(platforms, []string{"windows", relay.ServerKeyPlatform}) {
		return fmt.Errorf("the root cert after converting: v%d %v", trust.RootVersion(), platforms)
	}
	if _, err := logIn(ctx, "me", "correct horse", dj); err != nil {
		return fmt.Errorf("a login after converting: %w", err)
	}
	return nil
}

func main() {
	goDir := flag.String("go", "", "run the Go relay on this data directory")
	flag.StringVar(&url, "url", "", "the relay")
	flag.Parse()
	args := flag.Args()
	if len(args) == 0 {
		fmt.Fprintln(os.Stderr, "usage: goaccount [-go DIR] [-url URL] scenario|verify|login|setup|old|old-login ...")
		os.Exit(2)
	}
	code := func(c string) string { return c }
	if *goDir != "" {
		srv, err := relay.New(relay.Config{DataDir: *goDir, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
		if err != nil {
			fmt.Fprintln(os.Stderr, "go relay:", err)
			os.Exit(1)
		}
		ln, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		go http.Serve(ln, srv.Handler())
		url = "http://" + ln.Addr().String()
		defer srv.Close()
		code = func(c string) string {
			if c != "-" {
				return c
			}
			sc, err := srv.SetupCode()
			if err != nil {
				panic(err)
			}
			return sc
		}
	}
	var err error
	switch {
	case args[0] == "scenario" && len(args) == 3:
		err = scenario(code(args[1]), args[2])
	case args[0] == "verify" && len(args) == 3:
		err = verify(args[1], args[2])
	case args[0] == "login" && len(args) == 2:
		err = login(args[1])
	case args[0] == "setup" && len(args) == 2:
		err = trySetup(code(args[1]))
	case args[0] == "old" && len(args) == 2:
		err = old(args[1])
	case args[0] == "old-login" && len(args) == 2:
		err = oldLogin(args[1])
	default:
		err = fmt.Errorf("bad arguments %q", args)
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
