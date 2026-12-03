package owner

import (
	"context"
	"errors"
	"log/slog"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
)

// #239 O-01: while the relay cannot be reached, each listing that still
// says a machine is online (a failed poll keeps the list) starts a follow
// that fails at once; its retry must not add to those already waiting.
func TestO01FollowRetriesDoNotPileUp(t *testing.T) {
	rl := newFakeRelay(t, relayUnavailable, nil)
	_, o, _ := identOwner(t, rl.URL)
	r := o.rep
	s := testSources(r)
	defer s.cancel()
	s.machines.list = []*localv1.Machine{{MachineId: "m_1", MachineName: "vps", Online: true}}
	const fn = "owner.(*replica).follow("
	for i := range 10 {
		r.mu.Lock()
		r.machinesListedLocked(s)
		started := s.feeds["m_1"].started
		r.mu.Unlock()
		select {
		case <-started:
		case <-time.After(10 * time.Second):
			t.Fatalf("listing %d: the follow neither failed nor got ready", i)
		}
	}
	if !eventually(3*time.Second, func() bool { return goroutinesIn(fn) <= 1 }) {
		t.Fatalf("%d follows (retries waiting) after 10 listings of an unreachable machine, want at most 1", goroutinesIn(fn))
	}
}

// #239 O-02, O-L06: this device's own machine stopped and started again
// (SetLocalMachine off and on, or a profile switched away and back) while
// the sources run: the follow of the instance that stopped ends, and the
// new one is followed.
func TestO02LocalMachineRestartIsFollowedAgain(t *testing.T) {
	dev, err := Open(Config{DataDir: t.TempDir(), Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(dev.Close)
	o := dev.owner()
	o.mu.Lock()
	o.ownerID = "ow_test_owner"
	o.mu.Unlock()
	dir := t.TempDir()
	// start runs the machine in dir as startLocalMachine does (Run aside).
	start := func() *machine.Machine {
		m, err := machine.Open(machine.Config{DataDir: dir, Providers: map[string]provider.Provider{}, Logger: slog.New(slog.DiscardHandler)})
		if err != nil {
			t.Fatal(err)
		}
		ctx, cancel := context.WithCancel(context.Background())
		done := make(chan struct{})
		o.mu.Lock()
		o.localMachine, o.localCancel, o.localDone = m, cancel, done
		o.mu.Unlock()
		go func() {
			<-ctx.Done()
			m.Close()
			o.mu.Lock()
			if o.localMachine == m {
				o.localCancel, o.localMachine, o.localDone = nil, nil, nil
			}
			o.mu.Unlock()
			close(done)
		}()
		return m
	}
	m := start()
	id := m.MachineID()
	r := o.rep
	s := testSources(r)
	defer s.cancel()
	ready := func() bool {
		r.mu.Lock()
		defer r.mu.Unlock()
		f := s.feeds[id]
		return f != nil && f.ready
	}
	r.mu.Lock()
	r.machinesListedLocked(s)
	r.mu.Unlock()
	if !eventually(5*time.Second, ready) {
		t.Fatal("this device's machine was not followed")
	}
	o.stopLocalMachine()
	if !eventually(5*time.Second, func() bool { return !ready() }) {
		t.Fatal("still following the instance of this device's machine that stopped")
	}
	start()
	defer o.stopLocalMachine()
	if !eventually(10*time.Second, ready) {
		t.Fatal("the machine started again is not followed")
	}
}

// #239 O-04: lists the relay could not give, or that a stop cut short, are
// not an empty list: after a pause (or a restart) the agents and devices
// are not answered as none, with no error.
func TestO04FailedListsAreNotEmptyAfterPause(t *testing.T) {
	rl := newFakeRelay(t, relayHang, nil)
	_, o, _ := identOwner(t, rl.URL)
	r := o.rep
	s := testSources(r)
	r.mu.Lock()
	s.clients.set(0, []*localv1.Client{{GrantId: "g_1", Label: "bot"}}, nil)
	s.devices.set(0, []*relayv1.DeviceEntry{{KeyId: "k_1", Label: "phone"}}, nil)
	s.machines.set(0, []*localv1.Machine{}, nil)
	r.mu.Unlock()

	// A poll the sources' stop cuts short tells nothing.
	pctx, pcancel := context.WithCancel(s.ctx)
	polled := make(chan struct{})
	go func() {
		defer close(polled)
		r.poll(pctx, s, true, true)
	}()
	<-rl.arrived
	pcancel()
	<-polled
	r.mu.Lock()
	clients, cerr := listed(&s.clients)
	devices, derr := listed(&s.devices)
	r.mu.Unlock()
	if len(clients) != 1 || cerr != nil || len(devices) != 1 || derr != nil {
		t.Fatalf("a poll cut short changed the lists: clients %v (%v), devices %v (%v)", clients, cerr, devices, derr)
	}

	// The relay does not answer: the lists stay as last listed, with why.
	rl.mode.Store(relayUnavailable)
	r.poll(s.ctx, s, true, true)
	r.mu.Lock()
	clients, cerr = listed(&s.clients)
	devices, derr = listed(&s.devices)
	r.mu.Unlock()
	if cerr == nil || derr == nil {
		t.Fatalf("the relay unreachable, and no error: clients %v, devices %v", clients, devices)
	}

	// Paused, and back: neither list is an empty one, no error.
	rl.mode.Store(relayHang) // the sources' first poll waits, so what was held answers
	r.pause()
	defer r.pause()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if got, err := o.ListClients(ctx); err == nil && len(got) == 0 {
		t.Fatal("after a pause, ListClients answers no agents, and no error")
	}
	if got, err := o.ListDevices(ctx); err == nil && len(got) == 0 {
		t.Fatal("after a pause, ListDevices answers no devices, and no error")
	}
	hctx := context.WithValue(ctx, heldOnly{}, true)
	if got, err := o.ListClients(hctx); err != nil || len(got) != 1 {
		t.Fatalf("a screen after a pause: agents %v, %v; want the one last listed", got, err)
	}
	if got, err := o.ListDevices(hctx); err != nil || len(got) != 1 {
		t.Fatalf("a screen after a pause: devices %v, %v; want the one last listed", got, err)
	}
}

// #239 O-07: a refresh after a write, whose watch of the relay starts again
// just as the sources stop, is answered then, not after followTimeout.
func TestO07RefreshAnsweredWhenSourcesStop(t *testing.T) {
	_, o := loggedInOwner(t)
	r := o.rep
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	s, err := r.use(ctx)
	if err != nil {
		t.Fatal(err)
	}
	done := make(chan struct{})
	select {
	case s.rewatch <- done: // as refresh asks, once the relay is watched
	case <-ctx.Done():
		t.Fatal("the relay is not watched")
	}
	r.pause()
	select {
	case <-done:
	case <-time.After(5 * time.Second):
		t.Fatal("the refresh still waits, the sources stopped")
	}
}

// #239 O-06: a follow whose timer fired as the machine answered (late(nil))
// while the sources stopped ends with an error all the same: follow reads
// it (err.Error()), and a nil one took the process down.
func TestO06FollowLateIsNeverNil(t *testing.T) {
	stopped, cancel := context.WithCancel(context.Background())
	cancel()
	ctx, cancel2 := context.WithCancel(stopped)
	defer cancel2()
	if err := followLate(stopped, ctx, nil); err == nil {
		t.Fatal("a follow timed out as its sources stopped ends with no error")
	}
	running := context.Background()
	timedOut, cancel3 := context.WithCancel(running)
	cancel3()
	if err := followLate(running, timedOut, nil); err == nil || err.Error() != "did not answer in time" {
		t.Fatalf("timed out: %v", err)
	}
	want := errors.New("refused")
	if err := followLate(running, context.Background(), want); err != want {
		t.Fatalf("failed: %v, want %v", err, want)
	}
}
