// Command pushclient is the Go end of aide-relay's push and contacts test
// (rust/crates/aide-relay/tests/push.rs): an owner device registers for
// notifications and keeps contacts, a machine is sent the registration and
// notifies through the relay with pkg/transport, as the apps and aided do,
// and the notification is read back from the relay's spool directory and
// opened with the device's notice key. Run first against the Go relay
// (-go), then against the Rust relay on the same data directory: the
// second run also finds what the first left in the store. It exits 0 when
// all went as it should.
package main

import (
	"bytes"
	"context"
	"crypto/ecdh"
	"crypto/ecdsa"
	"crypto/rand"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// Peer is one key and its credential, as the Rust test made them.
type Peer struct {
	Key  []byte `json:"key"`  // PKCS#8
	Cert []byte `json:"cert"` // Signed: a machine cert or a device cert
	ID   string `json:"id"`
}

type Setup struct {
	URL     string `json:"url"`
	Chain   []byte `json:"chain"` // RootChain
	OwnerID string `json:"owner_id"`
	Machine Peer   `json:"machine"`
	Device  Peer   `json:"device"`
	// Where the relay spools notifications: Spool for the Rust relay,
	// GoSpool for the Go one.
	Spool   string `json:"spool"`
	GoSpool string `json:"go_spool"`
}

// The contact the first run leaves for the second to find.
const leftName = "Left by the Go relay"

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
	if role == relayv1.Role_ROLE_OWNER {
		c.Subject = &identityv1.Credentials_DeviceCert{DeviceCert: s}
	} else {
		c.Subject = &identityv1.Credentials_MachineCert{MachineCert: s}
	}
	return func() *identityv1.Credentials { return c }
}

func dial(ctx context.Context, url string, role relayv1.Role, k identity.Signer, cf transport.CredentialsFunc) (*transport.RelayConn, error) {
	d := &transport.Dialer{RelayURL: url, Role: role, Key: k, Credentials: cf}
	return d.Dial(ctx)
}

// wantErr checks a call's Connect error, word for word.
func wantErr(name string, err error, code connect.Code, msg string) error {
	var ce *connect.Error
	if !errors.As(err, &ce) || ce.Code() != code || ce.Message() != msg {
		return fmt.Errorf("%s: %v, want %v %q", name, err, code, msg)
	}
	return nil
}

// threadID and payload are push.go's, to check the spooled files by.
func threadID(thread string) string {
	if thread == "" {
		return ""
	}
	h := sha256.Sum256([]byte("aide-thread\x00" + thread))
	return hex.EncodeToString(h[:8])
}

func spooled(sealed []byte, kind, thread, level, token string, urgent bool) []byte {
	payload, _ := json.Marshal(map[string]any{
		"aps": map[string]any{
			"alert":              map[string]string{"title-loc-key": "notice.title", "loc-key": "notice.body"},
			"mutable-content":    1,
			"sound":              "default",
			"thread-id":          threadID(thread),
			"interruption-level": level,
		},
		"aide": map[string]string{"n": base64.StdEncoding.EncodeToString(sealed), "k": kind},
	})
	b, _ := json.Marshal(map[string]any{"service": "", "token": token, "environment": "production", "payload": json.RawMessage(payload), "urgent": urgent})
	return b
}

// nextUpdate is the machine's next push targets.
func nextUpdate(updates <-chan *relayv1.MachineUpdate) (*relayv1.PushTargets, error) {
	for {
		select {
		case u, ok := <-updates:
			if !ok {
				return nil, errors.New("the machine's updates ended")
			}
			if pt := u.GetPushTargets(); pt != nil {
				return pt, nil
			}
		case <-time.After(10 * time.Second):
			return nil, errors.New("no push targets sent to the machine")
		}
	}
}

