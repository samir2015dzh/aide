package update

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

var discard = slog.New(slog.NewTextHandler(io.Discard, nil))

// updated is a machine the background updater has just updated from
// 0.1.0 to 0.2.0, within a short verifyWithin: its data directory and
// programs' folder.
func updated(t *testing.T) (data, dir string) {
	r := newRelease(t)
	r.publish("0.2.0")
	rel, _ := Latest(context.Background())
	dir = programsAt(t, "0.1.0")
	executable = func() (string, error) { return filepath.Join(dir, Programs[0]), nil }
	t.Cleanup(func() { executable = os.Executable })
	old := verifyWithin
	verifyWithin = 300 * time.Millisecond
	t.Cleanup(func() { verifyWithin = old })
	data = t.TempDir()
	if !installed(context.Background(), data, "0.1.0", rel, discard) {
		t.Fatal("not installed")
	}
	if s := Load(data); !s.Pending || s.From != "0.1.0" || s.To != "0.2.0" {
		t.Fatalf("state after the update: %+v", s)
	}
	return data, dir
}

// programsAre fails unless each program in dir says version.
func programsAre(t *testing.T, dir, version string) {
	t.Helper()
	for _, name := range Programs {
		if v, err := versionOf(context.Background(), filepath.Join(dir, name)); err != nil || v != version {
			t.Errorf("%s is %q (%v), not %s", name, v, err, version)
		}
	}
}

// The new version connects in time: it stays, and is no longer pending.
func TestConfirmKeepsAnUpdateThatConnects(t *testing.T) {
	data, dir := updated(t)
	if Starting(data, "0.2.0", discard) {
		t.Fatal("went back at the first start")
	}
	if s := Load(data); !s.Pending || s.Started.IsZero() {
		t.Fatalf("first start not noted: %+v", s)
	}
	// Connected at its second look, once Confirm has waited a tick: not a
	// timer racing verifyWithin, which a slow state write (lock, fsync and
	// rename on a Windows runner) used to lose (工单 #253).
	looks := 0
	connected := func() bool { looks++; return looks > 1 }
	verifyWithin = 10 * time.Second // updated restores it
	if Confirm(context.Background(), data, "0.2.0", connected, discard) {
		t.Fatal("went back though connected")
	}
	if looks != 2 {
		t.Errorf("asked %d times whether it is connected", looks)
	}
	if s := Load(data); s.Pending || s.Failed != "" {
		t.Errorf("state once connected: %+v", s)
	}
	shiftState(t, data, 2*verifyWithin) // a later start, long after
	if Starting(data, "0.2.0", discard) {
		t.Error("went back at a later start")
	}
	programsAre(t, dir, "0.2.0")
}

// The new version runs but never connects: once verifyWithin has passed,
// it goes back to 0.1.0 and keeps that 0.2.0 failed.
func TestConfirmGoesBackWhenNotConnected(t *testing.T) {
	data, dir := updated(t)
	Starting(data, "0.2.0", discard)
	began := time.Now()
	if !Confirm(context.Background(), data, "0.2.0", func() bool { return false }, discard) {
		t.Fatal("did not go back")
	}
	if d := time.Since(began); d < verifyWithin/2 {
		t.Errorf("went back after %v, before verifyWithin", d)
	}
	programsAre(t, dir, "0.1.0")
	if s := Load(data); s.Pending || s.Failed != "0.2.0" {
		t.Errorf("state after going back: %+v", s)
	}
	// The version before, started again, says so and keeps saying it.
	if Starting(data, "0.1.0", discard) {
		t.Error("went back again")
	}
	if f := Failed(data, "0.1.0"); f != "0.2.0" {
		t.Errorf("Failed: %q", f)
	}
	if line := Line(data); !strings.Contains(line, "went back from 0.2.0") {
		t.Errorf("Line: %q", line)
	}
}

// The new version fails as it starts, again and again: its first start
// after verifyWithin goes back, before anything else.
func TestStartingGoesBackFromACrashLoop(t *testing.T) {
	data, dir := updated(t)
	for range 3 {
		if Starting(data, "0.2.0", discard) {
			t.Fatal("went back too soon")
		}
	}
	time.Sleep(verifyWithin)
	if !Starting(data, "0.2.0", discard) {
		t.Fatal("did not go back")
	}
	programsAre(t, dir, "0.1.0")
	if s := Load(data); s.Pending || s.Failed != "0.2.0" {
		t.Errorf("state after going back: %+v", s)
	}
}

// With nothing to go back to, the update stays and is no longer pending.
func TestStartingWithoutAPrevious(t *testing.T) {
	data, dir := updated(t)
	for _, name := range Programs {
		os.Remove(previousPath(dir, name))
	}
	Starting(data, "0.2.0", discard)
	time.Sleep(verifyWithin)
	if Starting(data, "0.2.0", discard) {
		t.Fatal("went back to nothing")
	}
	programsAre(t, dir, "0.2.0")
	if s := Load(data); s.Pending || s.Failed != "" {
		t.Errorf("state: %+v", s)
	}
}

