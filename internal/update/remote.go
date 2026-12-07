package update

import (
	"context"
	"errors"
	"log/slog"
	"sync"
	"time"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/machine"
)

// Remote is updating Aide from the owner's devices (工单 #250,
// docs/machine-updates.md §8): `aided update` asked over the device's
// connection to the machine, through the relay. Like the background
// updater, it installs only signed, higher releases into the running
// program's folder and has aided exit for its service to start the new
// program, which goes back to the one before unless it connects in time
// (verify.go). It never stops a session unless asked to: with sessions
// running it waits for them to end.
type Remote struct {
	dataDir, current string
	// why is the reason it can't ("app", "manual"), "" when it can.
	why     string
	restart func()
	log     *slog.Logger

	mu      sync.Mutex
	waiting string             // the version a wait is for
	stop    context.CancelFunc // ends the wait
	err     string             // why the last update failed
}

var _ machine.Updater = (*Remote)(nil)

// idleEvery is how often a waiting update looks whether the sessions ended
// (a variable for tests).
var idleEvery = 10 * time.Second

// NewRemote is the updater of the aided in dataDir, at version current, which
// restart has exit for its service to start again. supervised: its service
// runs it (service.Supervised), which is what starts the new version.
func NewRemote(dataDir, current string, supervised bool, restart func(), log *slog.Logger) *Remote {
	r := &Remote{dataDir: dataDir, current: current, restart: restart, log: log}
	switch _, err := Dir(); {
	case err != nil:
		r.why = "app"
	case !supervised:
		r.why = "manual"
	}
	return r
}

// Status implements machine.Updater.
func (r *Remote) Status() *machinev1.SelfUpdate {
	st := &machinev1.SelfUpdate{Unsupported: r.why}
	if r.why != "" {
		return st
	}
	if a := Load(r.dataDir).Available; a != "" && newer(a, r.current) {
		st.Available = a
	}
	r.mu.Lock()
	st.Waiting, st.Error = r.waiting, r.err
	r.mu.Unlock()
	return st
}

// Update implements machine.Updater.
func (r *Remote) Update(ctx context.Context, now bool, busy func() int) (*machinev1.UpdateMachineResponse, error) {
	if r.why != "" {
		return nil, errors.New("Aide can't be updated from a device here")
	}
	res := &machinev1.UpdateMachineResponse{Version: r.current}
	rel, err := Latest(ctx)
	if err != nil {
		r.failed("could not look for an update: " + err.Error())
		return nil, errors.New(r.lastErr())
	}
	res.Latest = rel.Version
	r.mu.Lock()
	r.err = ""
	r.mu.Unlock()
	Edit(r.dataDir, func(s *State) {
		s.Checked, s.Available = time.Now(), ""
		if rel.Newer(r.current) {
			s.Available = rel.Version
		}
	})
	if !rel.Newer(r.current) {
		res.Outcome = "current"
		return res, nil
	}
	res.Busy = uint32(busy())
	if res.Busy > 0 && !now {
		r.wait(rel, busy)
		res.Outcome = "waiting"
		return res, nil
	}
	r.endWait()
	// Its own time, not the caller's: one that goes away does not stop
	// an install half way.
	if err := r.install(context.WithoutCancel(ctx), rel); err != nil {
		return nil, err
	}
	res.Outcome = "updating"
	return res, nil
}

// wait installs rel once busy is 0, unless a later Update ends the wait.
func (r *Remote) wait(rel *Release, busy func() int) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.stop != nil {
		r.stop()
	}
	ctx, stop := context.WithCancel(context.Background())
	r.waiting, r.stop, r.err = rel.Version, stop, ""
	r.log.Info("update asked from a device waits for the sessions to end", "version", rel.Version)
	go func() {
		t := time.NewTicker(idleEvery)
		defer t.Stop()
		for busy() > 0 {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
			}
		}
		r.mu.Lock()
		if ctx.Err() != nil {
			r.mu.Unlock()
			return
		}
		r.waiting, r.stop = "", nil
		r.mu.Unlock()
		r.install(ctx, rel)
	}()
}

func (r *Remote) endWait() {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.stop != nil {
		r.stop()
	}
	r.waiting, r.stop = "", nil
}

// install puts rel's programs in place as the background updater does,
// pending until the new version connects, and has aided restart on them.
func (r *Remote) install(ctx context.Context, rel *Release) error {
	dir, err := Dir()
	if err == nil {
		_, err = Install(ctx, r.dataDir, dir, rel)
	}
	if err != nil {
		r.failed(err.Error())
		return errors.New(r.lastErr())
	}
	Edit(r.dataDir, func(s *State) {
		s.From, s.To, s.Updated, s.Available = r.current, rel.Version, time.Now(), ""
		s.Pending, s.Started = true, time.Time{} // until it connects (verify.go)
	})
	r.mu.Lock()
	r.err = ""
	r.mu.Unlock()
	r.log.Info("updated from a device; restarting", "from", r.current, "to", rel.Version)
	// A moment for the answer to reach the device before aided exits.
	time.AfterFunc(restartAfter, r.restart)
	return nil
}

// restartAfter is how long aided answers before it exits for its service.
var restartAfter = time.Second

func (r *Remote) failed(why string) {
	r.log.Warn("update asked from a device", "err", why)
	r.mu.Lock()
	r.err = why
	r.mu.Unlock()
}

func (r *Remote) lastErr() string {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.err
}
