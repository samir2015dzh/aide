package e2e

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"maps"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/internal/connaddr"
)

// linuxServerImage is a fresh Ubuntu server with systemd running, and git
// for a project.
const linuxServerImage = `FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends systemd systemd-sysv dbus dbus-user-session curl ca-certificates openssl git && apt-get clean && rm -rf /var/lib/apt/lists/*
CMD ["/sbin/init"]
`

// TestLinuxUpdate (AIDE_DOCKER=1) is docs/machine-updates.md §7 on a
// Linux server logged in as root, with its systemd user service, and three
// signed releases A < B < C served by the test as GitHub serves them:
//
//  1. the install command installs A and pairs the machine;
//  2. B is published while a session runs: the machine finds it and stays
//     on A; once the session ends it restarts itself on B, with the same
//     machine ID;
//  3. the install command runs again: no pairing, the service restarts;
//  4. with automatic updates off, C is published: nothing happens until
//     `aided update --yes`, which installs C and restarts the service.
func TestLinuxUpdate(t *testing.T) {
	if os.Getenv("AIDE_DOCKER") != "1" {
		t.Skip("set AIDE_DOCKER=1")
	}
	bin := binaries(t)
	tmp := t.TempDir()
	ctx := context.Background()
	releases := newTestReleases(t)
	for _, v := range []string{"0.0.1", "0.0.2", "0.0.3"} {
		if os.Getenv("AIDE_E2E_AIDED") != "" {
			releases.addRust(t, v, "")
		} else {
			releases.add(t, v, nil)
		}
	}
	publish := releases.publish
	publish("0.0.1")

	// The owner, on a relay here.
	port := freePort(t)
	relayData := filepath.Join(tmp, "relay")
	relay := start(t, "relay", nil, filepath.Join(bin, "aide-relay"), "serve", "--data-dir", relayData, "--listen", fmt.Sprintf("127.0.0.1:%d", port))
	eventually(t, 20*time.Second, "relay up", func() bool { return strings.Contains(relay.output(), "relay listening") })
	claim := strings.TrimSpace(run(t, nil, 10*time.Second, filepath.Join(bin, "aide-relay"), "setup-code", "--data-dir", relayData).stdout)
	sockDir, _ := os.MkdirTemp("/tmp", "hm")
	t.Cleanup(func() { os.RemoveAll(sockDir) })
	sock := filepath.Join(sockDir, "o.sock")
	start(t, "owner", nil, filepath.Join(bin, "aided"), "run", "--owner", "--data-dir", filepath.Join(tmp, "owner"), "--socket", sock)
	app := newTestApp(t, sock)
	setup, err := app.client.Setup(ctx, &localv1.SetupRequest{RelayUrl: fmt.Sprintf("http://127.0.0.1:%d", port), SetupCode: claim, Account: testAccount, Password: testPassword, Label: "test-mac"})
	if err != nil {
		t.Fatal(err)
	}
	address := strings.Replace(connaddr.Format(fmt.Sprintf("http://127.0.0.1:%d", port), setup.OwnerId), "127.0.0.1", "host.docker.internal", 1)

	// The server.
	name, sh := startLinuxServer(t, "aide-update", "vps-1")
	// A project, and the scripted coding agents for the service.
	if out, err := sh(`git config --global user.email t@t && git config --global user.name t &&
		mkdir -p /srv/demo && cd /srv/demo && git init -q -b main && echo hi > README.md && git add -A && git commit -qm init &&
		mkdir -p /root/.config/systemd/user/aided.service.d &&
		printf '[Service]\nEnvironment=AIDE_FAKE_PROVIDERS=1\n' > /root/.config/systemd/user/aided.service.d/fake.conf`); err != nil {
		t.Fatalf("%v %s", err, out)
	}

	// 1. The piped install command in a terminal: accept root and choose
	// a data folder with spaces. Later commands and updates must find it
	// without an environment variable or a --data-dir argument.
	installCmd := releases.installCommand(address + " --name vps-1")
	install := exec.Command("docker", "exec", "-i", name, "script", "-q", "-e", "-c", installCmd, "/dev/null")
	input, err := install.StdinPipe()
	if err != nil {
		t.Fatal(err)
	}
	defer input.Close()
	var installOut syncBuffer
	install.Stdout, install.Stderr = &installOut, &installOut
	if err := install.Start(); err != nil {
		t.Fatal(err)
	}
	if _, err := fmt.Fprint(input, "\n/srv/aide data\n"); err != nil {
		t.Fatal(err)
	}
	var machineID string
	eventually(t, 60*time.Second, "the machine logged in", func() bool {
		machineID = loggedInMachine(installOut.String())
		return machineID != ""
	})
	if err := install.Wait(); err != nil {
		t.Fatalf("install: %v\n%s", err, installOut.String())
	}
	if out, err := sh(`readlink /root/.local/share/aide; test -f '/srv/aide data/machine/aided.db'`); err != nil || out != "/srv/aide data" {
		t.Fatalf("selected data directory: %v %s", err, out)
	}
	machineVersion := func() string {
		res, err := app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil {
			return ""
		}
		for _, m := range res.Machines {
			if m.MachineId == machineID && m.Online && m.Status != nil {
				return m.Status.Version
			}
		}
		return ""
	}
	eventually(t, 60*time.Second, "the machine online on 0.0.1", func() bool { return machineVersion() == "0.0.1" })
	if _, err := app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: machineID, ProjectId: "demo", Path: "/srv/demo"}); err != nil {
		t.Fatal(err)
	}

	// 2. B while a session runs.
	home := []string{"AIDE_HOME=" + filepath.Join(tmp, "agent")}
	login := start(t, "login", append(slices.Clone(home), loginEnv()...), filepath.Join(bin, "aide"), "auth", "login", connaddr.Format(fmt.Sprintf("http://127.0.0.1:%d", port), setup.OwnerId), "--name", "agent")
	login.wait(t, 30*time.Second)
	started := run(t, home, time.Minute, filepath.Join(bin, "aide"), "session", "start", "--project", "vps-1/demo", "-o", "json", "--prompt", "sleep 40s\nsay done")
	var doc struct {
		Session struct {
			SessionID string `json:"session_id"`
			Status    string `json:"status"`
		} `json:"session"`
	}
	if json.Unmarshal([]byte(started.stdout), &doc); started.code != 0 || doc.Session.SessionID == "" {
		t.Fatalf("session start: %+v", started)
	}
	sessionStatus := func() string {
		r := run(t, home, 30*time.Second, filepath.Join(bin, "aide"), "session", "get", doc.Session.SessionID, "-o", "json")
		json.Unmarshal([]byte(r.stdout), &doc)
		return doc.Session.Status
	}
	eventually(t, 30*time.Second, "the session running", func() bool { return sessionStatus() == "running" })
	publish("0.0.2")
	eventually(t, 30*time.Second, "the machine finds 0.0.2", func() bool {
		out, _ := sh("cat /root/.local/share/aide/update/update.json")
		return strings.Contains(out, `"available": "0.0.2"`)
	})
	time.Sleep(5 * time.Second) // more checks, still under the session
	if v, s := machineVersion(), sessionStatus(); v != "0.0.1" || s != "running" {
		t.Fatalf("while the session runs: machine on %q, session %q", v, s)
	}
	eventually(t, 90*time.Second, "the session done", func() bool { return sessionStatus() == "idle" })
	eventually(t, 60*time.Second, "the machine on 0.0.2", func() bool { return machineVersion() == "0.0.2" })
	if out, _ := sh("/root/.local/bin/aide version; ls -a /root/.local/bin"); !strings.HasPrefix(out, "0.0.2") || !strings.Contains(out, ".aided.previous") {
		t.Errorf("the programs after the update: %s", out)
	}

	// 3. The install command again: it updates without pairing.
	again, err := sh(installCmd)
	if err != nil || !strings.Contains(again, "already logged in") || !strings.Contains(again, "Keeping this location") || strings.Contains(again, "Logged in as") {
		t.Fatalf("install again: %v\n%s", err, again)
	}
	eventually(t, 60*time.Second, "the machine back on 0.0.2", func() bool { return machineVersion() == "0.0.2" })

	// 4. Automatic updates off.
	if out, err := sh("/root/.local/bin/aided update auto off"); err != nil || !strings.Contains(out, "off") {
		t.Fatalf("auto off: %v %s", err, out)
	}
	publish("0.0.3")
	time.Sleep(8 * time.Second) // several checks' time
	if v := machineVersion(); v != "0.0.2" {
		t.Fatalf("updated to %q with automatic updates off", v)
	}
	if out, _ := sh("/root/.local/bin/aided update --check"); !strings.Contains(out, "0.0.3 is available") {
		t.Errorf("--check: %s", out)
	}
	if out, err := sh("/root/.local/bin/aided update --yes"); err != nil || !strings.Contains(out, "the service restarted on 0.0.3") {
		t.Fatalf("update: %v\n%s", err, out)
	}
	eventually(t, 60*time.Second, "the machine on 0.0.3", func() bool { return machineVersion() == "0.0.3" })
	if out, _ := sh("/root/.local/bin/aided status"); !strings.Contains(out, "updates      off") {
		t.Errorf("status: %s", out)
	}
	// A missing data volume must not create a new machine at the old
	// entry point. Restore it afterwards and keep the original identity.
	if out, err := sh(`XDG_RUNTIME_DIR=/run/user/0 systemctl --user stop aided.service && mv '/srv/aide data' '/srv/aide data.offline'`); err != nil {
		t.Fatalf("take data offline: %v %s", err, out)
	}
	if out, err := sh("/root/.local/bin/aided status"); err == nil {
		t.Fatalf("status succeeded without the data volume: %s", out)
	}
	if out, err := sh(`test ! -e '/srv/aide data' && mv '/srv/aide data.offline' '/srv/aide data' && XDG_RUNTIME_DIR=/run/user/0 systemctl --user start aided.service`); err != nil {
		t.Fatalf("restore data: %v %s", err, out)
	}
	eventually(t, 60*time.Second, "the same machine back after its data returns", func() bool { return machineVersion() == "0.0.3" })
}

