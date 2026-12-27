package identity

// Golden samples shared with the Rust port (工单 #319, rust/crates/aide-identity):
// go.json is made here (go test ./pkg/identity -run TestRustGolden -update-rust-golden)
// and checked by the Rust tests; rust.json is made by them
// (AIDE_UPDATE_GOLDEN=1 cargo test -p aide-identity) and checked here, so each
// side verifies what the other signed and opens what the other sealed.

import (
	"bytes"
	"crypto/ecdsa"
	"crypto/x509"
	"encoding/json"
	"errors"
	"flag"
	"os"
	"path/filepath"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/internal/legacy"
)

var updateRustGolden = flag.Bool("update-rust-golden", false, "write rust/crates/aide-identity/tests/golden/go.json")

const rustGoldenDir = "../../rust/crates/aide-identity/tests/golden"

type goldenKey struct {
	PKCS8     []byte `json:"pkcs8"`
	SPKI      []byte `json:"spki"`
	KeyID     string `json:"key_id"`
	OwnerID   string `json:"owner_id"`
	MachineID string `json:"machine_id"`
	ClientID  string `json:"client_id"`
	Short     string `json:"short"`
}

// goldenCase is a signed object and what verifying it must give: Err is
// the error's text exactly ("" for none), as the relay hands it to peers.
type goldenCase struct {
	Name  string `json:"name"`
	Kind  string `json:"kind"`
	Input []byte `json:"input"`
	Now   string `json:"now,omitempty"`
	Arg   string `json:"arg,omitempty"`
	Err   string `json:"err"`
	// What a successful check gives: the subject's id, or the parsed body.
	Want     string `json:"want,omitempty"`
	WantBody []byte `json:"want_body,omitempty"`
}

type goldenSeal struct {
	Private []byte `json:"private"`
	Public  []byte `json:"public"`
	Inbox   string `json:"inbox,omitempty"`
	ID      string `json:"id,omitempty"`
	Sealed  []byte `json:"sealed"`
	Plain   []byte `json:"plain"`
}

type golden struct {
	Keys         []goldenKey       `json:"keys"`
	SignedTypes  map[string]string `json:"signed_types"`
	SigningInput struct {
		Type  string `json:"type"`
		Body  []byte `json:"body"`
		Input []byte `json:"input"`
	} `json:"signing_input"`
	OwnerID string       `json:"owner_id"`
	Chain   []byte       `json:"chain"`
	Cases   []goldenCase `json:"cases"`
	Message goldenSeal   `json:"message"`
	Notice  goldenSeal   `json:"notice"`
}

func goldenKeyOf(t *testing.T, k *SoftwareKey) goldenKey {
	t.Helper()
	der, err := x509.MarshalPKCS8PrivateKey(k.Key)
	if err != nil {
		t.Fatal(err)
	}
	spki := MarshalPublicKey(k.Public())
	return goldenKey{PKCS8: der, SPKI: spki, KeyID: KeyID(k.Public()), OwnerID: OwnerID(spki),
		MachineID: MachineID(spki), ClientID: ClientID(spki), Short: ShortFingerprint(spki)}
}

func mustSign(t *testing.T, m proto.Message, k Signer) *identityv1.Signed {
	t.Helper()
	s, err := Sign(m, k)
	if err != nil {
		t.Fatal(err)
	}
	return s
}

