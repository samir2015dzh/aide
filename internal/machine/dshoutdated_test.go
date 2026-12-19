package machine

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// newerVersion compares as packages/core's newer (工单 #283): the machine and
// the owner's devices never disagree on whether a plugin is out of date.
func TestNewerVersion(t *testing.T) {
	for _, c := range []struct {
		a, b string
		want bool
	}{
		{"0.4.0", "0.3.0", true},
		{"0.3.0", "0.4.0", false},
		{"0.4.0", "0.4.0", false},
		{"0.10.0", "0.9.9", true},
		{"1", "0.9", true},
		{"0.4", "0.4.0", false},
		{"0.4.1", "0.4", true},
		{"0.4.0-beta", "0.4.0", false}, // "0-beta" is 0, as parseInt reads it
		{"v1.0", "0.9", false},         // "v1" is no number: 0
	} {
		if got := newerVersion(c.a, c.b); got != c.want {
			t.Errorf("newerVersion(%q, %q) = %v, want %v", c.a, c.b, got, c.want)
		}
	}
}

// TestDSHBridgeOutdatedEdge (工单 #283): the plugin out of date is said on
// the bridge, and the moment it went so is kept, once: looked at again, with
// DSH Desktop closed in between, or after aided starts again, it is the same
// moment (the owner's one reminder); only a plugin up to date again ends it,
// and falling behind after that is a new one.
func TestDSHBridgeOutdatedEdge(t *testing.T) {
	dir := t.TempDir()
	open := func() *Machine {
		n, err := Open(Config{DataDir: dir, Providers: map[string]provider.Provider{"fake": &recorder{}}})
		if err != nil {
			t.Fatal(err)
		}
		return n
	}
	n := open()
	running := func(v string) *machinev1.DSHBridge {
		return &machinev1.DSHBridge{State: machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING, Version: v, LatestVersion: "0.4.0"}
	}
	t0 := time.Date(2026, 12, 16, 8, 0, 0, 0, time.UTC)
	look := func(b *machinev1.DSHBridge, at time.Duration) *machinev1.DSHBridge {
		t.Helper()
		n.noteDSHBridgeOutdated(b, t0.Add(at))
		return b
	}
	since := func(b *machinev1.DSHBridge) time.Time {
		if b.OutdatedSince == nil {
			return time.Time{}
		}
		return b.OutdatedSince.AsTime()
	}
	edges := func() int {
		files, _ := filepath.Glob(filepath.Join(n.audit.dir, "*.jsonl"))
		c := 0
		for _, f := range files {
			b, _ := os.ReadFile(f)
			c += countLines(string(b), `"kind":"dsh.bridge.outdated"`, `outdated version=`)
		}
		return c
	}

	if b := look(running("0.4.0"), 0); b.Outdated || b.OutdatedSince != nil {
		t.Fatalf("up to date: %v", b)
	}
	b := look(running("0.3.0"), time.Minute)
	if !b.Outdated || !since(b).Equal(t0.Add(time.Minute)) {
		t.Fatalf("fell behind: %v", b)
	}
	if b := look(running("0.3.0"), time.Hour); !b.Outdated || !since(b).Equal(t0.Add(time.Minute)) {
		t.Fatalf("looked at again: a new moment %v", b)
	}
	// DSH Desktop closed: not out of date now, nor up to date; the moment stays.
	if b := look(&machinev1.DSHBridge{State: machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_RUNNING, LatestVersion: "0.4.0"}, 2*time.Hour); b.Outdated || b.OutdatedSince != nil {
		t.Fatalf("not answering: %v", b)
	}
	if b := look(running("0.3.0"), 3*time.Hour); !since(b).Equal(t0.Add(time.Minute)) {
		t.Fatalf("answering again, still old: a new moment %v", b)
	}
	// aided starts again: the same moment, never a second reminder.
	n.Close()
	n = open()
	defer n.Close()
	if b := look(running("0.3.0"), 4*time.Hour); !since(b).Equal(t0.Add(time.Minute)) {
		t.Fatalf("after a restart: %v", b)
	}
	if got := edges(); got != 1 {
		t.Fatalf("%d reminders for one moment", got)
	}
	// Installed: up to date, the reminder over.
	if b := look(running("0.4.0"), 5*time.Hour); b.Outdated || b.OutdatedSince != nil {
		t.Fatalf("up to date again: %v", b)
	}
	// Behind again later: a new moment, a new reminder.
	if b := look(running("0.3.9"), 6*time.Hour); !b.Outdated || !since(b).Equal(t0.Add(6*time.Hour)) {
		t.Fatalf("behind again: %v", b)
	}
	if got := edges(); got != 2 {
		t.Fatalf("%d reminders for two moments", got)
	}
	// A plugin this aided can't use is out of date too (as the owner's devices tell it).
	if b := look(&machinev1.DSHBridge{State: machinev1.DSHBridgeState_DSH_BRIDGE_STATE_INCOMPATIBLE, LatestVersion: "0.4.0"}, 7*time.Hour); !b.Outdated || !since(b).Equal(t0.Add(6*time.Hour)) {
		t.Fatalf("incompatible: %v", b)
	}
}

