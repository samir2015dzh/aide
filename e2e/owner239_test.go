package e2e

import (
	"context"
	"slices"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestOwnerLocalMachineRestartWatched (工单 #239 O-02): the owner's Mac turns
// its own machine off and on again while the app watches its sessions; the
// sessions of the machine started again reach the watch.
func TestOwnerLocalMachineRestartWatched(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	wctx, cancel := context.WithCancel(ctx)
	defer cancel()
	stream, err := w.app.client.WatchSessions(wctx, &localv1.WatchSessionsRequest{})
	if err != nil {
		t.Fatal(err)
	}
	msgs := make(chan *localv1.WatchSessionsResponse, 1000)
	go func() {
		for stream.Receive() {
			msgs <- stream.Msg()
		}
	}()
	select {
	case <-msgs: // the first message: the watch is in place
	case <-time.After(30 * time.Second):
		t.Fatal("watch: no first message")
	}

	for _, on := range []bool{false, true} {
		if _, err := w.app.client.SetLocalMachine(ctx, &localv1.SetLocalMachineRequest{Enabled: on, MachineName: "owner-mac"}); err != nil {
			t.Fatal(err)
		}
	}
	eventually(t, 30*time.Second, "owner-mac back online", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		return err == nil && len(res.Machines) == 1 && res.Machines[0].Online && res.Machines[0].Local
	})

	// A session started on the machine started again reaches the watch:
	// one started before the replica follows the new instance may be missed,
	// so one more until one comes.
	reached := func(id string) bool {
		wait := time.After(5 * time.Second)
		for {
			select {
			case m := <-msgs:
				if slices.ContainsFunc(m.Sessions, func(x *sessionv1.Session) bool { return x.SessionId == id }) {
					return true
				}
			case <-wait:
				return false
			}
		}
	}
	for deadline := time.Now().Add(45 * time.Second); ; {
		s, r := w.startSession(time.Minute, "--project", "owner-mac/demo", "--prompt", "say hi", "--wait")
		if s.SessionID == "" {
			t.Fatalf("start: %+v", r)
		}
		if reached(s.SessionID) {
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("the sessions of owner-mac, started again, do not reach the watch")
		}
	}
}

// TestOwnerSwitchedProfileStaysOffline (工单 #239 O-03): the Mac adds a
// second account and switches to it; the account it left stops being
// online at its relay, and is not connected again by what it still had
// running (its list of the owner's world).
func TestOwnerSwitchedProfileStaysOffline(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	owners := func() int { return metric(t, w.relayDebug, `aide_relay_peers{role="owner"}`) }
	eventually(t, 30*time.Second, "the Mac online as the owner's device", func() bool { return owners() == 1 })
	// Its lists are followed (they were just asked for), as an app window does.
	if _, err := w.app.client.ListDevices(ctx, &localv1.ListDevicesRequest{}); err != nil {
		t.Fatal(err)
	}
	if _, err := w.app.client.AddProfile(ctx, &localv1.AddProfileRequest{}); err != nil {
		t.Fatal(err)
	}
	eventually(t, 30*time.Second, "the account left offline", func() bool { return owners() == 0 })
	for end := time.Now().Add(10 * time.Second); time.Now().Before(end); time.Sleep(200 * time.Millisecond) {
		if n := owners(); n != 0 {
			t.Fatalf("the account the Mac switched away from is online again (%d owner devices at its relay)", n)
		}
	}
}
