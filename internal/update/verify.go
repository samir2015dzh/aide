package update

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"path/filepath"
	"runtime"
	"time"

	"github.com/samir2015dzh/aide/internal/flock"
)

// A background update is pending until its new version connects to its
// relay (工单 #162). One that has not within verifyWithin of its first start
// is undone: the programs it replaced go back in place, aided exits, and its
// service starts them. The version it went back from is skipped until a
// newer one is out, and is a problem on the owner's screens until then.

// verifyWithin is how long a background update's new version has to connect.
// Ten times the minute `aided update` waits (command.go), which only waits
// for the new version to answer: this also covers opening and migrating a
// large store and the relay link's retries (at most 10 s apart, machine's
// link.go). A version that cannot come up leaves the machine offline about
// this long. A variable for tests.
var verifyWithin = 10 * time.Minute

// A pending update's version notes in the state when it was last seen
// running: as it starts, then every seenEvery while it waits to connect (a
// variable for tests). A start more than offAfter after that, or before
// it, followed a time the computer was off or a jump of its clock, which
// does not count against the version: services restart a version that
// fails within a minute (the Windows supervisor's longest wait), systemd
// and launchd sooner (工单 #239 I-L03).
var seenEvery = time.Minute

const offAfter = 3 * time.Minute

// Starting is for aided's service as it starts, before anything that could
// fail: it notes the first start of a pending update's version, and when
// that was verifyWithin ago, undoes the update and returns true. A version
// that fails as it starts, again and again, is undone at its first start
// after that.
func Starting(dataDir, current string, log *slog.Logger) bool {
	s := Load(dataDir)
	now := time.Now().Round(0)
	switch {
	case s.Pending && s.To != current: // updated or installed since by other means
		Edit(dataDir, func(s *State) { s.Pending = false })
	case s.Pending && s.Started.IsZero():
		Edit(dataDir, func(s *State) { s.Started, s.Seen = now, now })
	case s.Pending:
		if gap := now.Sub(s.Seen); !s.Seen.IsZero() && (gap < 0 || gap > offAfter) {
			s.Started = s.Started.Add(gap)
		}
		if now.Sub(s.Started) >= verifyWithin {
			return rollBack(dataDir, s, log)
		}
		Edit(dataDir, func(st *State) { st.Started, st.Seen = s.Started, now })
	}
	if s.Failed != "" && !newer(s.Failed, current) {
		Edit(dataDir, func(s *State) { s.Failed = "" })
	}
	return false
}

// Confirm is for aided's service once it runs, after Starting: a pending
// update's version that is connected is no longer pending. When
// verifyWithin passes first, Confirm undoes the update and returns true.
func Confirm(ctx context.Context, dataDir, current string, connected func() bool, log *slog.Logger) bool {
	s := Load(dataDir)
	if !s.Pending || s.To != current {
		return false
	}
	if s.Started.IsZero() {
		s.Started = time.Now()
	}
	began := time.Now()
	ran := began.Round(0).Sub(s.Started)
	seen := began
	deadline := time.After(verifyWithin - ran)
	tick := time.NewTicker(min(time.Second, verifyWithin/20, seenEvery))
	defer tick.Stop()
	for !connected() {
		select {
		case <-ctx.Done():
			return false
		case <-deadline:
			// As it is now: settled meanwhile (the owner updated by hand),
			// there is nothing to go back from (工单 #239 I-L02).
			if s = Load(dataDir); !s.Pending || s.To != current {
				return false
			}
			return rollBack(dataDir, s, log)
		case <-tick.C:
		}
		if now := time.Now(); now.Sub(seen) >= seenEvery {
			seen = now
			// Started as the monotonic clock has it, should the
			// wall clock have jumped since.
			Edit(dataDir, func(st *State) {
				if st.Pending && st.To == current {
					st.Started, st.Seen = now.Round(0).Add(-ran-now.Sub(began)), now.Round(0)
				}
			})
		}
	}
	Edit(dataDir, func(s *State) { s.Pending = false })
	log.Info("update confirmed: connected to the relay", "version", current)
	return false
}

// Failed is the version a background update went back from, while current
// is older: "" for none.
func Failed(dataDir, current string) string {
	if f := Load(dataDir).Failed; f != "" && newer(f, current) {
		return f
	}
	return ""
}

// rollBack puts back the programs s's update replaced and keeps that it
// failed. When it cannot, the update stays: it is no longer pending.
func rollBack(dataDir string, s State, log *slog.Logger) bool {
	dir, err := Dir()
	if err == nil {
		err = restore(dataDir, dir, s.From)
	}
	if err != nil {
		log.Error("update did not connect to the relay, and could not go back", "from", s.From, "to", s.To, "err", err)
		Edit(dataDir, func(s *State) { s.Pending = false })
		return false
	}
	Edit(dataDir, func(st *State) { st.Pending, st.Failed = false, s.To })
	log.Warn("update did not connect to the relay in time: went back; it is skipped until a newer one", "failed", s.To, "back_to", s.From, "within", verifyWithin)
	return true
}

// restore puts back in dir each program's previous version, the one that
// says version: .<name>.previous, or on Windows one moved beside it with a
// number (Install). The running program is moved aside on Windows, which
// can't replace it. Nothing changes unless each program has one.
func restore(dataDir, dir, version string) error {
	lock, err := flock.Acquire(filepath.Join(dataDir, "update"))
	if err != nil {
		return errors.New("another update is running")
	}
	defer lock.Release()
	back := map[string]string{}
	var names []string
	for _, name := range Programs {
		if !exists(filepath.Join(dir, name)) {
			continue
		}
		prev := previousPath(dir, name)
		older, _ := filepath.Glob(prev + ".*")
		for _, p := range append([]string{prev}, older...) {
			if v, err := versionOf(context.Background(), p); err == nil && v == version {
				back[name] = p
				break
			}
		}
		if back[name] == "" {
			return fmt.Errorf("no previous %s that is %s", name, version)
		}
		names = append(names, name)
	}
	if names == nil {
		return fmt.Errorf("no Aide programs in %s", dir)
	}
	for _, name := range names {
		path := filepath.Join(dir, name)
		if runtime.GOOS == "windows" {
			aside := sibling(dir, name, "failed")
			os.Remove(aside) // unless it runs
			if err := os.Rename(path, aside); err != nil {
				if err := os.Rename(path, fmt.Sprintf("%s.%d", aside, time.Now().UnixNano())); err != nil {
					return err
				}
			}
		}
		if err := os.Rename(back[name], path); err != nil {
			return err
		}
	}
	return placeLegacy(dir, names)
}