func mustMarshal(t *testing.T, m proto.Message) []byte {
	t.Helper()
	b, err := proto.MarshalOptions{Deterministic: true}.Marshal(m)
	if err != nil {
		t.Fatal(err)
	}
	return b
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

// checkCase runs one case's check as the relay would, and returns what it
// gives and its error's text.
func checkCase(t *testing.T, trust *Trust, c goldenCase) (string, []byte, string) {
	t.Helper()
	var now time.Time
	if c.Now != "" {
		var err error
		if now, err = time.Parse(time.RFC3339, c.Now); err != nil {
			t.Fatal(err)
		}
	}
	if c.Kind == "credentials" {
		cr := &identityv1.Credentials{}
		if err := proto.Unmarshal(c.Input, cr); err != nil {
			t.Fatal(err)
		}
		sub, err := trust.Clone().VerifyCredentials(cr, now)
		if err != nil {
			return "", nil, err.Error()
		}
		return sub.ID, nil, ""
	}
	if c.Kind == "root_chain" {
		rc := &identityv1.RootChain{}
		if err := proto.Unmarshal(c.Input, rc); err != nil {
			t.Fatal(err)
		}
		r, err := VerifyRootChain(rc, c.Arg)
		if err != nil {
			return "", nil, err.Error()
		}
		return "", mustMarshal(t, r), ""
	}
	s := &identityv1.Signed{}
	if err := proto.Unmarshal(c.Input, s); err != nil {
		t.Fatal(err)
	}
	var body proto.Message
	var err error
	switch c.Kind {
	case "machine_cert":
		body, _, err = trust.VerifyMachineCert(s)
	case "grant":
		body, _, err = trust.VerifyGrant(s, now)
	case "device_cert":
		body, _, err = trust.VerifyDeviceCert(s)
	case "admin_command":
		body, err = trust.VerifyAdminCommand(s, c.Arg, now)
	case "erase_order":
		body, err = trust.VerifyEraseOrder(s)
	case "erase_ack":
		body, err = VerifyEraseAck(s, trust)
	default:
		t.Fatalf("case %s: unknown kind %q", c.Name, c.Kind)
	}
	if err != nil {
		return "", nil, err.Error()
	}
	return "", mustMarshal(t, body), ""
}

func makeGolden(t *testing.T) *golden {
	keys := make([]*SoftwareKey, 5) // root 1, root 2, machine, client, device
	for i := range keys {
		k, err := GenerateKey()
		if err != nil {
			t.Fatal(err)
		}
		keys[i] = k
	}
	root1, root2, machine, client, device := keys[0], keys[1], keys[2], keys[3], keys[4]
	spki := func(k *SoftwareKey) []byte { return MarshalPublicKey(k.Public()) }
	g := &golden{SignedTypes: map[string]string{}}
	for _, k := range keys {
		g.Keys = append(g.Keys, goldenKeyOf(t, k))
	}
	for _, m := range []proto.Message{&identityv1.Grant{}, &identityv1.RootCert{}, &identityv1.EraseAck{}, &timestamppb.Timestamp{}} {
		g.SignedTypes[string(m.ProtoReflect().Descriptor().FullName())] = MessageType(m)
	}
	g.SigningInput.Type = "hermesh.identity.v1.Grant"
	g.SigningInput.Body = []byte{0x0a, 0x03, 'o', '_', 'x'}
	g.SigningInput.Input = SigningInput(g.SigningInput.Type, g.SigningInput.Body)

	ownerID := OwnerID(spki(root1))
	g.OwnerID = ownerID
	at := timestamppb.New(time.Date(2026, 12, 1, 8, 0, 0, 0, time.UTC))
	v1 := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 1, IssuedAt: at,
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root1), Label: "first", Platform: "linux"}}}, root1)
	v2 := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 2, IssuedAt: at,
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root1), Label: "first"}, {PublicKey: spki(root2), Label: "second"}}}, root1)
	// v3 drops the first device: only root 2 signs from here on.
	v3 := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 3, IssuedAt: at,
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root2), Label: "second"}}}, root2)
	chain := &identityv1.RootChain{Certs: []*identityv1.Signed{v1, v2, v3}}
	g.Chain = mustMarshal(t, chain)

	machineID := MachineID(spki(machine))
	mc := mustSign(t, &identityv1.MachineCert{OwnerId: ownerID, MachineId: machineID, MachinePublicKey: spki(machine), IssuedAt: at, DeviceKeyId: KeyID(device.Public())}, root2)
	mcOld := mustSign(t, &identityv1.MachineCert{OwnerId: ownerID, MachineId: machineID, MachinePublicKey: spki(machine), IssuedAt: at}, root1)
	mcWrongID := mustSign(t, &identityv1.MachineCert{OwnerId: ownerID, MachineId: "m_wrong", MachinePublicKey: spki(machine), IssuedAt: at}, root2)
	mcOtherOwner := mustSign(t, &identityv1.MachineCert{OwnerId: "o_other", MachineId: machineID, MachinePublicKey: spki(machine)}, root2)
	tampered := proto.Clone(mc).(*identityv1.Signed)
	tampered.Body = append(bytes.Clone(tampered.Body), 0x32, 0x01, 'x')
	badSig := proto.Clone(mc).(*identityv1.Signed)
	badSig.Signature = bytes.Clone(badSig.Signature)
	badSig.Signature[len(badSig.Signature)-1] ^= 1

	clientID := ClientID(spki(client))
	grantMsg := &identityv1.Grant{OwnerId: ownerID, GrantId: "g_1", Version: 2, ClientId: clientID, ClientPublicKey: spki(client),
		ClientLabel: "Claude", MachineIds: []string{machineID, "*"}, Agents: []string{"claude"}, MaxConcurrentSessions: 3,
		NotBefore: timestamppb.New(time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)), ExpiresAt: timestamppb.New(time.Date(2026, 12, 31, 0, 0, 0, 0, time.UTC)),
		ReplacesClientIds: []string{"c_old"}}
	grant := mustSign(t, grantMsg, root2)
	gWrongClient := proto.Clone(grantMsg).(*identityv1.Grant)
	gWrongClient.ClientId = "c_wrong"
	gNoExpiry := proto.Clone(grantMsg).(*identityv1.Grant)
	gNoExpiry.ExpiresAt = nil

	dc := mustSign(t, &identityv1.OwnerDeviceCert{OwnerId: ownerID, DevicePublicKey: spki(device), Label: "phone", IssuedAt: at}, root2)
	cmd := mustSign(t, &identityv1.AdminCommand{OwnerId: ownerID, CommandId: "cmd1", TargetMachineId: machineID,
		ExpiresAt: timestamppb.New(time.Date(2026, 12, 2, 0, 0, 0, 0, time.UTC)),
		Command:   &identityv1.AdminCommand_SetPaused{SetPaused: &identityv1.SetPaused{}}}, root2)
	order := mustSign(t, &identityv1.EraseOrder{OwnerId: ownerID, EraseId: "e1", IssuedAt: at, By: "phone"}, root2)
	orderNoID := mustSign(t, &identityv1.EraseOrder{OwnerId: ownerID}, root2)
	ackMachine, err := SignEraseAck("e1", machineID, nil, machine)
	if err != nil {
		t.Fatal(err)
	}
	ackDevice, err := SignEraseAck("e1", Fingerprint(spki(device)), dc, device)
	if err != nil {
		t.Fatal(err)
	}
	ackWrongSubject, err := SignEraseAck("e1", "m_someone", nil, machine)
	if err != nil {
		t.Fatal(err)
	}

	creds := func(c *identityv1.Credentials) []byte { return mustMarshal(t, c) }
	signed := func(s *identityv1.Signed) []byte { return mustMarshal(t, s) }
	forked := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 2, IssuedAt: at,
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root1)}, {PublicKey: spki(device)}}}, root1)
	v1Wrong := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 1, RootKeys: []*identityv1.RootKey{{PublicKey: spki(root2)}}}, root2)
	skip := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 3, RootKeys: []*identityv1.RootKey{{PublicKey: spki(root1)}}}, root1)
	dup := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 2, RootKeys: []*identityv1.RootKey{{PublicKey: spki(root1)}, {PublicKey: spki(root1)}}}, root1)
	notByPrev := mustSign(t, &identityv1.RootCert{OwnerId: ownerID, Version: 2, RootKeys: []*identityv1.RootKey{{PublicKey: spki(root2)}}}, root2)

	during, before, after := "2026-12-15T00:00:00Z", "2026-11-30T23:00:00Z", "2026-12-31T00:06:00Z"
	g.Cases = []goldenCase{
		{Name: "chain", Kind: "root_chain", Input: g.Chain, Arg: ownerID},
		{Name: "chain other owner", Kind: "root_chain", Input: g.Chain, Arg: "o_someone"},
		{Name: "chain empty", Kind: "root_chain", Input: nil, Arg: ownerID},
		{Name: "chain v1 wrong key", Kind: "root_chain", Input: mustMarshal(t, &identityv1.RootChain{Certs: []*identityv1.Signed{v1Wrong}}), Arg: ownerID},
		{Name: "chain skips a version", Kind: "root_chain", Input: mustMarshal(t, &identityv1.RootChain{Certs: []*identityv1.Signed{v1, skip}}), Arg: ownerID},
		{Name: "chain duplicate keys", Kind: "root_chain", Input: mustMarshal(t, &identityv1.RootChain{Certs: []*identityv1.Signed{v1, dup}}), Arg: ownerID},
		{Name: "chain not signed by previous", Kind: "root_chain", Input: mustMarshal(t, &identityv1.RootChain{Certs: []*identityv1.Signed{v1, notByPrev}}), Arg: ownerID},
		{Name: "machine cert", Kind: "machine_cert", Input: signed(mc)},
		{Name: "machine cert by removed root", Kind: "machine_cert", Input: signed(mcOld)},
		{Name: "machine cert wrong id", Kind: "machine_cert", Input: signed(mcWrongID)},
		{Name: "machine cert other owner", Kind: "machine_cert", Input: signed(mcOtherOwner)},
		{Name: "machine cert tampered", Kind: "machine_cert", Input: signed(tampered)},
		{Name: "machine cert bad signature", Kind: "machine_cert", Input: signed(badSig)},
		{Name: "machine cert as grant", Kind: "grant", Input: signed(mc), Now: during},
		{Name: "grant", Kind: "grant", Input: signed(grant), Now: during},
		{Name: "grant within skew before", Kind: "grant", Input: signed(grant), Now: "2026-11-30T23:56:00Z"},
		{Name: "grant not yet valid", Kind: "grant", Input: signed(grant), Now: before},
		{Name: "grant expired", Kind: "grant", Input: signed(grant), Now: after},
		{Name: "grant wrong client", Kind: "grant", Input: signed(mustSign(t, gWrongClient, root2)), Now: during},
		{Name: "grant no expiry", Kind: "grant", Input: signed(mustSign(t, gNoExpiry, root2)), Now: during},
		{Name: "device cert", Kind: "device_cert", Input: signed(dc)},
		{Name: "admin command", Kind: "admin_command", Input: signed(cmd), Arg: machineID, Now: "2026-12-01T12:00:00Z"},
		{Name: "admin command expired", Kind: "admin_command", Input: signed(cmd), Arg: machineID, Now: "2026-12-02T00:00:01Z"},
		{Name: "admin command other target", Kind: "admin_command", Input: signed(cmd), Arg: "m_other", Now: "2026-12-01T12:00:00Z"},
		{Name: "erase order", Kind: "erase_order", Input: signed(order)},
		{Name: "erase order without id", Kind: "erase_order", Input: signed(orderNoID)},
		{Name: "erase ack machine", Kind: "erase_ack", Input: signed(ackMachine)},
		{Name: "erase ack device", Kind: "erase_ack", Input: signed(ackDevice)},
		{Name: "erase ack wrong subject", Kind: "erase_ack", Input: signed(ackWrongSubject)},
		{Name: "credentials machine", Kind: "credentials", Input: creds(&identityv1.Credentials{RootChain: chain, MachineName: "vps-1",
			Subject: &identityv1.Credentials_MachineCert{MachineCert: mc}}), Now: during},
		{Name: "credentials grant", Kind: "credentials", Input: creds(&identityv1.Credentials{RootChain: chain,
			Subject: &identityv1.Credentials_Grant{Grant: grant}}), Now: during},
		{Name: "credentials expired grant", Kind: "credentials", Input: creds(&identityv1.Credentials{RootChain: chain,
			Subject: &identityv1.Credentials_Grant{Grant: grant}}), Now: after},
		{Name: "credentials device", Kind: "credentials", Input: creds(&identityv1.Credentials{RootChain: chain,
			Subject: &identityv1.Credentials_DeviceCert{DeviceCert: dc}}), Now: during},
		{Name: "credentials short chain", Kind: "credentials", Input: creds(&identityv1.Credentials{RootChain: &identityv1.RootChain{Certs: []*identityv1.Signed{v1}},
			Subject: &identityv1.Credentials_MachineCert{MachineCert: mc}}), Now: during},
		{Name: "credentials fork", Kind: "credentials", Input: creds(&identityv1.Credentials{RootChain: &identityv1.RootChain{Certs: []*identityv1.Signed{v1, forked}},
			Subject: &identityv1.Credentials_MachineCert{MachineCert: mc}}), Now: during},
		{Name: "credentials no subject", Kind: "credentials", Input: creds(&identityv1.Credentials{RootChain: chain}), Now: during},
	}
	trust := NewTrust(ownerID)
	if _, err := trust.AcceptRootChain(chain); err != nil {
		t.Fatal(err)
	}
	for i := range g.Cases {
		want, body, e := checkCase(t, trust, g.Cases[i])
		g.Cases[i].Want, g.Cases[i].WantBody, g.Cases[i].Err = want, body, e
	}

	// Sealed to an inbox and to a phone's notice key.
	inboxPriv, inboxPub, err := NewInboxKey()
	if err != nil {
		t.Fatal(err)
	}
	plain := &identityv1.EraseOrder{OwnerId: ownerID, EraseId: "sealed"}
	sealed, err := SealMessage(inboxPub, machineID, "msg-1", plain)
	if err != nil {
		t.Fatal(err)
	}
	g.Message = goldenSeal{Private: inboxPriv, Public: inboxPub, Inbox: machineID, ID: "msg-1", Sealed: sealed, Plain: mustMarshal(t, plain)}
	noticePriv, noticePub, err := NewInboxKey()
	if err != nil {
		t.Fatal(err)
	}
	nsealed, err := SealNotice(noticePub, plain)
	if err != nil {
		t.Fatal(err)
	}
	g.Notice = goldenSeal{Private: noticePriv, Public: noticePub, Sealed: nsealed, Plain: mustMarshal(t, plain)}
	return g
}