// testReleases are signed releases served as GitHub serves them, at url, an
// address a container reaches; publish makes one the latest.
type testReleases struct {
	dir, url string
	goos     string
	key      *ecdsa.PrivateKey
	mu       sync.Mutex
	latest   string
}

func newTestReleases(t *testing.T) *testReleases {
	return newTestReleasesFor(t, "host.docker.internal", "linux")
}

// newTestReleasesFor serves them at an address with host, the programs built
// for goos.
func newTestReleasesFor(t *testing.T, host, goos string) *testReleases {
	r := &testReleases{dir: t.TempDir(), goos: goos}
	r.key, _ = ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	r.url = fmt.Sprintf("http://%s:%d/releases", host, ln.Addr().(*net.TCPAddr).Port)
	go http.Serve(ln, http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		r.mu.Lock()
		l := r.latest
		r.mu.Unlock()
		path := strings.Replace(req.URL.Path, "/releases/latest/download/", "/releases/download/v"+l+"/", 1)
		version, name, ok := strings.Cut(strings.TrimPrefix(path, "/releases/download/v"), "/")
		if !ok || l == "" {
			http.NotFound(w, req)
			return
		}
		http.ServeFile(w, req, filepath.Join(r.dir, version, filepath.Base(name)))
	}))
	t.Cleanup(func() { ln.Close() })
	return r
}

