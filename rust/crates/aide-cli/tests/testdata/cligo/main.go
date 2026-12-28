// Command cligo is the Go CLI's side of aide-cli's tests.
//
//	cligo tools   prints the tools (cli.Tools) as JSON
//	cligo world   runs a Go relay and a Go machine (a fake coding agent, a
//	              projects "demo" in place and "wt" in worktrees), an agent client the relay issued a grant,
//	              and an HTTP endpoint that runs cli.Exec for it (POST a
//	              JSON list of args, get {doc, code}); it prints one JSON
//	              line of what the Rust side needs, then waits for stdin to
//	              close.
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
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/cli"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
	"github.com/samir2015dzh/aide/pkg/transport"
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
	if len(os.Args) < 2 {
		fmt.Fprintln(os.Stderr, "usage: cligo tools|world")
		os.Exit(2)
	}
	switch os.Args[1] {
	case "tools":
		e := json.NewEncoder(os.Stdout)
		e.SetIndent("", "  ")
		e.SetEscapeHTML(false)
		must(e.Encode(cli.Tools()))
	case "world":
		world()
	default:
		fmt.Fprintln(os.Stderr, "unknown mode", os.Args[1])
		os.Exit(2)
	}
}

func world() {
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
	setup, err := relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, url).SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code,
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
	wt := filepath.Join(tmp, "wt")
	gitRepo(wt)
	_, err = n.ApplyLocal(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_AddProject{AddProject: &identityv1.AddProject{
		ProjectId: "wt", Path: wt, Workspace: identityv1.Workspace_WORKSPACE_WORKTREE}}})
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

	// The agent the session tests run as, and two that write to each other
	// (with inboxes, and cards the owner's device published).
	agents := map[string]*agent{"": newAgent(rs, "rust test", false), "a": newAgent(rs, "claude bot", true), "b": newAgent(rs, "codex helper", true)}
	publishCards(ctx, url, rs.SingleOwner(), setup.RootChain, device, setup.Credential, agents)
	mux := http.NewServeMux()
	mux.HandleFunc("/exec", func(w http.ResponseWriter, r *http.Request) {
		var args []string
		if err := json.NewDecoder(r.Body).Decode(&args); err != nil {
			http.Error(w, err.Error(), 400)
			return
		}
		ag := agents[r.URL.Query().Get("who")]
		doc, code := cli.Exec(r.Context(), cli.ExecOptions{Identity: ag.id(url, rs.SingleOwner()), HTTPClient: http.DefaultClient, Peer: ag.peer}, args)
		json.NewEncoder(w).Encode(map[string]any{"doc": string(doc), "code": code})
	})
	eln, err := net.Listen("tcp", "127.0.0.1:0")
	must(err)
	go http.Serve(eln, mux)
	info := map[string]string{"url": url, "exec": "http://" + eln.Addr().String() + "/exec", "ownerId": rs.SingleOwner(), "machineId": n.MachineID()}
	for who, ag := range agents {
		der, err := x509.MarshalPKCS8PrivateKey(ag.key.Key)
		must(err)
		info[who+"key"], info[who+"grant"], info[who+"rootChain"] = base64.StdEncoding.EncodeToString(der), b64(ag.grant), b64(ag.chain)
		info[who+"inboxKey"] = base64.StdEncoding.EncodeToString(ag.inbox)
	}
	for _, ag := range agents {
		defer ag.peer.Close()
	}
	must(json.NewEncoder(os.Stdout).Encode(info))
	io.Copy(io.Discard, os.Stdin)
}

// An agent of the owner's: its key, grant and (for one that takes
// messages) inbox key.
type agent struct {
	key   *identity.SoftwareKey
	grant *identityv1.Signed
	chain *identityv1.RootChain
	g     *identityv1.Grant
	inbox []byte
	peer  *cli.Peer
}

func newAgent(rs *relay.Server, label string, inbox bool) *agent {
	key, err := identity.GenerateKey()
	must(err)
	grant, chain, err := rs.IssueGrant(account, password, identity.MarshalPublicKey(key.Public()), label, "")
	must(err)
	g := &identityv1.Grant{}
	must(identity.Unverified(grant, g))
	ag := &agent{key: key, grant: grant, chain: chain, g: g, peer: &cli.Peer{}}
	if inbox {
		ag.inbox, _, err = identity.NewInboxKey()
		must(err)
	}
	return ag
}

func (ag *agent) id(url, ownerID string) cli.Identity {
	id := cli.Identity{RelayURL: url, OwnerID: ownerID, Key: ag.key, RootChain: ag.chain, Grant: ag.grant}
	if ag.inbox != nil {
		id.InboxKey, id.TakesMessages = ag.inbox, "poll"
	}
	return id
}

// publishCards does what the owner's app does for its agents: their
// cards, and an information boundary.
func publishCards(ctx context.Context, url, ownerID string, chain *identityv1.RootChain, device *identity.SoftwareKey, cert *identityv1.Signed, agents map[string]*agent) {
	creds := &identityv1.Credentials{RootChain: chain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: cert}}
	d := &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_OWNER, Key: device, Credentials: func() *identityv1.Credentials { return creds }}
	conn, err := d.Dial(ctx)
	must(err)
	defer conn.Close()
	hc, err := conn.Control()
	must(err)
	owner := relayv1connect.NewOwnerControlServiceClient(hc, "http://relay", transport.ClientNoCompression)
	var cards []*identityv1.Signed
	for _, ag := range agents {
		c, err := identity.Sign(&identityv1.ContactCard{OwnerId: ownerID, ClientId: ag.g.ClientId, ClientPublicKey: ag.g.ClientPublicKey, Name: ag.g.ClientLabel,
			Kind: "cli", IssuedAt: timestamppb.Now()}, device)
		must(err)
		cards = append(cards, c)
	}
	_, err = owner.PublishCards(ctx, &relayv1.PublishCardsRequest{Cards: cards})
	must(err)
	p, err := identity.Sign(&identityv1.BoundaryPolicy{OwnerId: ownerID, IssuedAt: timestamppb.Now(),
		Rules: []*identityv1.BoundaryRule{{Category: "secrets", Patterns: []string{`(?i)password\s*=\s*\S+`}}}}, device)
	must(err)
	_, err = owner.PublishBoundaryPolicy(ctx, &relayv1.PublishBoundaryPolicyRequest{Boundary: &relayv1.Boundary{Policy: p, DeviceCert: cert}})
	must(err)
}
