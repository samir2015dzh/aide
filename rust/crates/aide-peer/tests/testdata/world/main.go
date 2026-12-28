// Command world runs, for aide-peer's tests, a Go relay and a Go machine
// (with a fake coding agent and a project "demo"), an agent client's
// credentials the relay issued, as the MCP gateway's are, and a second
// machine's, logged in but not running, for the Rust machine end.
//
// It prints one JSON line once the machine is connected, then answers
// commands, a JSON line each on stdin, with a JSON line each, until stdin
// closes:
//
//   - {"op":"tunnel","machineId":…,"path":…}: dials the relay as the agent,
//     opens a tunnel to the machine, runs ClientHandshake and GETs path on
//     its HTTP/2: {"status","body","err"}.
//   - {"op":"refuse","reason":…,"message":…}: the bytes transport.Refuse
//     writes to an opener that takes a refusal: {"bytes"}.
//   - {"op":"probe","url":…}: transport.Probe within 5 s: {"err"}.
package main

import (
	"bufio"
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

	// The second machine: logged in, its credentials for the Rust end.
	mkey, err := identity.GenerateKey()
	must(err)
	mres, err := machine.LogInTo(ctx, http.DefaultClient, url, account, password, &relayv1.Joiner{Kind: relayv1.JoinKind_JOIN_KIND_MACHINE,
		PublicKey: identity.MarshalPublicKey(mkey.Public()), Label: "rust"})
	must(err)
	mder, err := x509.MarshalPKCS8PrivateKey(mkey.Key)
	must(err)
	mcreds := &identityv1.Credentials{RootChain: mres.RootChain, MachineName: mres.MachineName,
		Subject: &identityv1.Credentials_MachineCert{MachineCert: mres.Credential}}

	must(json.NewEncoder(os.Stdout).Encode(map[string]string{
		"url": url, "ownerId": rs.SingleOwner(), "machineId": n.MachineID(), "machineName": "m1",
		"key": base64.StdEncoding.EncodeToString(der), "grant": b64(grant), "rootChain": b64(chain),
		"rustMachineId":  identity.MachineID(identity.MarshalPublicKey(mkey.Public())),
		"rustMachineKey": base64.StdEncoding.EncodeToString(mder), "rustMachineCreds": b64(mcreds),
	}))

	agentCreds := &identityv1.Credentials{RootChain: chain, Subject: &identityv1.Credentials_Grant{Grant: grant}}
	trust := identity.NewTrust(rs.SingleOwner())
	_, err = trust.AcceptRootChain(chain)
	must(err)
	in := bufio.NewScanner(os.Stdin)
	out := json.NewEncoder(os.Stdout)
	for in.Scan() {
		var c struct{ Op, MachineID, Path, Reason, Message, URL string }
		must(json.Unmarshal(in.Bytes(), &c))
		switch c.Op {
		case "tunnel":
			status, body, err := tunnel(ctx, url, key, agentCreds, trust, c.MachineID, c.Path)
			must(out.Encode(map[string]any{"status": status, "body": body, "err": errText(err)}))
		case "refuse":
			a, b := net.Pipe()
			go transport.Refuse(a, &relayv1.StreamHeader{TakesRefusal: true}, c.Reason, c.Message)
			got, _ := io.ReadAll(b)
			must(out.Encode(map[string]string{"bytes": base64.StdEncoding.EncodeToString(got)}))
		case "probe":
			pctx, cancel := context.WithTimeout(ctx, 5*time.Second)
			err := transport.Probe(pctx, c.URL, http.DefaultClient)
			cancel()
			must(out.Encode(map[string]string{"err": errText(err)}))
		default:
			must(fmt.Errorf("no op %q", c.Op))
		}
	}
}

func errText(err error) string {
	if err == nil {
		return ""
	}
	return err.Error()
}

// tunnel is what an agent does to reach a machine: dial the relay, open a
// tunnel, the end-to-end handshake, then HTTP/2 in it.
func tunnel(ctx context.Context, url string, key *identity.SoftwareKey, creds *identityv1.Credentials, trust *identity.Trust,
	machineID, path string) (int, string, error) {
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	d := &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_CLIENT, Key: key,
		Credentials: func() *identityv1.Credentials { return creds }}
	rc, err := d.Dial(ctx)
	if err != nil {
		return 0, "", err
	}
	defer rc.Close()
	raw, err := rc.OpenTunnel(machineID)
	if err != nil {
		return 0, "", err
	}
	tc, _, err := transport.ClientHandshake(ctx, raw, key.CryptoSigner(), func() *identityv1.Credentials { return creds }, trust, machineID)
	if err != nil {
		raw.Close()
		return 0, "", err
	}
	hc, err := transport.NewTunnelClient(tc)
	if err != nil {
		return 0, "", err
	}
	defer hc.Close()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, "https://machine"+path, nil)
	if err != nil {
		return 0, "", err
	}
	res, err := hc.Do(req)
	if err != nil {
		return 0, "", err
	}
	defer res.Body.Close()
	b, err := io.ReadAll(res.Body)
	return res.StatusCode, string(b), err
}