func countLines(s string, all ...string) int {
	c := 0
	for _, l := range strings.Split(s, "\n") {
		if !slices.ContainsFunc(all, func(w string) bool { return !strings.Contains(l, w) }) {
			c++
		}
	}
	return c
}

// TestDSHBridgeInstallProject (工单 #283): the install's project is in no
// list of projects, the owner's included; once its install ended it is let
// go, its folder and session kept; a later turn of that session registers it
// again for the turn, and so does the next install. An agent that sees every
// project never sees the install's DSH session, its project let go or not.
func TestDSHBridgeInstallProject(t *testing.T) {
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	dsh := &recorder{}
	h := newHarnessWith(t, Limits{IdleProcessTTL: 50 * time.Millisecond}, map[string]provider.Provider{"deepseek": dsh})
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	listed := func(p *Principal) []string {
		t.Helper()
		res, err := (&machineService{n: h.n}).projects(ctx, p, false)
		if err != nil {
			t.Fatal(err)
		}
		var ids []string
		for _, pr := range res.Projects {
			ids = append(ids, pr.ProjectId)
		}
		return ids
	}
	registered := func() bool {
		p, err := h.n.st.Project(aideBridgeProject)
		return err == nil && p != nil
	}

	// DSH at it until letGo: an install that ended has its project let go by
	// the check InstallDSHBridge starts (工单 #305).
	letGo := dsh.hold()
	defer letGo()
	res, err := h.n.InstallDSHBridge(ctx)
	if err != nil {
		t.Fatal(err)
	}
	<-h.n.CheckAgents(false, AgentsOnce) // that check, done
	if !registered() {
		t.Fatal("not registered for its install")
	}
	if ids := listed(owner); slices.Contains(ids, aideBridgeProject) || !slices.Contains(ids, "demo") {
		t.Fatalf("the owner's projects: %v", ids)
	}
	if ids := listed(h.p); slices.Contains(ids, aideBridgeProject) {
		t.Fatalf("an agent's projects: %v", ids)
	}
	// Not let go while DSH is at it.
	h.n.releaseBridgeProject()
	if s, _ := h.s.Get(owner, res.SessionId); !installing(s) || !registered() {
		t.Fatalf("let go while its install works: %v", s)
	}
	letGo()
	h.p = owner
	h.wait(res.SessionId, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	dir := dshnative.BridgeDir(home)
	keep := filepath.Join(dir, "bridge.json")
	if err := os.WriteFile(keep, []byte(`{}`), 0o600); err != nil {
		t.Fatal(err)
	}

	// Its install ended (no report: failed): let go as the bridge is looked at.
	b := h.n.dshBridgeState(ctx, home)
	if registered() {
		t.Fatal("still registered once its install ended")
	}
	if b.Install.GetState() != machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_FAILED || b.Install.SessionId != res.SessionId {
		t.Fatalf("the install, its project let go: %v", b.Install)
	}
	for _, f := range []string{keep, res.PackagePath, filepath.Join(dir, "install.json")} {
		if _, err := os.Stat(f); err != nil {
			t.Fatalf("the plugin's folder lost %s: %v", f, err)
		}
	}
	if s, err := h.s.Get(owner, res.SessionId); err != nil || s.ProjectId != aideBridgeProject {
		t.Fatalf("its session: %v %v", s, err)
	}
	// An agent with every project never sees the install session's folder.
	all := &Principal{Kind: PrincipalClient, ClientID: "c_all", Grant: &identityv1.Grant{GrantId: "g_all", MachineIds: []string{"*"}, ProjectIds: []string{"*"},
		Agents: []string{"*"}, TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL}}
	if visible, err := h.n.dshVisible(all); err != nil || visible == nil || visible(dir) || !visible(filepath.Join(home, "work")) {
		t.Fatalf("an agent with every project sees the install's folder, its project let go: %v", err)
	}

	// The owner asks the session something after: its agent long let go, the turn starts in the project registered again.
	time.Sleep(200 * time.Millisecond)
	starts := dsh.count()
	h.send(res.SessionId, "装到哪一步了？")
	h.wait(res.SessionId, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	if dsh.count() != starts+1 || dsh.spec(-1).WorkDir != dir {
		t.Fatalf("the turn after: %d starts (was %d), in %q", dsh.count(), starts, dsh.spec(-1).WorkDir)
	}
	if !registered() || slices.Contains(listed(owner), aideBridgeProject) {
		t.Fatalf("registered again for the turn (%v), and still in no list", registered())
	}
	h.n.releaseBridgeProject()
	if registered() {
		t.Fatal("not let go after that turn")
	}

	// Installing again registers it again.
	letGo = dsh.hold()
	defer letGo()
	again, err := h.n.InstallDSHBridge(ctx)
	if err != nil {
		t.Fatal(err)
	}
	<-h.n.CheckAgents(false, AgentsOnce)
	if !registered() || again.SessionId == res.SessionId {
		t.Fatalf("installed again: registered %v, session %s", registered(), again.SessionId)
	}
	letGo()
	h.wait(again.SessionId, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	h.n.releaseBridgeProject()
	if registered() {
		t.Fatal("not let go after the second install")
	}
}
