// Command gokeys answers, for aide-identity's key file tests
// (tests/keyfiles.rs), what Go's pkg/identity, encoding/pem and crypto/x509
// do: one JSON case a line on stdin, one JSON answer a line on stdout.
package main

import (
	"bufio"
	"crypto"
	"crypto/ecdh"
	"crypto/ecdsa"
	"crypto/ed25519"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/rsa"
	"crypto/x509"
	"encoding/json"
	"encoding/pem"
	"os"

	"github.com/samir2015dzh/aide/pkg/identity"
)

type kase struct {
	Fn   string `json:"fn"`
	Path string `json:"path"`
	Data []byte `json:"data"`
	Alg  string `json:"alg"`
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

func pub(k *identity.SoftwareKey) []byte {
	if k == nil {
		return nil
	}
	return identity.MarshalPublicKey(k.Public())
}

func gen(alg string) []byte {
	var k any
	var err error
	switch alg {
	case "p256", "sec1":
		k, err = ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	case "p384":
		k, err = ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	case "p224":
		k, err = ecdsa.GenerateKey(elliptic.P224(), rand.Reader)
	case "rsa", "pkcs1":
		k, err = rsa.GenerateKey(rand.Reader, 1024)
	case "ed25519":
		_, k, err = ed25519.GenerateKey(rand.Reader)
	case "x25519":
		k, err = ecdh.X25519().GenerateKey(rand.Reader)
	}
	if err != nil {
		panic(err)
	}
	var der []byte
	switch alg {
	case "sec1":
		der, err = x509.MarshalECPrivateKey(k.(*ecdsa.PrivateKey))
	case "pkcs1":
		der = x509.MarshalPKCS1PrivateKey(k.(*rsa.PrivateKey))
	default:
		der, err = x509.MarshalPKCS8PrivateKey(k)
	}
	if err != nil {
		panic(err)
	}
	return der
}

func answer(c kase) any {
	switch c.Fn {
	case "gen":
		return gen(c.Alg)
	case "pkcs8":
		k, err := x509.ParsePKCS8PrivateKey(c.Data)
		if err != nil {
			return map[string]any{"err": err.Error()}
		}
		ek, ok := k.(*ecdsa.PrivateKey)
		if !ok || ek.Curve != elliptic.P256() {
			return map[string]any{"other": true}
		}
		return map[string]any{"scalar": ek.D.FillBytes(make([]byte, 32))}
	case "pkix":
		k, err := identity.ParsePublicKey(c.Data)
		if err != nil {
			return map[string]any{"err": err.Error()}
		}
		return map[string]any{"pub": identity.MarshalPublicKey(k)}
	case "pubOf":
		k, err := x509.ParsePKCS8PrivateKey(c.Data)
		if err != nil {
			panic(err)
		}
		b, err := x509.MarshalPKIXPublicKey(k.(interface{ Public() crypto.PublicKey }).Public())
		if err != nil {
			panic(err)
		}
		return b
	case "pem":
		b, rest := pem.Decode(c.Data)
		if b == nil {
			return map[string]any{"found": false}
		}
		return map[string]any{"found": true, "type": b.Type, "headers": b.Headers, "bytes": b.Bytes, "rest": rest}
	case "load":
		k, err := identity.LoadKey(c.Path)
		return map[string]any{"err": errText(err), "pub": pub(k)}
	case "loadOrCreate":
		k, err := identity.LoadOrCreateKey(c.Path)
		return map[string]any{"err": errText(err), "pub": pub(k)}
	case "save":
		k, err := x509.ParsePKCS8PrivateKey(c.Data)
		if err != nil {
			panic(err)
		}
		err = identity.SaveKey(c.Path, &identity.SoftwareKey{Key: k.(*ecdsa.PrivateKey)})
		return map[string]any{"err": errText(err)}
	}
	return map[string]any{"unknown": c.Fn}
}

func main() {
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 1<<20)
	out := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var c kase
		if err := json.Unmarshal(in.Bytes(), &c); err != nil {
			panic(err)
		}
		if err := out.Encode(answer(c)); err != nil {
			panic(err)
		}
	}
}
