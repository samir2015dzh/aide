package e2e

import (
	"context"
	"crypto/x509"
	"encoding/base64"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/update"
)

// addRust makes release v as add does, with the Rust aided and aide, whose
// updates have within to connect ("" for as long as a release's).
func (r *testReleases) addRust(t *testing.T, v, within string) {
	t.Helper()
	dir := filepath.Join(r.dir, v)
	os.MkdirAll(dir, 0o755)
	target := os.Getenv("CARGO_TARGET_DIR")
	if target == "" {
		target = filepath.Join("rust", "target")
	}
	der, _ := x509.MarshalPKIXPublicKey(&r.key.PublicKey)
	cmd := exec.Command("cargo", "build", "--locked", "--manifest-path", filepath.Join("rust", "Cargo.toml"), "--target-dir", target, "-p", "aide-daemon", "-p", "aide")
	cmd.Env = append(os.Environ(), "AIDE_VERSION="+v, "AIDE_UPDATE_RELEASES="+r.url,
		"AIDE_UPDATE_PUBLIC_KEY="+base64.StdEncoding.EncodeToString(der), "AIDE_UPDATE_TEST_INTERVAL=2")
	if within != "" {
		cmd.Env = append(cmd.Env, "AIDE_UPDATE_VERIFY_WITHIN="+within)
	}
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("build the Rust %s: %v %s", v, err, out)
	}
	for _, b := range []string{"aided", "aide"} {
		raw, err := os.ReadFile(filepath.Join(target, "debug", b))
		if err != nil {
			t.Fatal(err)
		}
		asset := filepath.Join(dir, b+"-"+r.goos+"-"+runtime.GOARCH)
		os.WriteFile(asset, raw, 0o755)
		exec.Command("strip", asset).Run() // smaller where there is one
	}
	r.sign(t, v, nil)
}

// TestMachineUpdateToRust (工单 #320 S1; AIDE_E2E_RUST_UPDATE=1, for it
// builds the Rust programs with cargo): a machine on Go's release goes to
// the Rust ones and on from there, each update asked from the owner's
// device, with the same machine id, data and session all along:
//
//  1. Go's 0.0.1 installs the Rust 0.0.2, which doesn't connect in the time
//     it has: it puts Go's programs back, and Go's says what it went back
//     from;
//  2. Go's installs the Rust 0.0.3, which stays;
//  3. the Rust 0.0.3 installs the Rust 0.0.4;
//  4. the Rust 0.0.4 installs Go's 0.0.5, should a release have to go back.
func TestMachineUpdateToRust(t *testing.T) {
	if os.Getenv("AIDE_E2E_RUST_UPDATE") != "1" {
		t.Skip("set AIDE_E2E_RUST_UPDATE=1")
	}
	releases := newTestReleasesFor(t, "127.0.0.1", runtime.GOOS)
	releases.add(t, "0.0.1", nil)
	releases.addRust(t, "0.0.2", "0.001")
	releases.addRust(t, "0.0.3", "")
	releases.addRust(t, "0.0.4", "")
	releases.add(t, "0.0.5", nil)
	releases.publish("0.0.1")
	env := []string{"AIDE_FAKE_PROVIDERS=1"}
	w := newOwnerMac(t, env, &localv1.GrantSpec{})
	ctx := context.Background()
	id, data, bin, svc := updatableMachine(t, w, releases, "vps-1", "0.0.1", env)

	machine := func() *localv1.Machine {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil {
			return nil
		}
		for _, m := range res.Machines {
			if m.MachineId == id && m.Online && m.Status != nil {
				return m
			}
		}
		return nil
	}
	on := func(v string) {
		t.Helper()
		eventually(t, 60*time.Second, "vps-1 on "+v, func() bool { m := machine(); return m != nil && m.Status.Version == v })
		for _, b := range []string{"aided", "aide"} {
			if out, err := exec.Command(filepath.Join(bin, b), "version").Output(); err != nil || strings.TrimSpace(string(out)) != v {
				t.Fatalf("%s is %q, not %s: %v", b, out, v, err)
			}
		}
	}
	ask := func(from, to string) {
		t.Helper()
		releases.publish(to)
		if out, err := exec.Command(filepath.Join(bin, "aided"), "update", "--check", "--data-dir", data).CombinedOutput(); err != nil || string(out) != "Aide "+to+" is available (this computer has "+from+").\n" {
			t.Fatalf("%s's update --check: %v %s", from, err, out)
		}
		res, err := w.app.client.UpdateMachine(ctx, &localv1.UpdateMachineRequest{MachineId: id})
		if err != nil || res.Outcome != "updating" || res.Version != from || res.Latest != to {
			t.Fatalf("%s to %s: %v %v", from, to, res, err)
		}
	}
	on("0.0.1")
	repo := gitRepo(t, map[string]string{"README.md": "# vps\n"})
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: id, ProjectId: "demo", Path: repo}); err != nil {
		t.Fatal(err)
	}
	started := w.cli(time.Minute, "session", "start", "--project", "vps-1/demo", "--wait", "-o", "json", "--prompt", "say one")
	s := firstSession(started.stdout)
	if started.code != 0 || s.SessionID == "" {
		t.Fatalf("session start: %+v", started)
	}

	// 1. The Rust one that doesn't connect in time.
	ask("0.0.1", "0.0.2")
	eventually(t, 60*time.Second, "0.0.2 went back", func() bool { return update.Load(data).Failed == "0.0.2" })
	on("0.0.1")
	if n := svc.starts(); n != 3 {
		t.Errorf("the service started it %d times, not 3: 0.0.1, 0.0.2 and 0.0.1", n)
	}
	eventually(t, 30*time.Second, "its status says what it went back from", func() bool {
		m := machine()
		return m != nil && slices.ContainsFunc(m.Status.Problems, func(p *machinev1.MachineProblem) bool { return p.Version == "0.0.2" })
	})

	for _, step := range [][2]string{{"0.0.1", "0.0.3"}, {"0.0.3", "0.0.4"}, {"0.0.4", "0.0.5"}} {
		from, to := step[0], step[1]
		eventually(t, 30*time.Second, from+" can be updated", func() bool {
			m := machine()
			return m != nil && m.Status.SelfUpdate != nil && m.Status.SelfUpdate.Unsupported == ""
		})
		ask(from, to)
		on(to)
		eventually(t, 30*time.Second, to+" no longer pending", func() bool { return !update.Load(data).Pending })
		if st := update.Load(data); st.From != from || st.To != to || st.Failed != "" || !st.Off {
			t.Errorf("update state: %+v", st)
		}
		if raw, _ := exec.Command(filepath.Join(bin, ".aided.previous"), "version").Output(); strings.TrimSpace(string(raw)) != from {
			t.Errorf("kept to go back to: %q, not %s", raw, from)
		}
		if r := w.cli(time.Minute, "session", "send", s.SessionID, "--wait", "-o", "json", "--message", "say "+to); r.code != 0 {
			t.Errorf("a turn on %s: %+v", to, r)
		}
	}
	if n := svc.starts(); n != 6 {
		t.Errorf("the service started it %d times, not 6", n)
	}
}
