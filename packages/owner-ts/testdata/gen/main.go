// Command gen writes identity.json, the fixtures the TypeScript owner role's
// identity tests check against (工单 #232 P4 R1): keys, a root chain of two
// versions, a device cert and a machine cert made and checked by the Go
// pkg/identity, and what the Go side says of each. It lives under testdata,
// so ./... leaves it out; run it with
//
//	go run ./packages/owner-ts/testdata/gen > packages/owner-ts/testdata/identity.json
package main

import (
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"os"
	"time"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

type fixture struct {
	OwnerID     string            `json:"ownerId"`
	Keys        map[string]key    `json:"keys"`
	ChainV1     string            `json:"chainV1"`     // RootChain, v1 only
	ChainV2     string            `json:"chainV2"`     // RootChain, v1 and v2 (v2 adds the device's key)
	Forked      string            `json:"forked"`      // RootChain whose v1 differs from ChainV1's
	DeviceCert  string            `json:"deviceCert"`  // Signed<OwnerDeviceCert>, signed by the v2 root key
	MachineCert string            `json:"machineCert"` // Signed<MachineCert>
	BadMachine  string            `json:"badMachine"`  // Signed<MachineCert> whose machine id is not its key's
	Strangers   string            `json:"strangers"`   // Signed<OwnerDeviceCert> signed by a key not in the chain
	Inputs      map[string]string `json:"inputs"`      // SigningInput of each, as Go makes it
	MachineID   string            `json:"machineId"`
}

type key struct {
	SPKI  string `json:"spki"`
	KeyID string `json:"keyId"`
	PKCS8 string `json:"pkcs8,omitempty"`
}

func b64(b []byte) string { return base64.StdEncoding.EncodeToString(b) }

func must[T any](v T, err error) T {
	if err != nil {
		panic(err)
	}
	return v
}

func main() {
	at := timestamppb.New(time.Date(2026, 12, 1, 12, 0, 0, 0, time.UTC))
	root := must(identity.GenerateKey())
	second := must(identity.GenerateKey())
	device := must(identity.GenerateKey())
	machine := must(identity.GenerateKey())
	stranger := must(identity.GenerateKey())
	other := must(identity.GenerateKey())
	spki := func(k *identity.SoftwareKey) []byte { return identity.MarshalPublicKey(k.Public()) }
	owner := identity.OwnerID(spki(root))

	v1 := must(identity.Sign(&identityv1.RootCert{OwnerId: owner, Version: 1, IssuedAt: at,
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root), Label: "first"}}}, root))
	v2 := must(identity.Sign(&identityv1.RootCert{OwnerId: owner, Version: 2, IssuedAt: at,
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root), Label: "first"}, {PublicKey: spki(second), Label: "second"}}}, root))
	forkV1 := must(identity.Sign(&identityv1.RootCert{OwnerId: owner, Version: 1, IssuedAt: timestamppb.New(at.AsTime().Add(time.Hour)),
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root), Label: "first again"}}}, root))
	dc := must(identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: owner, DevicePublicKey: spki(device), Label: "phone", IssuedAt: at}, second))
	mc := must(identity.Sign(&identityv1.MachineCert{OwnerId: owner, MachineId: identity.MachineID(spki(machine)), MachinePublicKey: spki(machine), IssuedAt: at}, root))
	bad := must(identity.Sign(&identityv1.MachineCert{OwnerId: owner, MachineId: identity.MachineID(spki(other)), MachinePublicKey: spki(machine), IssuedAt: at}, root))
	str := must(identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: owner, DevicePublicKey: spki(device), Label: "phone", IssuedAt: at}, stranger))

	chain := func(c ...*identityv1.Signed) string { return b64(must(proto.Marshal(&identityv1.RootChain{Certs: c}))) }
	signed := func(s *identityv1.Signed) string { return b64(must(proto.Marshal(s))) }

	// The Go side's own verdicts, so the fixture is right by the reference implementation.
	t := identity.NewTrust(owner)
	if ok, err := t.AcceptRootChain(&identityv1.RootChain{Certs: []*identityv1.Signed{v1, v2}}); !ok || err != nil {
		panic(err)
	}
	if _, _, err := t.VerifyDeviceCert(dc); err != nil {
		panic(err)
	}
	if _, _, err := t.VerifyMachineCert(mc); err != nil {
		panic(err)
	}
	if _, _, err := t.VerifyMachineCert(bad); err == nil {
		panic("bad machine cert accepted")
	}

	pk := func(k *identity.SoftwareKey) key {
		return key{SPKI: b64(spki(k)), KeyID: identity.KeyID(k.Public())}
	}
	devKey := pk(device)
	devKey.PKCS8 = b64(must(x509MarshalPKCS8(device)))
	f := fixture{
		OwnerID: owner,
		Keys:    map[string]key{"root": pk(root), "second": pk(second), "device": devKey, "machine": pk(machine), "stranger": pk(stranger)},
		ChainV1: chain(v1), ChainV2: chain(v1, v2), Forked: chain(forkV1, v2),
		DeviceCert: signed(dc), MachineCert: signed(mc), BadMachine: signed(bad), Strangers: signed(str),
		Inputs:    map[string]string{"deviceCert": b64(identity.SigningInput(dc.Type, dc.Body))},
		MachineID: identity.MachineID(spki(machine)),
	}
	e := json.NewEncoder(os.Stdout)
	e.SetIndent("", "  ")
	if err := e.Encode(f); err != nil {
		panic(err)
	}
}

func x509MarshalPKCS8(k *identity.SoftwareKey) ([]byte, error) {
	return x509.MarshalPKCS8PrivateKey(k.Key)
}
