// Command goerase runs, for aide-owner's erase test, a Go relay not yet
// set up, a Go machine and one of the owner's devices in Go, to look at
// what the Rust owner's erasing everything did from the other side.
//
// It prints {"url","code"} (the relay's address and its setup code), then
// answers commands, a JSON line each on stdin, with a JSON line each,
// until stdin closes:
//
//   - {"op":"login","account","password"}: a Go device logs in with them
//     and connects as the owner: {"err"}.
//   - {"op":"machine","account","password","name"}: a Go machine on its
//     own (a server's) logs in with them and runs: {"machineId","err"}.
//   - {"op":"machineEnd"}: waits up to 60 s for the machine's run to end;
//     once it ended because the owner erased everything, erases the
//     machine as aided does: {"ended","erased","eraseErr","left":[names
//     left in its data directory]}.
//   - {"op":"refused"}: the Go device dials the relay again as the owner:
//     {"err"}, the relay's refusal.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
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
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/peer"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
)

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "goerase:", err)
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
	url, tmp string
	quiet    *slog.Logger
	dialer   *peer.Dialer
	pc       *peer.Client
	mcfg     machine.Config
	stop     context.CancelFunc
	ran      chan error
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
	w.dialer = &peer.Dialer{RelayURL: w.url, Role: relayv1.Role_ROLE_OWNER, Key: key,
		Credentials: func() *identityv1.Credentials { return creds }, Trust: tr}
	c, err := w.dialer.Connect(ctx)
	if err != nil {
		return err
	}
	w.pc = c
	return nil
}

func (w *world) machine(account, password, name string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	w.mcfg = machine.Config{DataDir: filepath.Join(w.tmp, name), Logger: w.quiet, SelfErase: true}
	n, err := machine.Open(w.mcfg)
	if err != nil {
		return "", err
	}
	err = n.LogIn(ctx, w.url, account, password, name, io.Discard)
	id := n.MachineID()
	n.Close()
	if err != nil {
		return "", err
	}
	n, err = machine.Open(w.mcfg)
	if err != nil {
		return "", err
	}
	run, stop := context.WithCancel(context.Background())
	w.stop, w.ran = stop, make(chan error, 1)
	go func() {
		err := n.Run(run)
		n.Close()
		w.ran <- err
	}()
	return id, nil
}

func (w *world) machineEnd() map[string]any {
	select {
	case err := <-w.ran:
		out := map[string]any{"ended": true, "erased": errors.Is(err, machine.ErrErased), "err": errText(err)}
		if errors.Is(err, machine.ErrErased) {
			_, err := machine.Erase(w.mcfg, filepath.Join(w.tmp, "kept"))
			out["eraseErr"] = errText(err)
		}
		left := []string{}
		entries, _ := os.ReadDir(w.mcfg.DataDir)
		for _, e := range entries {
			left = append(left, e.Name())
		}
		out["left"] = left
		return out
	case <-time.After(60 * time.Second):
		return map[string]any{"ended": false}
	}
}

func main() {
	tmp, err := os.MkdirTemp("", "aide-owner-erase-")
	must(err)
	defer os.RemoveAll(tmp)
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	rs, err := relay.New(relay.Config{DataDir: filepath.Join(tmp, "relay"), Logger: quiet})
	must(err)
	defer rs.Close()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	must(err)
	go http.Serve(ln, rs.Handler())
	w := &world{url: "http://" + ln.Addr().String(), tmp: tmp, quiet: quiet}
	code, err := rs.SetupCode()
	must(err)
	enc := json.NewEncoder(os.Stdout)
	must(enc.Encode(map[string]string{"url": w.url, "code": code}))

	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 1<<20)
	for in.Scan() {
		var c struct{ Op, Account, Password, Name string }
		must(json.Unmarshal(in.Bytes(), &c))
		switch c.Op {
		case "login":
			must(enc.Encode(map[string]any{"err": errText(w.login(c.Account, c.Password))}))
		case "machine":
			id, err := w.machine(c.Account, c.Password, c.Name)
			must(enc.Encode(map[string]any{"machineId": id, "err": errText(err)}))
		case "machineEnd":
			must(enc.Encode(w.machineEnd()))
		case "refused":
			ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
			c, err := w.dialer.Connect(ctx)
			if err == nil {
				_, err = c.ControlContext(ctx)
				c.Close()
			}
			cancel()
			must(enc.Encode(map[string]any{"err": errText(err)}))
		default:
			must(fmt.Errorf("unknown op %q", c.Op))
		}
	}
	if w.stop != nil {
		w.stop()
		select {
		case <-w.ran:
		case <-time.After(10 * time.Second):
		}
	}
	if w.pc != nil {
		w.pc.Close()
	}
}
