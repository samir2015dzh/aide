package machine

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// putDSHPlugin puts the plugin at version in DSH Desktop's profile, as its
// package manager does, at at.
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

// dshDesktop stands in for DSH Desktop's process: started at at (zero: it
// does not run), known: that can be told.
func dshDesktop(t *testing.T, at time.Time, known bool) {
	t.Helper()
	was := dshnative.DesktopStarted
	t.Cleanup(func() { dshnative.DesktopStarted = was })
	dshnative.DesktopStarted = func() (time.Time, bool) { return at, known }
}

// TestDSHBridgeOffline (工单 #307): why an installed plugin does not answer is
// worked out from what there is to see, and a restart is asked for only when
// the plugin is newer than the DSH Desktop that runs. The ticket's own case is
// "an old one": 0.3.0, reported installed weeks ago, DSH Desktop restarted
// since, and silent: it was said to wait for a restart, for good.
func TestDSHBridgeOffline(t *testing.T) {
	const (
		restart = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_RESTART
		done    = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_DONE
		failed  = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_FAILED
		none    = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_UNSPECIFIED

		notInstalled = machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_INSTALLED
		notRunning   = machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_RUNNING

		unsaid   = machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_UNSPECIFIED
		closed   = machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_DSH_CLOSED
		waits    = machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_RESTART
		starting = machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_STARTING
		silent   = machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_SILENT
		unknown  = machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_UNKNOWN
	)
	shipped := dshnative.ShippedVersion()
	const ago = time.Minute
	type report struct {
		ok     bool
		reason string
		ago    time.Duration
	}
	for _, c := range []struct {
		name string
		// The plugin on disk and how long ago it was put there; "": none.
		version string
		put     time.Duration
		// DSH Desktop's process: how long it has run (0: it doesn't).
		runs    time.Duration
		unknown bool
		// The install handed to DSH an hour before its report (or, with none, 3 hours ago); nil and !handed: none.
		handed  bool
		report  *report
		heard   time.Duration
		state   machinev1.DSHBridgeState
		offline machinev1.DSHBridgeOffline
		install machinev1.DSHBridgeInstallState
		detail  string
	}{
		{name: "an old one, installed long ago, DSH Desktop restarted since", version: "0.3.0", put: 600 * time.Hour, runs: 3 * time.Hour, handed: true, report: &report{ok: true, ago: 600 * time.Hour},
			state: notRunning, offline: silent, install: failed, detail: "too old"},
		{name: "an old one put in by hand", version: "0.3.0", put: 600 * time.Hour, runs: 3 * time.Hour,
			state: notRunning, offline: silent, install: none},
		{name: "installed while DSH Desktop runs", version: shipped, put: 5 * ago, runs: 3 * time.Hour, handed: true, report: &report{ok: true, reason: "没能重启 DSH Desktop", ago: 4 * ago},
			state: notRunning, offline: waits, install: restart, detail: "restart DSH Desktop"},
		{name: "put in by hand while DSH Desktop runs", version: shipped, put: 5 * ago, runs: 3 * time.Hour,
			state: notRunning, offline: waits, install: none},
		{name: "DSH Desktop restarted, the plugin silent all the same", version: shipped, put: time.Hour, runs: 30 * ago, handed: true, report: &report{ok: true, ago: 29 * ago},
			state: notRunning, offline: silent, install: failed},
		{name: "DSH Desktop just started", version: shipped, put: time.Hour, runs: ago, handed: true, report: &report{ok: true, ago: ago},
			state: notRunning, offline: starting, install: done},
		{name: "it answered a moment ago", version: shipped, put: 9 * time.Hour, runs: 3 * time.Hour, heard: ago,
			state: notRunning, offline: starting, install: none},
		{name: "it answered an hour ago", version: shipped, put: 9 * time.Hour, runs: 3 * time.Hour, heard: time.Hour,
			state: notRunning, offline: silent, install: none},
		{name: "DSH Desktop closed", version: shipped, put: 5 * ago, handed: true, report: &report{ok: true, ago: 4 * ago},
			state: notRunning, offline: closed, install: done, detail: "open it"},
		{name: "whether DSH Desktop runs can't be told", version: "0.3.0", put: 600 * time.Hour, unknown: true, handed: true, report: &report{ok: true, ago: 600 * time.Hour},
			state: notRunning, offline: unknown, install: done},
		{name: "that can't be told, installed just now", version: shipped, put: 5 * ago, unknown: true, handed: true, report: &report{ok: true, ago: 4 * ago},
			state: notRunning, offline: waits, install: restart},
		{name: "the new one failed to install, the old one still there", version: "0.3.0", put: 600 * time.Hour, runs: 3 * time.Hour, handed: true, report: &report{reason: "uv.exe 占着", ago: 4 * ago},
			state: notRunning, offline: unsaid, install: failed},
		{name: "DSH failed, then put in by hand", version: shipped, put: 5 * ago, runs: 3 * time.Hour, handed: true, report: &report{reason: "uv.exe 占着", ago: time.Hour},
			state: notRunning, offline: waits, install: restart},
		{name: "the task installed it and ended without a report", version: shipped, put: 5 * ago, runs: 3 * time.Hour, handed: true,
			state: notRunning, offline: waits, install: restart},
		{name: "removed since", handed: true, report: &report{ok: true, ago: 600 * time.Hour}, runs: 3 * time.Hour,
			state: notInstalled, offline: unsaid, install: done},
	} {
		t.Run(c.name, func(t *testing.T) {
			home := t.TempDir()
			t.Setenv("DSH_HOME", home)
			h := newHarnessWith(t, Limits{}, map[string]provider.Provider{"deepseek": &recorder{}})
			now := time.Now()
			if c.version != "" {
				putDSHPlugin(t, home, c.version, now.Add(-c.put))
			} else {
				profile := filepath.Join(home, "profiles", "desktop")
				os.MkdirAll(profile, 0o700)
				os.WriteFile(filepath.Join(profile, "package.json"), []byte(`{"dependencies":{}}`), 0o600)
			}
			at := time.Time{}
			if c.runs > 0 {
				at = now.Add(-c.runs)
			}
			dshDesktop(t, at, !c.unknown)
			if c.handed {
				began := now.Add(-3 * time.Hour)
				if c.report != nil {
					began = now.Add(-c.report.ago - time.Hour)
				}
				if err := dshnative.StartInstall(home, dshnative.InstallRecord{SessionID: "s_gone", StartedAt: began}); err != nil {
					t.Fatal(err)
				}
			}
			if c.report != nil {
				if err := dshnative.Report(home, c.report.ok, c.report.reason, now.Add(-c.report.ago)); err != nil {
					t.Fatal(err)
				}
			}
			if c.heard > 0 {
				h.n.dshAnswered(now.Add(-c.heard))
			}
			b := h.n.dshBridgeState(context.Background(), home)
			if b.State != c.state || b.Offline != c.offline || b.Install.GetState() != c.install || !strings.Contains(b.Detail, c.detail) {
				t.Fatalf("got %v", b)
			}
			if b.State == notRunning && b.InstalledVersion != c.version {
				t.Fatalf("installed %q, want %q", b.InstalledVersion, c.version)
			}
			if c.report != nil && !c.report.ok && c.offline == unsaid && b.Install.Reason != c.report.reason {
				t.Fatalf("DSH's reason lost: %v", b.Install)
			}
			if c.offline == waits && strings.Contains(b.Install.GetReason(), "uv.exe") {
				t.Fatalf("an old failure's reason beside an installed plugin: %v", b.Install)
			}
		})
	}
}

