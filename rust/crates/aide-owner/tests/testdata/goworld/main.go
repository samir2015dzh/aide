// Command goworld runs, for aide-owner's tests, a Go relay not yet set
// up, and one of the owner's devices in Go, to look at what the Rust owner
// did from the other side.
//
// It prints {"url","code"} (the relay's address and its setup code), then
// answers commands, a JSON line each on stdin, with a JSON line each,
// until stdin closes:
//
//   - {"op":"online"}: whether a device of the relay's owner holds a
//     connection as the owner: {"online"}.
//   - {"op":"login","account","password"}: a Go device logs in with them
//     and connects as the owner: {"err"}.
//   - {"op":"devices"}: the owner's devices, as the Go device lists them:
//     {"devices":[{"keyId","label","online"}],"err"}.
//   - {"op":"remove","keyId"}: the Go device removes that device: {"err"}.
//   - {"op":"stored"}: what the relay keeps of the owner's devices' push
//     registrations, information boundary and contact cards, each checked
//     as Go checks it: {"push":[{"token","kinds","service","env","notice"}],
//     "boundary":{"rules":[…]},"cards":{"<client id>":{"name","kind"}},"err"}.
//
// Go machines of the owner (aide-owner's machines, clients and grants):
//
//   - {"op":"machine","account","password","name"}: a Go machine logs in
//     with them as a machine, named name, and runs until it is online:
//     {"machineId","err"}.
//   - {"op":"machineState","machineId"}: what that machine says of itself:
//     {"name","paused","revoked":[grant ids]}.
//   - {"op":"stopMachine","machineId"}: stops it, until the relay lists it
//     offline: {"err"}.
package main

import (
	"bufio"
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/peer"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
	"github.com/samir2015dzh/aide/pkg/transport"
)

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "goworld:", err)
		os.Exit(1)
	}
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

type world struct {
	rs  *relay.Server
	url string
	tmp string
	ctl relayv1connect.OwnerControlServiceClient
	pc  *peer.Client
	// machines: the Go machines running, and how each is stopped.
	machines map[string]*goMachine
}

type goMachine struct {
	m    *machine.Machine
	stop context.CancelFunc
	done chan struct{}
}

// online is whether the relay lists the machine id online.
func (w *world) online(id string) bool {
	es, _ := w.rs.MachineEntries(w.rs.SingleOwner())
	for _, e := range es {
		if e.GetOnline() {
			var nc identityv1.MachineCert
			if identity.Unverified(e.MachineCert, &nc) == nil && nc.MachineId == id {
				return true
			}
		}
	}
	return false
}

func (w *world) machine(account, password, name string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	m, err := machine.Open(machine.Config{DataDir: filepath.Join(w.tmp, "machine-"+name), Logger: quiet,
		Providers: map[string]provider.Provider{"claude": fake.Provider{}, "codex": fake.Provider{}}})
	if err != nil {
		return "", err
	}
	if err := m.LogIn(ctx, w.url, account, password, name, io.Discard); err != nil {
		m.Close()
		return "", err
	}
	rctx, stop := context.WithCancel(context.Background())
	gm := &goMachine{m: m, stop: stop, done: make(chan struct{})}
	go func() {
		defer close(gm.done)
		m.Run(rctx)
	}()
	id := m.Local().MachineID()
	w.machines[id] = gm
	for !w.online(id) {
		if ctx.Err() != nil {
			return id, fmt.Errorf("the machine did not connect")
		}
		time.Sleep(50 * time.Millisecond)
	}
	return id, nil
}

func (w *world) machineState(id string) map[string]any {
	gm := w.machines[id]
	if gm == nil {
		return map[string]any{"err": "no machine " + id}
	}
	l := gm.m.Local()
	info := l.Info()
	revoked := l.RevokedGrants()
	if revoked == nil {
		revoked = []string{}
	}
	return map[string]any{"name": info.MachineName, "paused": info.GetStatus().GetPaused(), "revoked": revoked}
}

func (w *world) stopMachine(id string) error {
	gm := w.machines[id]
	if gm == nil {
		return fmt.Errorf("no machine %s", id)
	}
	delete(w.machines, id)
	gm.stop()
	<-gm.done
	gm.m.Close()
	for deadline := time.Now().Add(20 * time.Second); w.online(id); time.Sleep(50 * time.Millisecond) {
		if time.Now().After(deadline) {
			return fmt.Errorf("the relay still lists it online")
		}
	}
	return nil
}

func (w *world) login(account, password string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	key, err := identity.GenerateKey()
	if err != nil {
		return err
	}
	res, err := machine.LogInTo(ctx, http.DefaultClient, w.url, account, password, &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_DEVICE,
		PublicKey: identity.MarshalPublicKey(key.Public()), Label: "go phone", Platform: "ios"})
	if err != nil {
		return err
	}
	tr := identity.NewTrust(res.OwnerId)
	if _, err := tr.AcceptRootChain(res.RootChain); err != nil {
		return err
	}
	creds := &identityv1.Credentials{RootChain: res.RootChain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: res.Credential}}
	d := &peer.Dialer{RelayURL: w.url, Role: relayv1.Role_ROLE_OWNER, Key: key,
		Credentials: func() *identityv1.Credentials { return creds }, Trust: tr}
	c, err := d.Connect(ctx)
	if err != nil {
		return err
	}
	hc, err := c.ControlContext(ctx)
	if err != nil {
		c.Close()
		return err
	}
	w.pc = c
	w.ctl = relayv1connect.NewOwnerControlServiceClient(hc, "http://relay", transport.ClientNoCompression)
	return nil
}