// add makes release v as scripts/release.sh builds one, but naming the
// test's releases and key: aided and aide for its system, and files.
func (r *testReleases) add(t *testing.T, v string, files map[string][]byte) {
	t.Helper()
	dir := filepath.Join(r.dir, v)
	os.MkdirAll(dir, 0o755)
	der, _ := x509.MarshalPKIXPublicKey(&r.key.PublicKey)
	ldflags := "-X github.com/samir2015dzh/aide/internal/machine.Version=" + v +
		" -X github.com/samir2015dzh/aide/internal/update.releases=" + r.url +
		" -X github.com/samir2015dzh/aide/internal/update.publicKey=" + base64.StdEncoding.EncodeToString(der) +
		" -X github.com/samir2015dzh/aide/internal/update.testInterval=2s"
	for _, b := range []string{"aided", "aide"} {
		asset := b + "-" + r.goos + "-" + runtime.GOARCH
		cmd := exec.Command("go", "build", "-ldflags", ldflags, "-o", filepath.Join(dir, asset), "./cmd/"+b)
		cmd.Env = append(os.Environ(), "GOOS="+r.goos, "GOARCH="+runtime.GOARCH, "CGO_ENABLED=0")
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("build %s %s: %v %s", b, v, err, out)
		}
	}
	r.sign(t, v, files)
}