// A plugin that takes the connection and never says a word is silent, not
// "incompatible" (工单 #307); answering ends it, and its going is followed
// without the owner checking.
func TestDSHBridgeSilentThenAnswers(t *testing.T) {
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	was := dshBridgeDial
	dshBridgeDial = 300 * time.Millisecond
	t.Cleanup(func() { dshBridgeDial = was })
	h := newHarnessWith(t, Limits{}, map[string]provider.Provider{"deepseek": &recorder{}})
	ctx := context.Background()
	putDSHPlugin(t, home, "0.3.0", time.Now().Add(-600*time.Hour))
	dshDesktop(t, time.Now().Add(-3*time.Hour), true)
	fb := startFakeBridge(t, home)
	fb.mu.Lock() // it takes the greeting and hangs
	b := h.n.dshBridgeState(ctx, home)
	fb.mu.Unlock()
	if b.State != machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_RUNNING || b.Offline != machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_SILENT || b.InstalledVersion != "0.3.0" || b.Outdated {
		t.Fatalf("silent: %v", b)
	}
	// What a session told to start there fails with says the same.
	fb.mu.Lock()
	_, err := h.n.dshNative(ctx, provider.StartSpec{WorkDir: t.TempDir()})
	fb.mu.Unlock()
	if !errors.Is(err, dshnative.ErrBridgeNotRunning) || !strings.Contains(err.Error(), "reinstall it") {
		t.Fatalf("a session's start: %v", err)
	}
	b = h.n.dshBridgeState(ctx, home)
	if b.State != machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING || b.Offline != 0 || b.InstalledVersion != "" {
		t.Fatalf("answering: %v", b)
	}

	h.n.mu.Lock()
	h.n.dshBridge = b
	h.n.mu.Unlock()
	shown := func() *machinev1.DSHBridge {
		h.n.lookDSHOffline(ctx, home)
		h.n.mu.Lock()
		defer h.n.mu.Unlock()
		return h.n.dshBridge
	}
	fb.ln.Close()
	if b := shown(); b.Offline != machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_STARTING {
		t.Fatalf("just gone: %v", b)
	}
	dshDesktop(t, time.Time{}, true)
	if b := shown(); b.Offline != machinev1.DSHBridgeOffline_DSH_BRIDGE_OFFLINE_DSH_CLOSED {
		t.Fatalf("DSH Desktop closed: %v", b)
	}
}
