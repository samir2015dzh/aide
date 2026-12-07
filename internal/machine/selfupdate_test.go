package machine

import (
	"context"
	"strings"
	"testing"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// fakeUpdater stands in for internal/update's Remote.
type fakeUpdater struct {
	why  string
	busy int
	now  bool
}

func (f *fakeUpdater) Status() *machinev1.SelfUpdate {
	return &machinev1.SelfUpdate{Unsupported: f.why, Available: "0.2.0"}
}

func (f *fakeUpdater) Update(_ context.Context, now bool, busy func() int) (*machinev1.UpdateMachineResponse, error) {
	f.now, f.busy = now, busy()
	return &machinev1.UpdateMachineResponse{Version: "0.1.0", Latest: "0.2.0", Outcome: "updating", Busy: uint32(f.busy)}, nil
}

// TestUpdateMachine (工单 #250): the owner's device updates Aide on a
// machine: its status says whether it can and what is out (to the owner
// only), the update gets the sessions a restart would stop, and where it
// can't, it says why: the app updates it, or nothing would start the new
// version. A client may not.
func TestUpdateMachine(t *testing.T) {
	h := newHarness(t, Limits{})
	ctx := context.Background()
	owner := context.WithValue(ctx, principalKey{}, &Principal{Kind: PrincipalOwner})
	admin := &adminService{n: h.n}

	// No updater (a test, nothing set): by hand.
	if st := h.n.Status().SelfUpdate; st.GetUnsupported() != "manual" {
		t.Errorf("status without an updater: %v", st)
	}
	if _, err := admin.UpdateMachine(owner, &machinev1.UpdateMachineRequest{}); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "aided update") {
		t.Errorf("without an updater: %v", err)
	}

	f := &fakeUpdater{}
	h.n.cfg.Updater = f
	if st := h.n.statusFor(&Principal{Kind: PrincipalOwner}).SelfUpdate; st.GetUnsupported() != "" || st.GetAvailable() != "0.2.0" {
		t.Errorf("the owner's status: %v", st)
	}
	if st := h.n.statusFor(&Principal{Kind: PrincipalClient}).SelfUpdate; st != nil {
		t.Errorf("a client's status: %v", st)
	}
	res, err := admin.UpdateMachine(owner, &machinev1.UpdateMachineRequest{Now: true})
	if err != nil || res.Outcome != "updating" || !f.now || f.busy != h.n.Busy() {
		t.Fatalf("update: %v %v (now %v, busy %d)", res, err, f.now, f.busy)
	}
	if _, err := admin.UpdateMachine(context.WithValue(ctx, principalKey{}, h.p), &machinev1.UpdateMachineRequest{}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Errorf("a client: %v", err)
	}
	f.why = "app"
	if _, err := admin.UpdateMachine(owner, &machinev1.UpdateMachineRequest{}); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "Aide app") {
		t.Errorf("the app's: %v", err)
	}
}
