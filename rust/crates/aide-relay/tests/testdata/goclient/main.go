// Command goclient is the Go end of aide-relay's connection tests
// (rust/crates/aide-relay/tests/connect.rs): machines and agents that dial
// the Rust relay with pkg/transport, as aided and aide do, and check what
// it admits, refuses and passes through. It exits 0 when all went as it
// should.
package main

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/sha256"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"strings"
	"time"

	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// Peer is one key and its credential, as the Rust test made them.
type Peer struct {
	Key  []byte `json:"key"`  // PKCS#8
	Cert []byte `json:"cert"` // Signed: a machine cert or a grant
	ID   string `json:"id"`
}

type Setup struct {
	URL      string `json:"url"`
	Chain    []byte `json:"chain"` // RootChain
	Machine  Peer   `json:"machine"`
	Client   Peer   `json:"client"`
	Stranger Peer   `json:"stranger"` // a machine the relay does not know
	Other    struct {
		Chain   []byte `json:"chain"`
		Machine Peer   `json:"machine"`
	} `json:"other"` // another owner
}

func key(p Peer) *identity.SoftwareKey {
	k, err := x509.ParsePKCS8PrivateKey(p.Key)
	if err != nil {
		panic(err)
	}
	return &identity.SoftwareKey{Key: k.(*ecdsa.PrivateKey)}
}

func creds(chain []byte, p Peer, role relayv1.Role) transport.CredentialsFunc {
	rc := &identityv1.RootChain{}
	if err := proto.Unmarshal(chain, rc); err != nil {
		panic(err)
	}
	s := &identityv1.Signed{}
	if err := proto.Unmarshal(p.Cert, s); err != nil {
		panic(err)
	}
	c := &identityv1.Credentials{RootChain: rc}
	if role == relayv1.Role_ROLE_CLIENT {
		c.Subject = &identityv1.Credentials_Grant{Grant: s}
	} else {
		c.Subject = &identityv1.Credentials_MachineCert{MachineCert: s}
	}
	return func() *identityv1.Credentials { return c }
}

func dial(ctx context.Context, url string, role relayv1.Role, k identity.Signer, cf transport.CredentialsFunc) (*transport.RelayConn, error) {
	d := &transport.Dialer{RelayURL: url, Role: role, Key: k, Credentials: cf}
	return d.Dial(ctx)
}

func refused(ctx context.Context, s *Setup, name string, role relayv1.Role, k identity.Signer, cf transport.CredentialsFunc, want string) error {
	c, err := dial(ctx, s.URL, role, k, cf)
	if err == nil {
		c.Close()
		return fmt.Errorf("%s: admitted", name)
	}
	if !errors.Is(err, transport.ErrAdmission) || !strings.HasSuffix(err.Error(), ": "+want) {
		return fmt.Errorf("%s: %v, want the relay to say %q", name, err, want)
	}
	return nil
}