// sign completes release v, its programs built: files and the version
// beside them, the signed checksums and the install script.
func (r *testReleases) sign(t *testing.T, v string, files map[string][]byte) {
	t.Helper()
	dir := filepath.Join(r.dir, v)
	der, _ := x509.MarshalPKIXPublicKey(&r.key.PublicKey)
	files = maps.Clone(files)
	if files == nil {
		files = map[string][]byte{}
	}
	files["version"] = []byte(v + "\n")
	for name, body := range files {
		os.WriteFile(filepath.Join(dir, name), body, 0o644)
	}
	entries, _ := os.ReadDir(dir)
	var sums bytes.Buffer
	for _, e := range entries {
		raw, _ := os.ReadFile(filepath.Join(dir, e.Name()))
		h := sha256.Sum256(raw)
		fmt.Fprintf(&sums, "%s  %s\n", hex.EncodeToString(h[:]), e.Name())
	}
	digest := sha256.Sum256(sums.Bytes())
	sig, _ := ecdsa.SignASN1(rand.Reader, r.key, digest[:])
	script, err := os.ReadFile("scripts/install.sh")
	if err != nil {
		t.Fatal(err)
	}
	pub := strings.TrimSpace(string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der})))
	for name, body := range map[string][]byte{
		"checksums.txt":     sums.Bytes(),
		"checksums.txt.sig": sig,
		"install.sh":        bytes.Replace(script, []byte("__AIDE_RELEASE_PUBKEY__"), []byte(pub), 1),
	} {
		os.WriteFile(filepath.Join(dir, name), body, 0o644)
	}
}

func (r *testReleases) publish(v string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.latest = v
}

// installCommand is the install command of the latest release, with args,
// logging the machine in with the test account.
func (r *testReleases) installCommand(args string) string {
	return "curl -fsSL " + r.url + "/latest/download/install.sh | AIDE_DOWNLOAD_BASE=" + r.url + "/latest/download AIDE_ACCOUNT=" + testAccount +
		" AIDE_PASSWORD='" + testPassword + "' sh -s -- " + args
}

// linuxProgram puts the program name for Linux at path: the Rust one
// AIDE_E2E_AIDED or AIDE_E2E_CLI names (binaries), or Go's, built here.
func linuxProgram(t *testing.T, name, path string) {
	t.Helper()
	if prog := os.Getenv(map[string]string{"aided": "AIDE_E2E_AIDED", "aide": "AIDE_E2E_CLI"}[name]); prog != "" {
		raw, err := os.ReadFile(prog)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, raw, 0o755); err != nil {
			t.Fatal(err)
		}
		return
	}
	cmd := exec.Command("go", "build", "-o", path, "./cmd/"+name)
	cmd.Env = append(os.Environ(), "GOOS=linux", "GOARCH="+runtime.GOARCH, "CGO_ENABLED=0")
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("%v %s", err, out)
	}
}

// startLinuxServer starts a fresh Ubuntu server with systemd running (its
// container named prefix-…, hostname host) and returns its name and a way
// to run a shell script there.
func startLinuxServer(t *testing.T, prefix, host string) (string, func(string) (string, error)) {
	t.Helper()
	return startLinuxImage(t, "aide-e2e-linux-server:1", linuxServerImage, prefix, host)
}

// startLinuxImage is startLinuxServer for another image, built from
// dockerfile under tag.
func startLinuxImage(t *testing.T, tag, dockerfile, prefix, host string) (string, func(string) (string, error)) {
	t.Helper()
	build := exec.Command("docker", "build", "-t", tag, "-")
	build.Stdin = strings.NewReader(dockerfile)
	if out, err := build.CombinedOutput(); err != nil {
		t.Fatalf("docker build: %v %s", err, out)
	}
	name := fmt.Sprintf("%s-%d", prefix, time.Now().UnixNano())
	if out, err := exec.Command("docker", "run", "-d", "--name", name, "--hostname", host, "--privileged", "--cgroupns=host",
		"-v", "/sys/fs/cgroup:/sys/fs/cgroup:rw", "--tmpfs", "/run", "--tmpfs", "/run/lock",
		"--add-host", "host.docker.internal:host-gateway", tag).CombinedOutput(); err != nil {
		t.Fatalf("docker run: %v %s", err, out)
	}
	sh := func(script string) (string, error) {
		out, err := exec.Command("docker", "exec", name, "sh", "-c", script).CombinedOutput()
		return strings.TrimSpace(string(out)), err
	}
	t.Cleanup(func() {
		if t.Failed() {
			out, _ := sh("journalctl --no-pager -n 60; tail -n 80 /root/.local/share/aide/logs/aided.log")
			t.Logf("==== journal and log ====\n%s", out)
		}
		exec.Command("docker", "rm", "-f", name).Run()
	})
	eventually(t, 60*time.Second, "systemd up", func() bool {
		out, _ := sh("systemctl is-system-running")
		return out == "running" || out == "degraded"
	})
	return name, sh
}

// syncBuffer is a bytes.Buffer written by a command and read by the test.
type syncBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (s *syncBuffer) Write(p []byte) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.b.Write(p)
}

func (s *syncBuffer) String() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.b.String()
}
