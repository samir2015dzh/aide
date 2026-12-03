package e2e

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"connectrpc.com/connect"
	"github.com/coder/websocket"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// The relay's side of the concurrency audit of 2026-12-03 (工单 #239),
// against a real aide-relay: what a user of the server sees.

// relayServer is an aide-relay serve of its own.
type relayServer struct {
	t     *testing.T
	bin   string
	data  string
	url   string
	serve []string
	proc  *proc
	pub   relayv1connect.RelayPublicServiceClient
}

func startRelayServer(t *testing.T) *relayServer {
	t.Helper()
	port := freePort(t)
	r := &relayServer{t: t, bin: filepath.Join(binaries(t), "aide-relay"), data: filepath.Join(t.TempDir(), "relay"), url: fmt.Sprintf("http://127.0.0.1:%d", port)}
	r.serve = []string{"serve", "--data-dir", r.data, "--listen", fmt.Sprintf("127.0.0.1:%d", port)}
	r.pub = relayv1connect.NewRelayPublicServiceClient(http.DefaultClient, r.url)
	r.restart()
	return r
}

// restart starts it (again).
func (r *relayServer) restart() {
	r.t.Helper()
	if r.proc != nil {
		r.proc.stop()
	}
	r.proc = start(r.t, "relay", nil, r.bin, r.serve...)
	eventually(r.t, 20*time.Second, "relay up", func() bool { return strings.Contains(r.proc.output(), "relay listening") })
}

// setUp sets it up with the test account, from a device.
func (r *relayServer) setUp() {
	r.t.Helper()
	code := strings.TrimSpace(run(r.t, nil, 10*time.Second, r.bin, "setup-code", "--data-dir", r.data).stdout)
	_, dj := relayJoiner(relayv1.JoinKind_JOIN_KIND_DEVICE, "mac")
	if _, err := r.pub.SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code, Account: testAccount, Password: testPassword, Joiner: dj}); err != nil {
		r.t.Fatal(err)
	}
}

// logIn logs in what j says with password.
func (r *relayServer) logIn(j *relayv1.Joiner, password string) *relayv1.LogInResponse {
	r.t.Helper()
	res, err := r.pub.LogIn(context.Background(), &relayv1.LogInRequest{Account: testAccount, Password: password, Joiner: j})
	if err != nil {
		r.t.Fatal(err)
	}
	return res
}

// dial connects with a credential, as role.
func (r *relayServer) dial(role relayv1.Role, key *identity.SoftwareKey, creds *identityv1.Credentials) (*transport.RelayConn, error) {
	d := &transport.Dialer{RelayURL: r.url, Role: role, Key: key, Credentials: func() *identityv1.Credentials { return creds }}
	return d.Dial(context.Background())
}

// machineControl is a machine's control calls on its connection.
func machineControl(t *testing.T, c *transport.RelayConn) relayv1connect.MachineControlServiceClient {
	t.Helper()
	hc, err := c.Control()
	if err != nil {
		t.Fatal(err)
	}
	return relayv1connect.NewMachineControlServiceClient(hc, "http://relay", transport.ClientNoCompression)
}

func relayJoiner(kind relayv1.JoinKind, label string) (*identity.SoftwareKey, *relayv1.Joiner) {
	k, _ := identity.GenerateKey()
	return k, &relayv1.Joiner{Kind: kind, PublicKey: identity.MarshalPublicKey(k.Public()), Label: label}
}

// TestRelayPasswordCommandWhileServing (#239 L-03): aide-relay password,
// run while the server runs, signs out an agent for good: the server
// removing a machine before it is restarted does not bring the agent
// back, and after the restart it is refused.
func TestRelayPasswordCommandWhileServing(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	r := startRelayServer(t)
	r.setUp()
	agentKey, aj := relayJoiner(relayv1.JoinKind_JOIN_KIND_AGENT, "agent")
	agent := r.logIn(aj, testPassword)
	agentCreds := &identityv1.Credentials{RootChain: agent.RootChain, Subject: &identityv1.Credentials_Grant{Grant: agent.Credential}}

	const newPassword = "a new password, typed on the server"
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, r.bin, "password", "--account", testAccount, "--data-dir", r.data)
	cmd.Stdin = strings.NewReader(newPassword + "\n")
	if out, err := cmd.CombinedOutput(); err != nil || !strings.Contains(string(out), "were signed out") {
		t.Fatalf("aide-relay password: %v\n%s", err, out)
	}

	// Before it is restarted, the server removes a machine (it leaves).
	mk, mj := relayJoiner(relayv1.JoinKind_JOIN_KIND_MACHINE, "laptop")
	m := r.logIn(mj, newPassword)
	mc, err := r.dial(relayv1.Role_ROLE_MACHINE, mk, &identityv1.Credentials{RootChain: m.RootChain, Subject: &identityv1.Credentials_MachineCert{MachineCert: m.Credential}})
	if err != nil {
		t.Fatal(err)
	}
	machineControl(t, mc).Leave(context.Background(), &relayv1.LeaveRequest{})
	mc.Close()

	r.restart()
	if c, err := r.dial(relayv1.Role_ROLE_CLIENT, agentKey, agentCreds); !errors.Is(err, transport.ErrAdmission) {
		if c != nil {
			c.Close()
		}
		t.Fatalf("the agent the password command signed out connects again: %v", err)
	}
}