func run(s *Setup, first bool, spool string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	dk := key(s.Device)
	dev, err := dial(ctx, s.URL, relayv1.Role_ROLE_OWNER, dk, creds(s.Chain, s.Device, relayv1.Role_ROLE_OWNER))
	if err != nil {
		return fmt.Errorf("device: %w", err)
	}
	defer dev.Close()
	machine, err := dial(ctx, s.URL, relayv1.Role_ROLE_MACHINE, key(s.Machine), creds(s.Chain, s.Machine, relayv1.Role_ROLE_MACHINE))
	if err != nil {
		return fmt.Errorf("machine: %w", err)
	}
	defer machine.Close()
	hc, err := dev.Control()
	if err != nil {
		return err
	}
	owner := relayv1connect.NewOwnerControlServiceClient(hc, "http://relay", transport.ClientNoCompression)
	mc, err := machine.Control()
	if err != nil {
		return err
	}
	mcl := relayv1connect.NewMachineControlServiceClient(mc, "http://relay", transport.ClientNoCompression)

	stream, err := mcl.WatchUpdates(ctx, &relayv1.WatchUpdatesRequest{})
	if err != nil {
		return fmt.Errorf("watch updates: %w", err)
	}
	updates := make(chan *relayv1.MachineUpdate, 16)
	go func() {
		defer close(updates)
		for stream.Receive() {
			updates <- stream.Msg()
		}
	}()
	// What the first run registered, read from the store it wrote.
	pts, err := nextUpdate(updates)
	if err != nil {
		return err
	}
	if want := map[bool]int{true: 0, false: 1}[first]; len(pts.Targets) != want {
		return fmt.Errorf("the machine was first sent %d push targets, want %d", len(pts.Targets), want)
	}

	// Registering.
	devPub := identity.MarshalPublicKey(dk.Public())
	nk, err := ecdh.X25519().GenerateKey(rand.Reader)
	if err != nil {
		return err
	}
	const token = "apns<tok>&1"
	reg := &identityv1.PushRegistration{OwnerId: s.OwnerID, DevicePublicKey: devPub, Token: token, Environment: "production",
		NoticePublicKey: nk.PublicKey().Bytes(), Kinds: []string{"question", "turn_done"}, IssuedAt: timestamppb.Now()}
	register := func(r *identityv1.PushRegistration) error {
		signed, err := identity.Sign(r, dk)
		if err != nil {
			return err
		}
		_, err = owner.RegisterPush(ctx, &relayv1.RegisterPushRequest{Registration: signed})
		return err
	}
	other := proto.Clone(reg).(*identityv1.PushRegistration)
	other.OwnerId = "o_someoneelse"
	if err := wantErr("another owner's registration", register(other), connect.CodeInvalidArgument, "invalid_argument: push registration is not for this device"); err != nil {
		return err
	}
	bad := proto.Clone(reg).(*identityv1.PushRegistration)
	bad.Environment = "staging"
	if err := wantErr("bad environment", register(bad), connect.CodeInvalidArgument, "bad push registration"); err != nil {
		return err
	}
	_, err = owner.RegisterPush(ctx, &relayv1.RegisterPushRequest{})
	// (Its text is the identity package's, what parsing no key says: not
	// the same in Go and Rust.)
	if connect.CodeOf(err) != connect.CodeInvalidArgument {
		return fmt.Errorf("no registration: %v", err)
	}
	signedReg, err := identity.Sign(reg, dk)
	if err != nil {
		return err
	}
	if _, err := owner.RegisterPush(ctx, &relayv1.RegisterPushRequest{Registration: signedReg}); err != nil {
		return fmt.Errorf("register push: %w", err)
	}
	pts, err = nextUpdate(updates)
	if err != nil {
		return err
	}
	if len(pts.Targets) != 1 || !proto.Equal(pts.Targets[0].Registration, signedReg) || !bytes.Equal(pts.Targets[0].Registration.Body, signedReg.Body) {
		return fmt.Errorf("the machine was sent %v, not the registration", pts)
	}
	dc := &identityv1.Signed{}
	proto.Unmarshal(s.Device.Cert, dc)
	if !proto.Equal(pts.Targets[0].DeviceCert, dc) {
		return errors.New("the push target's device cert is not the device's")
	}

	// Notifying: two notices go out, the rest are dropped.
	deviceKeyID := identity.KeyID(dk.Public())
	q, err := identity.SealNotice(nk.PublicKey().Bytes(), &sessionv1.Notice{Kind: "question", SessionId: "s_1", Title: "Allow edit?"})
	if err != nil {
		return err
	}
	done, err := identity.SealNotice(nk.PublicKey().Bytes(), &sessionv1.Notice{Kind: "turn_done", SessionId: "s_2"})
	if err != nil {
		return err
	}
	_, err = mcl.Notify(ctx, &relayv1.NotifyRequest{Notices: make([]*relayv1.SealedNotice, 17)})
	if err := wantErr("17 notices", err, connect.CodeInvalidArgument, "too many notices at once"); err != nil {
		return err
	}
	_, err = mcl.Notify(ctx, &relayv1.NotifyRequest{Notices: []*relayv1.SealedNotice{
		{DeviceKeyId: deviceKeyID, Sealed: q, Kind: "question", Thread: "s_1"},
		{DeviceKeyId: "nobody", Sealed: q, Kind: "question"},
		{DeviceKeyId: deviceKeyID, Kind: "question"},
		{DeviceKeyId: deviceKeyID, Sealed: q, Kind: "question<&>long-kind-past-32-bytes"},
		{DeviceKeyId: deviceKeyID, Sealed: done, Kind: "turn_done<&>"},
	}})
	if err != nil {
		return fmt.Errorf("notify: %w", err)
	}
	var files []string
	for deadline := time.Now().Add(10 * time.Second); ; {
		files, _ = filepath.Glob(filepath.Join(spool, "*.json"))
		if len(files) >= 2 || time.Now().After(deadline) {
			break
		}
		time.Sleep(20 * time.Millisecond)
	}
	if len(files) != 2 {
		return fmt.Errorf("%d notifications spooled, want 2", len(files))
	}
	sort.Strings(files)
	want := map[string][]byte{
		"-" + threadID("s_1") + ".json": spooled(q, "question", "s_1", "time-sensitive", token, true),
		"-.json":                        spooled(done, "turn_done<&>", "", "active", token, false),
	}
	name := regexp.MustCompile(`^[0-9]+(-[0-9a-f]*\.json)$`)
	for _, f := range files {
		m := name.FindStringSubmatch(filepath.Base(f))
		if m == nil || want[m[1]] == nil {
			return fmt.Errorf("spooled as %s", filepath.Base(f))
		}
		b, err := os.ReadFile(f)
		if err != nil {
			return err
		}
		if !bytes.Equal(b, want[m[1]]) {
			return fmt.Errorf("spooled %s, want %s", b, want[m[1]])
		}
		if fi, _ := os.Stat(f); fi.Mode().Perm() != 0o600 {
			return fmt.Errorf("spooled with mode %v", fi.Mode())
		}
		// The device opens it.
		var p struct {
			Payload struct {
				Aide struct{ N []byte }
			}
		}
		if err := json.Unmarshal(b, &p); err != nil {
			return err
		}
		n := &sessionv1.Notice{}
		if err := identity.OpenNotice(nk.Bytes(), p.Payload.Aide.N, n); err != nil {
			return fmt.Errorf("open the notice: %w", err)
		}
		if n.SessionId != map[string]string{"-.json": "s_2"}[m[1]] && n.SessionId != "s_1" {
			return fmt.Errorf("opened %v", n)
		}
		delete(want, m[1])
	}
	if fi, err := os.Stat(spool); err != nil || fi.Mode().Perm() != 0o700 {
		return fmt.Errorf("spool directory: %v %v", fi.Mode(), err)
	}

	// Contacts.
	list, err := owner.ListPersonas(ctx, &relayv1.ListPersonasRequest{})
	if err != nil {
		return fmt.Errorf("list personas: %w", err)
	}
	if first != (len(list.Personas) == 0) || !first && list.Personas[0].Name != leftName {
		return fmt.Errorf("found the contacts %v", list.Personas)
	}
	for _, p := range list.Personas {
		if _, err := owner.DeletePersona(ctx, &relayv1.DeletePersonaRequest{PersonaId: p.PersonaId}); err != nil {
			return err
		}
	}
	save := func(p *identityv1.Persona) (*identityv1.Persona, error) {
		r, err := owner.SavePersona(ctx, &relayv1.SavePersonaRequest{Persona: p})
		if err != nil {
			return nil, err
		}
		return r.Persona, nil
	}
	_, err = save(&identityv1.Persona{Name: " ", MachineId: "m_1", ProjectId: "p", Agent: "claude"})
	if err := wantErr("no name", err, connect.CodeInvalidArgument, "a contact's name is 1 to 64 characters"); err != nil {
		return err
	}
	_, err = save(&identityv1.Persona{Name: "A", MachineId: "m_1", ProjectId: "p", Agent: "claude", Color: "red"})
	if err := wantErr("bad colour", err, connect.CodeInvalidArgument, "bad icon or colour"); err != nil {
		return err
	}
	_, err = save(&identityv1.Persona{PersonaId: "p_none", Name: "A", MachineId: "m_1", ProjectId: "p", Agent: "claude"})
	if err := wantErr("unknown contact", err, connect.CodeNotFound, "no such contact"); err != nil {
		return err
	}
	p, err := save(&identityv1.Persona{Name: " Reviewer ", Icon: "robot", Color: "#112233", MachineId: "m_1", ProjectId: "demo",
		Agent: "codex", Model: "gpt", Skills: []string{"a", "b"}, SessionId: "s_forged"})
	if err != nil {
		return fmt.Errorf("save persona: %w", err)
	}
	if p.Name != "Reviewer" || p.SessionId != "" || p.UpdatedAt == nil || len(p.PersonaId) != 18 {
		return fmt.Errorf("saved %v", p)
	}
	if _, err := owner.BindPersonaSession(ctx, &relayv1.BindPersonaSessionRequest{PersonaId: p.PersonaId, SessionId: "s_m1_a"}); err != nil {
		return err
	}
	p.Name, p.SessionId = "Code reviewer", "s_other"
	if p, err = save(p); err != nil || p.SessionId != "s_m1_a" {
		return fmt.Errorf("renamed: %v %v", p, err)
	}
	p.Skills = []string{"a"}
	if p, err = save(p); err != nil || p.SessionId != "" {
		return fmt.Errorf("new skills kept the session: %v %v", p, err)
	}
	second, err := save(&identityv1.Persona{Name: "B", MachineId: "m_1", ProjectId: "demo", Agent: "claude"})
	if err != nil {
		return err
	}
	list, err = owner.ListPersonas(ctx, &relayv1.ListPersonasRequest{})
	if err != nil || len(list.Personas) != 2 || list.Personas[0].PersonaId != p.PersonaId || list.Personas[1].PersonaId != second.PersonaId ||
		list.Personas[0].Name != "Code reviewer" || len(list.Personas[0].Skills) != 1 {
		return fmt.Errorf("listed %v %v", list, err)
	}
	for _, id := range []string{p.PersonaId, second.PersonaId} {
		if _, err := owner.DeletePersona(ctx, &relayv1.DeletePersonaRequest{PersonaId: id}); err != nil {
			return err
		}
	}
	_, err = owner.BindPersonaSession(ctx, &relayv1.BindPersonaSessionRequest{PersonaId: p.PersonaId, SessionId: "s"})
	if err := wantErr("bind a deleted contact", err, connect.CodeNotFound, "no such contact"); err != nil {
		return err
	}
	if first {
		// For the second run to find.
		if _, err := save(&identityv1.Persona{Name: leftName, MachineId: "m_1", ProjectId: "demo", Agent: "claude"}); err != nil {
			return err
		}
	} else {
		// An empty token forgets the registration.
		reg.Token = ""
		if err := register(reg); err != nil {
			return fmt.Errorf("unregister: %w", err)
		}
		if pts, err := nextUpdate(updates); err != nil || len(pts.Targets) != 0 {
			return fmt.Errorf("after unregistering, the machine has %v %v", pts, err)
		}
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
	spool, first := s.Spool, false
	// -go DATA_DIR: the same, against the Go relay on that data directory,
	// for what the Rust relay must do as it does.
	if len(os.Args) == 4 && os.Args[2] == "-go" {
		spool, first = s.GoSpool, true
		srv, err := relay.New(relay.Config{DataDir: os.Args[3], Pusher: relay.Spool{Dir: spool}, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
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
	if err := run(&s, first, spool); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