func readGolden(t *testing.T, name string) *golden {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(rustGoldenDir, name))
	if err != nil {
		t.Fatal(err)
	}
	g := &golden{}
	if err := json.Unmarshal(b, g); err != nil {
		t.Fatal(err)
	}
	return g
}

func TestRustGolden(t *testing.T) {
	if *updateRustGolden {
		g := makeGolden(t)
		b, err := json.MarshalIndent(g, "", "  ")
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(rustGoldenDir, "go.json"), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	// go.json still holds: what this code says of it now is what it said
	// then (a change to an error's text or a check shows here first).
	t.Run("go", func(t *testing.T) { checkGolden(t, readGolden(t, "go.json")) })
	// What the Rust port made: its keys and ids, its signatures, its seals.
	t.Run("rust", func(t *testing.T) {
		if _, err := os.Stat(filepath.Join(rustGoldenDir, "rust.json")); errors.Is(err, os.ErrNotExist) {
			t.Skip("no rust.json yet")
		}
		checkGolden(t, readGolden(t, "rust.json"))
	})
}

func checkGolden(t *testing.T, g *golden) {
	for i, k := range g.Keys {
		pk, err := x509.ParsePKCS8PrivateKey(k.PKCS8)
		if err != nil {
			t.Fatalf("key %d: %v", i, err)
		}
		ek := pk.(*ecdsa.PrivateKey)
		if got := goldenKeyOf(t, &SoftwareKey{Key: ek}); got.SPKI == nil || !bytes.Equal(got.SPKI, k.SPKI) || got.KeyID != k.KeyID ||
			got.OwnerID != k.OwnerID || got.MachineID != k.MachineID || got.ClientID != k.ClientID || got.Short != k.Short {
			t.Errorf("key %d: ids differ:\n got %+v\nwant %+v", i, got, k)
		}
	}
	for full, typ := range g.SignedTypes {
		if got := legacy.SignedType(full); got != typ {
			t.Errorf("signed type of %s = %q, want %q", full, got, typ)
		}
	}
	if got := SigningInput(g.SigningInput.Type, g.SigningInput.Body); !bytes.Equal(got, g.SigningInput.Input) {
		t.Errorf("signing input differs")
	}
	chain := &identityv1.RootChain{}
	if err := proto.Unmarshal(g.Chain, chain); err != nil {
		t.Fatal(err)
	}
	trust := NewTrust(g.OwnerID)
	if _, err := trust.AcceptRootChain(chain); err != nil {
		t.Fatal(err)
	}
	for _, c := range g.Cases {
		want, body, e := checkCase(t, trust, c)
		if e != c.Err || want != c.Want {
			t.Errorf("case %q: got (%q, err %q), want (%q, err %q)", c.Name, want, e, c.Want, c.Err)
			continue
		}
		if c.WantBody != nil && !bytes.Equal(body, c.WantBody) {
			// Bodies are compared as messages: the encodings may order
			// fields differently.
			wantMsg, gotMsg := goldenBody(t, c.Kind), goldenBody(t, c.Kind)
			if err := proto.Unmarshal(c.WantBody, wantMsg); err != nil {
				t.Fatal(err)
			}
			proto.Unmarshal(body, gotMsg)
			if !proto.Equal(wantMsg, gotMsg) {
				t.Errorf("case %q: body differs", c.Name)
			}
		}
	}
	m := &identityv1.EraseOrder{}
	if err := OpenMessage(g.Message.Private, g.Message.Inbox, g.Message.ID, g.Message.Sealed, m); err != nil {
		t.Errorf("open message: %v", err)
	} else if !bytes.Equal(mustMarshal(t, m), g.Message.Plain) {
		t.Errorf("message differs")
	}
	if pub, err := InboxPublicKey(g.Message.Private); err != nil || !bytes.Equal(pub, g.Message.Public) {
		t.Errorf("inbox public key differs (%v)", err)
	}
	n := &identityv1.EraseOrder{}
	if err := OpenNotice(g.Notice.Private, g.Notice.Sealed, n); err != nil {
		t.Errorf("open notice: %v", err)
	} else if !bytes.Equal(mustMarshal(t, n), g.Notice.Plain) {
		t.Errorf("notice differs")
	}
	// A seal the other side made is not one this side would open under
	// another inbox or id.
	if err := OpenMessage(g.Message.Private, g.Message.Inbox, "msg-2", g.Message.Sealed, m); err == nil {
		t.Errorf("a message opened under another id")
	}
}

func goldenBody(t *testing.T, kind string) proto.Message {
	switch kind {
	case "root_chain":
		return &identityv1.RootCert{}
	case "machine_cert":
		return &identityv1.MachineCert{}
	case "grant":
		return &identityv1.Grant{}
	case "device_cert":
		return &identityv1.OwnerDeviceCert{}
	case "admin_command":
		return &identityv1.AdminCommand{}
	case "erase_order":
		return &identityv1.EraseOrder{}
	case "erase_ack":
		return &identityv1.EraseAck{}
	}
	t.Fatalf("no body for %q", kind)
	return nil
}