// TestRelayClosesWithConnectionBeingAdmitted (#239 L-04): aide-relay
// stops at once on SIGTERM while a connection has not said who it is yet.
func TestRelayClosesWithConnectionBeingAdmitted(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	unixOnly(t, "SIGTERM")
	r := startRelayServer(t)
	wsURL, _ := transport.WebSocketURL(r.url, "/v1/connect")
	ws, _, err := websocket.Dial(context.Background(), wsURL, &websocket.DialOptions{Subprotocols: []string{"aide.v1"}})
	if err != nil {
		t.Fatal(err)
	}
	conn := transport.NetConnFromWS(ws)
	defer conn.Close()
	var ch relayv1.Challenge
	if err := transport.ReadFrame(conn, &ch); err != nil {
		t.Fatal(err)
	}
	stopGroup(r.proc.cmd.Process.Pid)
	select {
	case <-r.proc.done:
	case <-time.After(5 * time.Second):
		t.Fatalf("aide-relay did not stop while a connection was being admitted:\n%s", r.proc.output())
	}
}

// TestRelayConcurrentGuessesLock (#239 L-02): wrong passwords sent at
// once lock the account after five, as one after the other do.
func TestRelayConcurrentGuessesLock(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	r := startRelayServer(t)
	r.setUp()
	const guesses = 18
	var wg sync.WaitGroup
	codes := make(chan connect.Code, guesses)
	for i := range guesses {
		wg.Add(1)
		go func() {
			defer wg.Done()
			_, aj := relayJoiner(relayv1.JoinKind_JOIN_KIND_AGENT, "agent")
			_, err := r.pub.LogIn(context.Background(), &relayv1.LogInRequest{Account: testAccount, Password: fmt.Sprintf("guess %d", i), Joiner: aj})
			codes <- connect.CodeOf(err)
		}()
	}
	wg.Wait()
	close(codes)
	compared := 0
	for c := range codes {
		switch c {
		case connect.CodePermissionDenied:
			compared++
		case connect.CodeResourceExhausted:
		default:
			t.Fatalf("a guess: %v", c)
		}
	}
	if compared > 5 {
		t.Fatalf("%d of %d wrong passwords sent at once were compared; the account locks after 5", compared, guesses)
	}
}

// TestRelayRemovedMachineNameFree (#239 L-05): a machine removed from the
// server, logged in again under a new key (erased and set up again),
// keeps its name instead of being named laptop-2.
func TestRelayRemovedMachineNameFree(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	r := startRelayServer(t)
	r.setUp()
	ctx := context.Background()
	mk, mj := relayJoiner(relayv1.JoinKind_JOIN_KIND_MACHINE, "laptop")
	m := r.logIn(mj, testPassword)
	c, err := r.dial(relayv1.Role_ROLE_MACHINE, mk, &identityv1.Credentials{RootChain: m.RootChain, Subject: &identityv1.Credentials_MachineCert{MachineCert: m.Credential}})
	if err != nil {
		t.Fatal(err)
	}
	ctl := machineControl(t, c)
	if _, err := ctl.ReportStatus(ctx, &relayv1.ReportStatusRequest{Name: "laptop", Version: "1"}); err != nil {
		t.Fatal(err)
	}
	ctl.Leave(ctx, &relayv1.LeaveRequest{})
	c.Close()
	_, again := relayJoiner(relayv1.JoinKind_JOIN_KIND_MACHINE, "laptop")
	if res := r.logIn(again, testPassword); res.MachineName != "laptop" {
		t.Fatalf("logged in again, the machine is named %q, not laptop", res.MachineName)
	}
}
