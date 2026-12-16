package e2e

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #283, end to end with the real bridge plugin at an older version in
// a stand-in DSH Desktop: aided finds it out of date (as the owner's apps
// compare), notes when, once, and keeps that over a restart; the install it
// hands DSH works in the project aide-dsh-bridge, which the owner's project
// list never shows and which is let go once the install ended (its folder
// and its session kept), and registered again by the next install.
func TestDSHBridgeOutdatedAndInstallProject(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	home := dshDesktopHome(t)
	log := dshDesktopSession(t, home)
	w := newOwnerMac(t, []string{"DSH_HOME=" + home, "AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_STATE=" + t.TempDir()},
		&localv1.GrantSpec{TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL})
	startDSHHostIO(t, home, log, oldDSHBridge(t, "0.3.0"))
	ctx := context.Background()
	machineID := w.machineID()

	bridge := func() *machinev1.DSHBridge {
		t.Helper()
		if _, err := w.app.client.CheckAgents(ctx, &localv1.CheckAgentsRequest{MachineId: machineID}); err != nil {
			t.Fatal(err)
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
	var b *machinev1.DSHBridge
	eventually(t, time.Minute, "the bridge found out of date", func() bool {
		b = bridge()
		return b.GetState() == machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING && b.Outdated && b.OutdatedSince != nil
	})
	if b.Version != "0.3.0" || b.LatestVersion == "" || b.LatestVersion == "0.3.0" {
		t.Fatalf("the bridge: %v", b)
	}
	since := b.OutdatedSince.AsTime()
	t.Logf("out of date: %s, latest %s, since %s", b.Version, b.LatestVersion, since.Format(time.RFC3339))
	// Checked again, and over a restart of aided: the same moment, noted once.
	time.Sleep(1100 * time.Millisecond)
	if b = bridge(); !b.Outdated || !b.OutdatedSince.AsTime().Equal(since) {
		t.Fatalf("checked again: %v (since %s)", b, since)
	}
	w.restartOwner(false)
	machineID = w.machineID()
	eventually(t, time.Minute, "the bridge seen again after the restart", func() bool {
		b = bridge()
		return b.GetState() == machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING
	})
	if !b.Outdated || !b.OutdatedSince.AsTime().Equal(since) {
		t.Fatalf("after a restart: %v (since %s)", b, since)
	}
	audit := func(kind, detail string) int {
		cur, _ := os.ReadFile(filepath.Join(w.tmp, "owner-mac", "owner", "current"))
		files, _ := filepath.Glob(filepath.Join(w.tmp, "owner-mac", "owner", "profiles", string(cur), "machine", "audit", "*.jsonl"))
		n := 0
		for _, f := range files {
			raw, _ := os.ReadFile(f)
			for _, l := range strings.Split(string(raw), "\n") {
				if strings.Contains(l, `"kind":"`+kind+`"`) && strings.Contains(l, detail) {
					n++
				}
			}
		}
		return n
	}
	if n := audit("dsh.bridge.outdated", "outdated version=0.3.0"); n != 1 {
		t.Fatalf("the edge noted %d times, want 1", n)
	}

	const project = "aide-dsh-bridge"
	session := func(id string) *sessionv1.Session {
		t.Helper()
		res, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{})
		if err != nil {
			t.Fatal(err)
		}
		for _, s := range res.Sessions {
			if s.SessionId == id {
				return s
			}
		}
		t.Fatalf("session %s not listed", id)
		return nil
	}
	idle := func(s *sessionv1.Session) bool { return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE }

	// The install: in aide-dsh-bridge, never in the owner's list, let go once it ended.
	listed := func() bool {
		t.Helper()
		res, err := w.app.client.ListProjects(ctx, &localv1.ListProjectsRequest{})
		if err != nil {
			t.Fatal(err)
		}
		for _, p := range res.Projects {
			if p.GetProjectId() == project {
				return true
			}
		}
		return false
	}
	install := func(round int) string {
		t.Helper()
		r, err := w.app.client.InstallDSHBridge(ctx, &localv1.InstallDSHBridgeRequest{MachineId: machineID})
		if err != nil {
			t.Fatal(err)
		}
		if listed() {
			t.Fatalf("install %d: aide-dsh-bridge in the owner's projects", round)
		}
		if s := session(r.SessionId); s.ProjectId != project {
			t.Fatalf("install %d works in %q", round, s.ProjectId)
		}
		eventually(t, time.Minute, "the install's turn done", func() bool { return idle(session(r.SessionId)) })
		began := time.Now()
		eventually(t, time.Minute, "the install's project let go", func() bool { return audit("dsh.bridge.project", "unregistered") == round })
		t.Logf("install %d: project let go %s after its turn ended", round, time.Since(began).Round(time.Millisecond))
		if listed() {
			t.Fatalf("install %d: aide-dsh-bridge in the owner's projects after", round)
		}
		return r.SessionId
	}
	first := install(1)
	// Its folder and its session are kept.
	if _, err := os.Stat(filepath.Join(home, "aide-bridge", "bridge.json")); err != nil {
		t.Fatalf("the bridge's folder: %v", err)
	}
	if s := session(first); s.ProjectId != project || !idle(s) {
		t.Fatalf("the install's session after: %+v", s)
	}
	second := install(2)
	if second == first {
		t.Fatal("the second install reused the first's session")
	}
	if n := audit("dsh.bridge.install", "package="); n != 2 {
		t.Fatalf("installs audited: %d", n)
	}
	// Still out of date (the stand-in installs nothing), still noted once.
	if b = bridge(); !b.Outdated || !b.OutdatedSince.AsTime().Equal(since) || audit("dsh.bridge.outdated", "outdated version=") != 1 {
		t.Fatalf("after the installs: %v", b)
	}
}
