// Command world runs, for aide-peer's tests, a Go relay and a Go machine
// (with a fake coding agent and a project "demo"), and an agent client's
// credentials the relay issued, as the MCP gateway's are.
//
// It prints one JSON line once the machine is connected, then waits for
// stdin to close.
package main

import (
	"context"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"time"

	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
)

const account, password = "owner", "correct horse battery"

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "world:", err)
		os.Exit(1)
	}
}

func gitRepo(dir string) {
	must(os.MkdirAll(dir, 0o755))
	must(os.WriteFile(filepath.Join(dir, "README.md"), []byte("x\n"), 0o644))
	env := append(os.Environ(), "GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@t", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@t")
	for _, args := range [][]string{{"init", "-q", "-b", "main"}, {"add", "-A"}, {"commit", "-q", "-m", "init"}} {
		cmd := exec.Command("git", args...)
		cmd.Dir, cmd.Env = dir, env
		out, err := cmd.CombinedOutput()
		if err != nil {
			must(fmt.Errorf("git %v: %v %s", args, err, out))
		}
	}
}

func b64(m proto.Message) string {
	b, err := proto.Marshal(m)
	must(err)
	return base64.StdEncoding.EncodeToString(b)
}

func main() {
	tmp, err := os.MkdirTemp("", "aide-peer-world-")
	must(err)
	defer os.RemoveAll(tmp)
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	rs, err := relay.New(relay.Config{DataDir: filepath.Join(tmp, "relay"), Logger: quiet})
	must(err)
	defer rs.Close()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	must(err)
	go http.Serve(ln, rs.Handler())
	url := "http://" + ln.Addr().String()

	code, _ := rs.SetupCode()
	device, _ := identity.GenerateKey()
	_, err = relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, url).SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code,
		Account: account, Password: password, Joiner: &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_DEVICE, PublicKey: identity.MarshalPublicKey(device.Public()), Label: "pc"}})
	must(err)

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	n, err := machine.Open(machine.Config{DataDir: filepath.Join(tmp, "m1"), Logger: quiet,
		Providers: map[string]provider.Provider{"claude": fake.Provider{}}})
	must(err)
	must(n.LogIn(ctx, url, account, password, "m1", io.Discard))
	repo := filepath.Join(tmp, "repo")
	gitRepo(repo)
	_, err = n.ApplyLocal(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_AddProject{AddProject: &identityv1.AddProject{
		ProjectId: "demo", Path: repo, Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE}}})
	must(err)
	go n.Run(ctx)
	online := func() bool {
		es, _ := rs.MachineEntries(rs.SingleOwner())
		for _, e := range es {
			if e.GetOnline() { // the one machine
				return true
			}
		}
		return false
	}
	for deadline := time.Now().Add(20 * time.Second); !online(); time.Sleep(50 * time.Millisecond) {
		if time.Now().After(deadline) {
			must(fmt.Errorf("the machine did not connect"))
		}
	}

	key, err := identity.GenerateKey()
	must(err)
	grant, chain, err := rs.IssueGrant(account, password, identity.MarshalPublicKey(key.Public()), "rust test", "")
	must(err)
	der, err := x509.MarshalPKCS8PrivateKey(key.Key)
	must(err)
	must(json.NewEncoder(os.Stdout).Encode(map[string]string{
		"url": url, "ownerId": rs.SingleOwner(), "machineId": n.MachineID(), "machineName": "m1",
		"key": base64.StdEncoding.EncodeToString(der), "grant": b64(grant), "rootChain": b64(chain),
	}))
	io.Copy(io.Discard, os.Stdin)
}