// The version it went back from is not installed again; a newer one is,
// and the skip ends with it.
func TestBackgroundSkipsAFailedVersion(t *testing.T) {
	r := newRelease(t)
	r.publish("0.2.0")
	dir := programsAt(t, "0.1.0")
	executable = func() (string, error) { return filepath.Join(dir, Programs[0]), nil }
	t.Cleanup(func() { executable = os.Executable })
	setVar(t, &testInterval, "20ms")
	data := t.TempDir()
	Edit(data, func(s *State) { s.From, s.To, s.Failed = "0.1.0", "0.2.0", "0.2.0" })

	ctx, cancel := context.WithTimeout(context.Background(), 300*time.Millisecond)
	defer cancel()
	if Background(ctx, data, "0.1.0", func() int { return 0 }, discard) {
		t.Fatal("installed the version it went back from")
	}
	programsAre(t, dir, "0.1.0")
	if s := Load(data); s.Available != "" || s.Checked.IsZero() {
		t.Errorf("state: %+v", s)
	}

	r.publish("0.3.0")
	ctx, cancel = context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if !Background(ctx, data, "0.1.0", func() int { return 0 }, discard) {
		t.Fatal("did not install a newer version")
	}
	programsAre(t, dir, "0.3.0")
	if s := Load(data); !s.Pending || s.To != "0.3.0" {
		t.Errorf("state after the update: %+v", s)
	}
	Starting(data, "0.3.0", discard)
	if s := Load(data); s.Failed != "" {
		t.Errorf("still skips %s on 0.3.0", s.Failed)
	}
}

// shiftState moves the state's times back by d, as if it had been written
// d ago: its Started, and when it was last seen running.
func shiftState(t *testing.T, data string, d time.Duration) {
	t.Helper()
	b, err := os.ReadFile(statePath(data))
	if err != nil {
		t.Fatal(err)
	}
	var m map[string]any
	json.Unmarshal(b, &m)
	for _, k := range []string{"started", "seen"} {
		if v, ok := m[k].(string); ok {
			at, _ := time.Parse(time.RFC3339Nano, v)
			m[k] = at.Add(-d)
		}
	}
	b, _ = json.Marshal(m)
	os.WriteFile(statePath(data), b, 0o600)
}

// The new version started, and the computer went off (or its clock jumped
// ahead) before it connected: the time it was not running does not count
// against it, and at its next start it is not gone back from
// (工单 #239 I-L03).
func TestIL03StartingAfterTimeOff(t *testing.T) {
	data, dir := updated(t)
	Starting(data, "0.2.0", discard)
	shiftState(t, data, 2*time.Hour)
	if Starting(data, "0.2.0", discard) {
		t.Fatal("went back after the computer was off")
	}
	programsAre(t, dir, "0.2.0")
	if s := Load(data); !s.Pending || time.Since(s.Started) > time.Minute {
		t.Errorf("state: %+v", s)
	}
	// Seen running since, it still has verifyWithin to connect.
	time.Sleep(verifyWithin)
	if !Starting(data, "0.2.0", discard) {
		t.Fatal("did not go back")
	}
	programsAre(t, dir, "0.1.0")
}

// While it waits to connect, the new version notes it was seen running,
// so a crash after minutes is no time off (工单 #239 I-L03).
func TestIL03ConfirmNotesItRuns(t *testing.T) {
	data, _ := updated(t)
	old := seenEvery
	seenEvery = 10 * time.Millisecond
	t.Cleanup(func() { seenEvery = old })
	Starting(data, "0.2.0", discard)
	first := Load(data).Seen
	// Connected as soon as Confirm noted it runs: however slow the start
	// and each write are, it waits for that, and goes back at verifyWithin
	// should it never note it (工单 #253: a 100 ms timer fired before
	// Confirm's first look on a slow Windows runner, and it noted nothing).
	verifyWithin = 10 * time.Second // updated restores it
	noted := func() bool { return Load(data).Seen.After(first) }
	if Confirm(context.Background(), data, "0.2.0", noted, discard) {
		t.Fatal("went back: never noted it runs")
	}
	if s := Load(data); !s.Seen.After(first) || s.Pending {
		t.Errorf("not seen running: %v, then %+v", first, s)
	}
}

// The update stops being pending while Confirm waits (the owner updated
// by hand meanwhile): at verifyWithin it goes back from nothing, though
// the programs before are still there to go back to (on Windows, the one
// the service's supervisor runs stays, 工单 #239 I-L02, section 7.7).
func TestConfirmReadsTheStateAtItsEnd239(t *testing.T) {
	data, dir := updated(t)
	Starting(data, "0.2.0", discard)
	// Settled once Confirm waits, as it first asks whether it is connected: by
	// the time verifyWithin is up, however slow the edit (a timer's edit could
	// still be on its way then on a slow Windows runner).
	edited := false
	waiting := func() bool {
		if !edited {
			edited = true
			if err := Edit(data, func(s *State) { s.From, s.To, s.Pending = "0.2.0", "0.3.0", false }); err != nil {
				t.Errorf("edit: %v", err)
			}
		}
		return false
	}
	if Confirm(context.Background(), data, "0.2.0", waiting, discard) {
		t.Fatal("went back from an update no longer pending")
	}
	programsAre(t, dir, "0.2.0")
	if s := Load(data); s.Pending || s.Failed != "" || s.To != "0.3.0" {
		t.Errorf("state: %+v", s)
	}
}
