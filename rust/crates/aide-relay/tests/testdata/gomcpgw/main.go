// Command gomcpgw is the Go end of aide-relay's MCP gateway tests
// (rust/crates/aide-relay/tests/mcpgw.rs): the Go relay with its gateway,
// as `aide-relay serve --mcp` runs them, for the tests to ask what the Rust
// one is asked and compare the answers; and the owner's first device, which
// sets a relay up.
//
//	gomcpgw serve KEY        a Go relay, set up, serving its gateway at /mcp/KEY:
//	                         prints {"url": …, "dir": …}, serves until stdin closes
//	gomcpgw setup URL CODE   sets the relay at URL up
//	gomcpgw machine URL      a Go machine logged in to the relay at URL (a fake
//	                         coding agent, projects "demo" in place and "wt" in
//	                         worktrees): prints {"machineId": …} once it is
//	                         online, runs until stdin closes
package main

import (
	"context"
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

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
	"github.com/samir2015dzh/aide/internal/sqlitedb"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/mcpgw"
	"github.com/samir2015dzh/aide/pkg/relay"
)

const (
	account  = "owner@example.com"
	password = "correct horse battery staple"
)

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "gomcpgw:", err)
		os.Exit(1)
	}
}

func main() {
	if len(os.Args) < 2 {
		fmt.Fprintln(os.Stderr, "usage: gomcpgw serve KEY | setup URL CODE | machine URL")
		os.Exit(2)
	}
	switch os.Args[1] {
	case "serve":
		serve(os.Args[2])
	case "setup":
		must(setUp(os.Args[2], os.Args[3]))
	case "machine":
		runMachine(os.Args[2])
	default:
		fmt.Fprintln(os.Stderr, "unknown mode", os.Args[1])
		os.Exit(2)
	}
}

// setUp sets the relay at url up, as the owner's first device does.
func setUp(url, code string) error {
	device, err := identity.GenerateKey()
	if err != nil {
		return err
	}
	_, err = relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, url).SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code,
		Account: account, Password: password, Joiner: &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_DEVICE,
			PublicKey: identity.MarshalPublicKey(device.Public()), Label: "pc"}})
	return err
}

// serve runs the Go relay and its gateway as cmd/aide-relay's startMCP does.
func serve(key string) {
	tmp, err := os.MkdirTemp("", "aide-gomcpgw-")
	must(err)
	defer os.RemoveAll(tmp)
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	rs, err := relay.New(relay.Config{DataDir: tmp, Logger: quiet})
	must(err)
	defer rs.Close()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	must(err)
	url := "http://" + ln.Addr().String()
	db, err := sqlitedb.Open(filepath.Join(tmp, "mcp.db"), []string{mcpgw.Schema(false)})
	must(err)
	vault, err := mcpgw.KeyFileVault(filepath.Join(tmp, "mcp-vault.key"), true)
	must(err)
	gw, err := mcpgw.New(mcpgw.Config{Issuer: url, ResourceURL: url + "/mcp/" + key, KeyedResource: true, Relay: rs,
		Backend: &mcpgw.SQLBackend{DB: db}, Vault: vault, Accounts: mcpgw.SingleOwner{Relay: rs}, Logger: quiet})
	must(err)
	defer gw.Close()
	mux := http.NewServeMux()
	rs.Mount(mux)
	gw.Mount(mux)
	// An address without the key, or with a wrong one (as cmd/aide-relay
	// serve --mcp answers it).
	noKey := func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, "This server's MCP address has a key in it. Copy it in Aide: Settings › Connect › Assistants. Or run aide-relay mcp-url on the server.", http.StatusNotFound)
	}
	mux.HandleFunc("/mcp", noKey)
	mux.HandleFunc("/mcp/", noKey)
	go http.Serve(ln, mux)
	code, _ := rs.SetupCode()
	must(setUp(url, code))
	must(json.NewEncoder(os.Stdout).Encode(map[string]string{"url": url, "dir": tmp}))
	io.Copy(io.Discard, os.Stdin)
}

func gitRepo(dir string) {
	must(os.MkdirAll(dir, 0o755))
	must(os.WriteFile(filepath.Join(dir, "README.md"), []byte("x\n"), 0o644))
	env := append(os.Environ(), "GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@t", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@t",
		"GIT_AUTHOR_DATE=2026-01-01T00:00:00Z", "GIT_COMMITTER_DATE=2026-01-01T00:00:00Z")
	for _, args := range [][]string{{"init", "-q", "-b", "main"}, {"add", "-A"}, {"commit", "-q", "-m", "init"}} {
		cmd := exec.Command("git", args...)
		cmd.Dir, cmd.Env = dir, env
		if out, err := cmd.CombinedOutput(); err != nil {
			must(fmt.Errorf("git %v: %v %s", args, err, out))
		}
	}
}

// runMachine runs a Go machine logged in to the relay at url, until stdin
// closes.
func runMachine(url string) {
	tmp, err := os.MkdirTemp("", "aide-gomcpgw-machine-")
	must(err)
	defer os.RemoveAll(tmp)
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	n, err := machine.Open(machine.Config{DataDir: filepath.Join(tmp, "m1"), Logger: quiet,
		Providers: map[string]provider.Provider{"claude": fake.Provider{}}})
	must(err)
	must(n.LogIn(ctx, url, account, password, "m1", io.Discard))
	for _, p := range []struct {
		id string
		ws identityv1.Workspace
	}{{"demo", identityv1.Workspace_WORKSPACE_IN_PLACE}, {"wt", identityv1.Workspace_WORKSPACE_WORKTREE}} {
		dir := filepath.Join(tmp, p.id)
		gitRepo(dir)
		_, err = n.ApplyLocal(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_AddProject{AddProject: &identityv1.AddProject{
			ProjectId: p.id, Path: dir, Workspace: p.ws}}})
		must(err)
	}
	done := make(chan struct{})
	go func() {
		n.Run(ctx)
		close(done)
	}()
	for deadline := time.Now().Add(20 * time.Second); !n.Connected(); time.Sleep(50 * time.Millisecond) {
		if time.Now().After(deadline) {
			must(fmt.Errorf("the machine did not connect"))
		}
	}
	must(json.NewEncoder(os.Stdout).Encode(map[string]string{"machineId": n.MachineID(), "dir": tmp}))
	io.Copy(io.Discard, os.Stdin)
	cancel()
	<-done
}
