// Command tlspeer is a machine's end of the tunnel for the TypeScript TLS tests (工单 #232 P4 R1): an owner with a
// root chain, a machine and a device signed by it, a TCP port where the machine runs pkg/transport's own
// ServerHandshake (Go's TLS 1.3, the device's certificate checked by VerifyPeer) and then HTTP/2. It prints what the
// test needs as one JSON line, then serves until killed. Under testdata, so ./... leaves it out:
//
//	go run ./packages/owner-ts/testdata/tlspeer
package main

import (
	"context"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"time"

	"golang.org/x/net/http2"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protoreflect"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

func must[T any](v T, err error) T {
	if err != nil {
		panic(err)
	}
	return v
}

func b64(b []byte) string { return base64.StdEncoding.EncodeToString(b) }

func main() {
	at := timestamppb.Now()
	root := must(identity.GenerateKey())
	machine := must(identity.GenerateKey())
	device := must(identity.GenerateKey())
	spki := func(k *identity.SoftwareKey) []byte { return identity.MarshalPublicKey(k.Public()) }
	owner := identity.OwnerID(spki(root))
	v1 := must(identity.Sign(&identityv1.RootCert{OwnerId: owner, Version: 1, IssuedAt: at,
		RootKeys: []*identityv1.RootKey{{PublicKey: spki(root)}}}, root))
	chain := &identityv1.RootChain{Certs: []*identityv1.Signed{v1}}
	machineID := identity.MachineID(spki(machine))
	mc := must(identity.Sign(&identityv1.MachineCert{OwnerId: owner, MachineId: machineID, MachinePublicKey: spki(machine), IssuedAt: at}, root))
	dc := must(identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: owner, DevicePublicKey: spki(device), Label: "harmony", IssuedAt: at}, root))
	trust := identity.NewTrust(owner)
	if _, err := trust.AcceptRootChain(chain); err != nil {
		panic(err)
	}
	creds := func() *identityv1.Credentials {
		return &identityv1.Credentials{RootChain: chain, MachineName: "tlspeer", Subject: &identityv1.Credentials_MachineCert{MachineCert: mc}}
	}
	ln := must(net.Listen("tcp", "127.0.0.1:0"))
	chainBytes := must(protoMarshal(chain))
	dcBytes := must(protoMarshal(dc))
	pkcs8 := must(x509.MarshalPKCS8PrivateKey(device.Key))
	json.NewEncoder(os.Stdout).Encode(map[string]string{
		"addr": ln.Addr().String(), "ownerId": owner, "machineId": machineID,
		"chain": b64(chainBytes), "deviceCert": b64(dcBytes), "devicePkcs8": b64(pkcs8),
	})
	for {
		raw, err := ln.Accept()
		if err != nil {
			return
		}
		go func() {
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			conn, sub, err := transport.ServerHandshake(ctx, raw, machine.CryptoSigner(), creds, trust, func(s *identity.Subject) error {
				if s.Kind != identity.SubjectOwnerDevice {
					return fmt.Errorf("not a device")
				}
				return nil
			})
			if err != nil {
				fmt.Fprintln(os.Stderr, "handshake:", err)
				raw.Close()
				return
			}
			who := sub.Device.GetLabel()
			(&http2.Server{}).ServeConn(conn, &http2.ServeConnOpts{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				body, _ := io.ReadAll(r.Body)
				w.Header().Set("x-device", who)
				w.Write(append([]byte(r.URL.Path+"|"), body...))
			})})
		}()
	}
}

func protoMarshal(m interface{ ProtoReflect() protoreflect.Message }) ([]byte, error) {
	return proto.Marshal(m)
}