func (w *world) stored() map[string]any {
	out := map[string]any{}
	owner := w.rs.SingleOwner()
	chain, err := w.rs.RootChain(owner)
	if err != nil {
		return map[string]any{"err": err.Error()}
	}
	tr := identity.NewTrust(owner)
	if _, err := tr.AcceptRootChain(chain); err != nil {
		return map[string]any{"err": err.Error()}
	}
	st := w.rs.Store()
	targets, err := st.PushTargets(owner)
	if err != nil {
		return map[string]any{"err": err.Error()}
	}
	push := []map[string]any{}
	for _, t := range targets {
		dc, _, err := tr.VerifyDeviceCert(t.DeviceCert)
		if err != nil {
			return map[string]any{"err": "push device cert: " + err.Error()}
		}
		var reg identityv1.PushRegistration
		pub, err := identity.SelfSigned(t.Registration, &reg, (*identityv1.PushRegistration).GetDevicePublicKey)
		if err != nil {
			return map[string]any{"err": "push registration: " + err.Error()}
		}
		if string(identity.MarshalPublicKey(pub)) != string(dc.DevicePublicKey) || reg.OwnerId != owner {
			return map[string]any{"err": "push registration of another device"}
		}
		push = append(push, map[string]any{"token": reg.Token, "kinds": reg.Kinds, "service": reg.Service,
			"env": reg.Environment, "notice": base64.StdEncoding.EncodeToString(reg.NoticePublicKey)})
	}
	out["push"] = push
	if b, ok, err := st.Boundary(owner); err != nil {
		return map[string]any{"err": err.Error()}
	} else if ok {
		p, err := tr.VerifyBoundary(b.Card, b.DeviceCert)
		if err != nil {
			return map[string]any{"err": "boundary: " + err.Error()}
		}
		rules := []map[string]any{}
		for _, r := range p.Rules {
			rules = append(rules, map[string]any{"category": r.Category, "patterns": r.Patterns, "recipient_kinds": r.RecipientKinds})
		}
		out["boundary"] = map[string]any{"rules": rules}
	}
	cards, err := st.Cards(owner)
	if err != nil {
		return map[string]any{"err": err.Error()}
	}
	cm := map[string]any{}
	for id, c := range cards {
		card, _, err := tr.VerifyCard(c.Card, c.DeviceCert)
		if err != nil {
			return map[string]any{"err": "card: " + err.Error()}
		}
		cm[id] = map[string]any{"name": card.Name, "kind": card.Kind}
	}
	out["cards"] = cm
	return out
}

func main() {
	tmp, err := os.MkdirTemp("", "aide-owner-world-")
	must(err)
	defer os.RemoveAll(tmp)
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	rs, err := relay.New(relay.Config{DataDir: filepath.Join(tmp, "relay"), Logger: quiet})
	must(err)
	defer rs.Close()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	must(err)
	go http.Serve(ln, rs.Handler())
	w := &world{rs: rs, url: "http://" + ln.Addr().String(), tmp: tmp, machines: map[string]*goMachine{}}
	code, err := rs.SetupCode()
	must(err)
	enc := json.NewEncoder(os.Stdout)
	must(enc.Encode(map[string]string{"url": w.url, "code": code}))

	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 1<<20)
	for in.Scan() {
		var c struct{ Op, Account, Password, KeyID, Name, MachineID string }
		must(json.Unmarshal(in.Bytes(), &c))
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
		switch c.Op {
		case "online":
			must(enc.Encode(map[string]any{"online": rs.OwnerOnline(rs.SingleOwner())}))
		case "login":
			must(enc.Encode(map[string]any{"err": errText(w.login(c.Account, c.Password))}))
		case "devices":
			res, err := w.ctl.ListDevices(ctx, &relayv1.ListDevicesRequest{})
			ds := []map[string]any{}
			if err == nil {
				for _, d := range res.Devices {
					ds = append(ds, map[string]any{"keyId": d.KeyId, "label": d.Label, "online": d.Online, "platform": d.Platform})
				}
			}
			must(enc.Encode(map[string]any{"devices": ds, "err": errText(err)}))
		case "remove":
			_, err := w.ctl.RemoveDevice(ctx, &relayv1.RemoveDeviceRequest{KeyId: c.KeyID})
			must(enc.Encode(map[string]any{"err": errText(err)}))
		case "stored":
			must(enc.Encode(w.stored()))
		case "machine":
			id, err := w.machine(c.Account, c.Password, c.Name)
			must(enc.Encode(map[string]any{"machineId": id, "err": errText(err)}))
		case "machineState":
			must(enc.Encode(w.machineState(c.MachineID)))
		case "stopMachine":
			must(enc.Encode(map[string]any{"err": errText(w.stopMachine(c.MachineID))}))
		default:
			must(fmt.Errorf("unknown op %q", c.Op))
		}
		cancel()
	}
	if w.pc != nil {
		w.pc.Close()
	}
	for id := range w.machines {
		w.stopMachine(id)
	}
}
