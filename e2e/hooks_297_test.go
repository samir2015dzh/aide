package e2e

import (
	"context"
	"net/http"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// 工单 #297 #26, with real binaries: hooks made all at once stop at the
// limit (50), and a hook whose token is renewed while it is deleted is
// gone at the relay too, not left there.
func TestHooks297(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	w.relay.stop()
	w.relayArgs = append(w.relayArgs, "--mcp")
	w.startRelay()
	var machineID string
	eventually(t, 30*time.Second, "the machine online", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		for _, m := range res.GetMachines() {
			if err == nil && m.Local && m.Online {
				machineID = m.MachineId
			}
		}
		return machineID != ""
	})
	r, err := w.app.client.CreateRoom(ctx, &localv1.CreateRoomRequest{Name: "hooks", Members: []*machinev1.CreateRoomMember{{BotKey: "m:" + machineID + "/claude", ProjectId: "demo", Name: "Claude Code"}}})
	if err != nil {
		t.Fatal(err)
	}
	create := func() (*machinev1.HookSecret, error) {
		return w.app.client.CreateHook(ctx, &localv1.CreateHookRequest{MachineId: r.HostMachineId, Hook: &machinev1.CreateHookRequest{RoomId: r.RoomId, Kind: "generic"}})
	}
	// The relay knows a hook: a request without its token is unauthorized,
	// not "no such hook".
	known := func(url string) bool {
		t.Helper()
		res, err := http.Post(url, "application/json", strings.NewReader(`{"message":"x"}`))
		if err != nil {
			t.Fatal(err)
		}
		res.Body.Close()
		return res.StatusCode != http.StatusNotFound
	}

	// Renewed while deleted: nothing stays at the relay.
	for range 5 {
		made, err := create()
		if err != nil {
			t.Fatal(err)
		}
		ref := &localv1.HookRef{MachineId: r.HostMachineId, HookId: made.Hook.HookId}
		var wg sync.WaitGroup
		wg.Add(2)
		go func() { defer wg.Done(); w.app.client.RenewHookSecret(ctx, ref) }()
		go func() { defer wg.Done(); w.app.client.DeleteHook(ctx, ref) }()
		wg.Wait()
		if known(made.Hook.Url) {
			t.Fatalf("hook %s, deleted while renewed, is still at the relay", made.Hook.HookId)
		}
	}

	// Made all at once: no more than the limit.
	var ok, full atomic.Int32
	var wg sync.WaitGroup
	for range 60 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if _, err := create(); err == nil {
				ok.Add(1)
			} else if strings.Contains(err.Error(), "at most 50 hooks") {
				full.Add(1)
			} else {
				t.Error(err)
			}
		}()
	}
	wg.Wait()
	l, err := w.app.client.ListHooks(ctx, &localv1.ListHooksRequest{MachineId: r.HostMachineId})
	if err != nil {
		t.Fatal(err)
	}
	if ok.Load() != 50 || full.Load() != 10 || len(l.Hooks) != 50 {
		t.Fatalf("%d made, %d refused, %d listed", ok.Load(), full.Load(), len(l.Hooks))
	}
}
