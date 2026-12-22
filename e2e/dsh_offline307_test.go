package e2e

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// startDSHDesktopApp runs a stand-in for DSH Desktop's own process, a program
// named name that does nothing, until stop or the test's end. aided takes it
// for DSH Desktop with AIDE_DSH_DESKTOP_APP=name: one name a test, for aided
// looks at every process of the computer.
func startDSHDesktopApp(t *testing.T, name string) (stop func()) {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(binaries(t), "fakeacp"+exe))
	if err != nil {
		t.Fatal(err)
	}
	app := filepath.Join(t.TempDir(), name+exe)
	if err := os.WriteFile(app, b, 0o755); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(app)
	stdin, _ := cmd.StdinPipe() // it runs while this is open
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	stopped := false
	stop = func() {
		if !stopped {
			stopped = true
			stdin.Close()
			cmd.Process.Kill()
			cmd.Wait()
		}
	}
	t.Cleanup(stop)
	return stop
}

// putDSHPlugin puts the plugin at version in DSH Desktop's profile, as
// DSH's plugin manager does, at at.
func putDSHPlugin(t *testing.T, home, version string, at time.Time) {
	t.Helper()
	profile := filepath.Join(home, "profiles", "desktop")
	dir := filepath.Join(profile, "node_modules", "@aide", "dsh-bridge")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	for f, b := range map[string]string{
		filepath.Join(profile, "package.json"): `{"dependencies":{"@aide/dsh-bridge":"file:x.tgz"}}`,
		filepath.Join(dir, "package.json"):     `{"name":"@aide/dsh-bridge","version":"` + version + `"}`,
	} {
		if err := os.WriteFile(f, []byte(b), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for _, d := range []string{dir, filepath.Dir(dir)} {
		if err := os.Chtimes(d, at, at); err != nil {
			t.Fatal(err)
		}
	}
}

// 工单 #307, end to end: an old plugin that never comes up in an open DSH
// Desktop, restarted since it was put in, is said to be just that, not to
// wait for a restart; installed again from there, it waits for a restart
// while DSH Desktop runs on from before, is said to be shut in while DSH
// Desktop is closed, and is online once DSH Desktop has it.
func TestDSHBridgeSilent(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	const app = "DSH Desktop e2e silent"
	home := dshDesktopHome(t)
	log := dshDesktopSession(t, home)
	putDSHPlugin(t, home, "0.3.0", time.Now().Add(-600*time.Hour))
	// As on the owner's computer: DSH had reported it installed.
	if err := dshnative.StartInstall(home, dshnative.InstallRecord{SessionID: "s_long_gone", StartedAt: time.Now().Add(-601 * time.Hour)}); err != nil {
		t.Fatal(err)
	}
	if err := dshnative.Report(home, true, "", time.Now().Add(-600*time.Hour)); err != nil {
		t.Fatal(err)
	}
	quit := startDSHDesktopApp(t, app)
	w := newOwnerMac(t, []string{"DSH_HOME=" + home, "AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_STATE=" + t.TempDir(), "AIDE_DSH_SILENT_AFTER=1s", "AIDE_DSH_DESKTOP_APP=" + app}, nil)
	ctx := context.Background()
	machineID := w.machineID()

	// The machine's page and the DSH sessions' say the same, from the one field.
	var b *machinev1.DSHBridge
	look := func(check bool) *machinev1.DSHBridge {
		t.Helper()
		if check {
			if _, err := w.app.client.CheckAgents(ctx, &localv1.CheckAgentsRequest{MachineId: machineID}); err != nil {
				t.Fatal(err)
			}
		}
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(res.Machines) == 0 {
			t.Fatalf("machines: %v %v", res, err)
		}
		for _, a := range res.Machines[0].Status.GetAgents() {
			if a.Name == "deepseek" {
				return a.GetDshBridge()
			}
		}
		return nil
	}
	becomes := func(what string, check bool, want machinev1.DSHBridgeOffline) {
		t.Helper()
		eventually(t, time.Minute, what, func() bool { b = look(check); return b != nil && b.Offline == want })
		l, err := w.app.client.ListDSHSessions(ctx, &localv1.ListDSHSessionsRequest{})
		if err != nil || len(l.Bridges) != 1 || l.Bridges[0].Bridge.Offline != want {
			t.Fatalf("%s: the sessions' page says %v %v", what, l.GetBridges(), err)
		}
	}
	latest := dshnative.ShippedVersion()
	becomes("the old plugin silent", true, machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_SILENT)
	if b.State != machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_RUNNING || b.InstalledVersion != "0.3.0" || b.LatestVersion != latest {
		t.Fatalf("silent: %v", b)
	}
	// An older app reads the install: failed, which offers it again; no restart.
	if b.Install.GetState() != machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_FAILED || !strings.Contains(b.Install.Reason, "重新安装") {
		t.Fatalf("an older app is told: %v", b.Install)
	}
	status := func() string {
		cmd := exec.Command(filepath.Join(binaries(t), "aided"+exe), "dsh-bridge", "status")
		cmd.Env = append(os.Environ(), "DSH_HOME="+home, "AIDE_DSH_SILENT_AFTER=1s", "AIDE_DSH_DESKTOP_APP="+app)
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("status: %v %s", err, out)
		}
		return string(out)
	}
	if out := status(); !strings.Contains(out, "too old") || !strings.Contains(out, "version 0.3.0; this Aide brings "+latest) {
		t.Fatalf("aided dsh-bridge status: %s", out)
	}

	// Installed again from there: DSH at it, then in, DSH Desktop still the one from before.
	r, err := w.app.client.InstallDSHBridge(ctx, &localv1.InstallDSHBridgeRequest{MachineId: machineID})
	if err != nil {
		t.Fatal(err)
	}
	if backups, _ := os.ReadDir(filepath.Join(home, "aide-bridge", "backups")); len(backups) != 1 {
		t.Fatalf("DSH's configuration backed up: %v", backups)
	}
	time.Sleep(2 * time.Second) // a process's start is told to the second
	putDSHPlugin(t, home, latest, time.Now())
	if err := dshnative.Report(home, true, "没能重启 DSH Desktop", time.Now()); err != nil {
		t.Fatal(err)
	}
	becomes("installed, waiting for a restart", false, machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_RESTART)
	if in := b.Install; in.GetState() != machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_RESTART || in.SessionId != r.SessionId || b.InstalledVersion != latest {
		t.Fatalf("waiting for a restart: %v", b)
	}

	// Closed: told apart where the app's name is known for sure (not on Linux).
	quit()
	closed := machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_DSH_CLOSED
	if runtime.GOOS == "linux" {
		closed = machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_RESTART // just installed, and no more to see
	}
	becomes("DSH Desktop closed", true, closed)

	// Opened again with it: online.
	time.Sleep(2 * time.Second)
	startDSHDesktopApp(t, app)
	startDSHHost(t, home, log)
	becomes("online", false, machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_UNSPECIFIED)
	eventually(t, time.Minute, "the plugin answers", func() bool {
		b = look(false)
		return b.GetState() == machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING
	})
	if b.Version != latest || b.Outdated || b.Install.GetState() != machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_DONE {
		t.Fatalf("online: %v", b)
	}
	if out := status(); !strings.Contains(out, "runs, version "+latest) {
		t.Fatalf("aided dsh-bridge status: %s", out)
	}
}