func run(s *Setup) error {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	mk, ck := key(s.Machine), key(s.Client)
	machine, err := dial(ctx, s.URL, relayv1.Role_ROLE_MACHINE, mk, creds(s.Chain, s.Machine, relayv1.Role_ROLE_MACHINE))
	if err != nil {
		return fmt.Errorf("machine: %w", err)
	}
	defer machine.Close()
	client, err := dial(ctx, s.URL, relayv1.Role_ROLE_CLIENT, ck, creds(s.Chain, s.Client, relayv1.Role_ROLE_CLIENT))
	if err != nil {
		return fmt.Errorf("client: %w", err)
	}
	defer client.Close()
	if err := client.Ping(ctx); err != nil {
		return fmt.Errorf("ping the relay: %w", err)
	}

	// A tunnel: the machine reads what comes, sends back its hash and it,
	// then closes. (Once either end is done, the relay closes both: a
	// tunnel is no half-close relay.)
	want := bytes.Repeat([]byte("aide tunnel "), 200_000) // 2.4 MB: past every window
	errc := make(chan error, 1)
	go func() {
		st, h, err := machine.AcceptStream()
		if err != nil {
			errc <- err
			return
		}
		defer st.Close()
		if h.Kind != relayv1.StreamKind_STREAM_KIND_TUNNEL || h.PrincipalRole != relayv1.Role_ROLE_CLIENT ||
			h.SubjectId != s.Client.ID || h.MachineId != s.Machine.ID || len(h.TunnelId) != 12 || h.TraceId != h.TunnelId {
			errc <- fmt.Errorf("tunnel header %v", h)
			return
		}
		b := make([]byte, len(want))
		if _, err := io.ReadFull(st, b); err != nil {
			errc <- err
			return
		}
		sum := sha256.Sum256(b)
		_, err = st.Write(append(sum[:], b...))
		errc <- err
	}()
	t, err := client.OpenTunnel(s.Machine.ID)
	if err != nil {
		return fmt.Errorf("open tunnel: %w", err)
	}
	go t.Write(want)
	got, err := io.ReadAll(t) // to the machine's close
	if err != nil {
		return fmt.Errorf("read the tunnel: %w", err)
	}
	t.Close()
	if err := <-errc; err != nil {
		return fmt.Errorf("machine end of the tunnel: %w", err)
	}
	sum := sha256.Sum256(want)
	if !bytes.Equal(got, append(sum[:], want...)) {
		return fmt.Errorf("the tunnel carried %d bytes back, different", len(got))
	}

	// A tunnel to a machine not connected: closed at once.
	t, err = client.OpenTunnel("m_notconnected")
	if err != nil {
		return err
	}
	if b, err := io.ReadAll(t); len(b) != 0 || err != nil {
		return fmt.Errorf("tunnel to a machine not there: %q %v", b, err)
	}

	// A control call: HTTP/2 on its stream, answered (no services yet).
	hc, err := client.Control()
	if err != nil {
		return fmt.Errorf("control: %w", err)
	}
	req, _ := http.NewRequestWithContext(ctx, "POST", "http://relay/aide.relay.v1.ClientControlService/GetGrant", strings.NewReader("{}"))
	req.Header.Set("Content-Type", "application/json")
	res, err := hc.Do(req)
	if err != nil {
		return fmt.Errorf("control call: %w", err)
	}
	res.Body.Close()
	if res.ProtoMajor != 2 || res.StatusCode == http.StatusForbidden || res.StatusCode < 400 {
		return fmt.Errorf("control call: %s %s", res.Proto, res.Status)
	}

	// Refusals, word for word.
	if err := refused(ctx, s, "machine as agent", relayv1.Role_ROLE_CLIENT, mk, creds(s.Chain, s.Machine, relayv1.Role_ROLE_MACHINE), "credentials do not match role"); err != nil {
		return err
	}
	if err := refused(ctx, s, "wrong key", relayv1.Role_ROLE_MACHINE, ck, creds(s.Chain, s.Machine, relayv1.Role_ROLE_MACHINE), "bad admission proof"); err != nil {
		return err
	}
	if err := refused(ctx, s, "unknown machine", relayv1.Role_ROLE_MACHINE, key(s.Stranger), creds(s.Chain, s.Stranger, relayv1.Role_ROLE_MACHINE), "unknown or removed machine"); err != nil {
		return err
	}
	if err := refused(ctx, s, "other owner", relayv1.Role_ROLE_MACHINE, key(s.Other.Machine), creds(s.Other.Chain, s.Other.Machine, relayv1.Role_ROLE_MACHINE), "this relay does not serve that owner"); err != nil {
		return err
	}
	if err := refused(ctx, s, "no root chain", relayv1.Role_ROLE_MACHINE, mk, func() *identityv1.Credentials { return &identityv1.Credentials{} }, "missing root chain"); err != nil {
		return err
	}

	// The same machine again replaces the first connection.
	again, err := dial(ctx, s.URL, relayv1.Role_ROLE_MACHINE, mk, creds(s.Chain, s.Machine, relayv1.Role_ROLE_MACHINE))
	if err != nil {
		return fmt.Errorf("machine again: %w", err)
	}
	defer again.Close()
	select {
	case <-machine.Done():
	case <-time.After(10 * time.Second):
		return errors.New("the machine's first connection stayed")
	}
	return nil
}

func main() {
	b, err := os.ReadFile(os.Args[1])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	var s Setup
	if err := json.Unmarshal(b, &s); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	// -go DATA_DIR: the same, against the Go relay on that data directory,
	// for what the Rust relay must do as it does.
	if len(os.Args) == 4 && os.Args[2] == "-go" {
		srv, err := relay.New(relay.Config{DataDir: os.Args[3], Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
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
		s.URL = "http://" + ln.Addr().String()
		defer srv.Close()
	}
	if err := run(&s); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
