package update

import (
	"context"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

// remoteAt is a Remote for programs at version 0.1.0 in a folder of their
// own, counting its restarts.
func remoteAt(t *testing.T, supervised bool) (r *Remote, dir, data string, restarts *atomic.Int32) {
	dir = programsAt(t, "0.1.0")
	executable = func() (string, error) { return filepath.Join(dir, Programs[0]), nil }
	t.Cleanup(func() { executable = os.Executable })
	prevAfter, prevIdle := restartAfter, idleEvery
	restartAfter, idleEvery = time.Millisecond, 20*time.Millisecond
	t.Cleanup(func() { restartAfter, idleEvery = prevAfter, prevIdle })
	data = t.TempDir()
	restarts = new(atomic.Int32)
	r = NewRemote(data, "0.1.0", supervised, func() { restarts.Add(1) }, slog.New(slog.NewTextHandler(io.Discard, nil)))
	return
}

func versionIn(t *testing.T, dir string) string {
	b, _ := os.ReadFile(filepath.Join(dir, Programs[0]))
	for _, v := range []string{"0.1.0", "0.2.0"} {
		if strings.Contains(string(b), v) {
			return v
		}
	}
	return string(b)
}

// 工单 #250: an update asked from a device installs a newer signed release
// at once when nothing runs, pending until the new version connects, and
// has aided restart; with nothing newer it does nothing.
func TestRemoteUpdate(t *testing.T) {
	rel := newRelease(t)
	rel.publish("0.1.0")
	r, dir, data, restarts := remoteAt(t, true)
	if st := r.Status(); st.Unsupported != "" || st.Available != "" {
		t.Fatalf("status before: %v", st)
	}
	res, err := r.Update(context.Background(), false, func() int { return 0 })
	if err != nil || res.Outcome != "current" || res.Latest != "0.1.0" || res.Version != "0.1.0" {
		t.Fatalf("nothing newer: %v %v", res, err)
	}

	rel.publish("0.2.0")
	res, err = r.Update(context.Background(), false, func() int { return 0 })
	if err != nil || res.Outcome != "updating" || res.Latest != "0.2.0" {
		t.Fatalf("update: %v %v", res, err)
	}
	if v := versionIn(t, dir); v != "0.2.0" {
		t.Errorf("installed: %s", v)
	}
	if s := Load(data); !s.Pending || s.From != "0.1.0" || s.To != "0.2.0" {
		t.Errorf("state: %+v (pending until it connects)", s)
	}
	eventually(t, func() bool { return restarts.Load() == 1 }, "aided restarted")
}

// With sessions running it waits for them to end, says so in its status,
// and installs once they do; now does not wait.
func TestRemoteUpdateWaitsForSessions(t *testing.T) {
	rel := newRelease(t)
	rel.publish("0.2.0")
	r, dir, _, restarts := remoteAt(t, true)
	var busy atomic.Int32
	busy.Store(2)
	res, err := r.Update(context.Background(), false, func() int { return int(busy.Load()) })
	if err != nil || res.Outcome != "waiting" || res.Busy != 2 {
		t.Fatalf("while busy: %v %v", res, err)
	}
	if st := r.Status(); st.Waiting != "0.2.0" || st.Available != "0.2.0" {
		t.Errorf("status while waiting: %v", st)
	}
	time.Sleep(100 * time.Millisecond)
	if v := versionIn(t, dir); v != "0.1.0" || restarts.Load() != 0 {
		t.Fatalf("installed under running sessions: %s, %d restarts", v, restarts.Load())
	}
	busy.Store(0)
	eventually(t, func() bool { return restarts.Load() == 1 }, "installed once the sessions ended")
	if v := versionIn(t, dir); v != "0.2.0" {
		t.Errorf("installed: %s", v)
	}
	if st := r.Status(); st.Waiting != "" {
		t.Errorf("still waiting: %v", st)
	}

	// Now, under running sessions: at once.
	r2, dir2, _, restarts2 := remoteAt(t, true)
	res, err = r2.Update(context.Background(), true, func() int { return 1 })
	if err != nil || res.Outcome != "updating" || res.Busy != 1 {
		t.Fatalf("now: %v %v", res, err)
	}
	eventually(t, func() bool { return restarts2.Load() == 1 }, "restarted")
	if v := versionIn(t, dir2); v != "0.2.0" {
		t.Errorf("installed now: %s", v)
	}
}

// Where nothing would start the new version, or the app updates aided, it
// says why and does nothing; a release that can't be read is said, not an
// update.
func TestRemoteUpdateRefuses(t *testing.T) {
	rel := newRelease(t)
	rel.publish("0.2.0")
	r, dir, _, restarts := remoteAt(t, false)
	if st := r.Status(); st.Unsupported != "manual" {
		t.Errorf("not supervised: %v", st)
	}
	if _, err := r.Update(context.Background(), true, func() int { return 0 }); err == nil {
		t.Error("updated by hand's aided")
	}

	// The app's aided: inside the Mac app, or beside the Windows app's
	// updater (Dir).
	app, updater := filepath.Join(t.TempDir(), "Aide.app", "Contents", "Resources"), ""
	if runtime.GOOS == "windows" {
		local := t.TempDir()
		t.Setenv("LOCALAPPDATA", local)
		updater = filepath.Join(local, "AideApp", "Update.exe")
		os.MkdirAll(filepath.Dir(updater), 0o755)
		os.WriteFile(updater, nil, 0o755)
		app = t.TempDir()
	}
	os.MkdirAll(app, 0o755)
	os.WriteFile(filepath.Join(app, "aided"), nil, 0o755)
	executable = func() (string, error) { return filepath.Join(app, "aided"), nil }
	if st := NewRemote(t.TempDir(), "0.1.0", true, func() {}, slog.Default()).Status(); st.Unsupported != "app" {
		t.Errorf("the app's: %v", st)
	}
	if updater != "" {
		os.Remove(updater) // not the app's again
	}

	r, dir, _, restarts = remoteAt(t, true)
	rel.files = map[string][]byte{}
	if _, err := r.Update(context.Background(), true, func() int { return 0 }); err == nil || !strings.Contains(err.Error(), "could not look for an update") {
		t.Errorf("no release: %v", err)
	}
	if st := r.Status(); !strings.Contains(st.Error, "could not look for an update") {
		t.Errorf("status after failing: %v", st)
	}
	if v := versionIn(t, dir); v != "0.1.0" || restarts.Load() != 0 {
		t.Errorf("after failing: %s, %d restarts", v, restarts.Load())
	}
}

func eventually(t *testing.T, cond func() bool, what string) {
	t.Helper()
	for end := time.Now().Add(5 * time.Second); time.Now().Before(end); time.Sleep(10 * time.Millisecond) {
		if cond() {
			return
		}
	}
	t.Fatal(what + ": not in time")
}
