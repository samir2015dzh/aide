package e2e

import (
	"context"
	"path/filepath"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestP02ACPSetModeWithToolCallFirst (工单 #239 P-02): with the project's
// ACP auto-allow on, changing a live ACP session's mode works when the
// agent reports a tool call before it answers the change. It used to
// freeze the session and fail the change on its time limit, the agent
// changed all the same.
func TestP02ACPSetModeWithToolCallFirst(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	fake := filepath.Join(binaries(t), "fakeacp"+exe)
	w := newOwnerMac(t, []string{"AIDE_GEMINI_BIN=" + fake, "FAKE_ACP_STATE=" + t.TempDir(), "FAKE_ACP_MODES=default,plan", "FAKE_ACP_MODE_TOOL=1"},
		&localv1.GrantSpec{Agents: []string{"gemini"}})
	ctx := context.Background()
	ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil || len(ms.Machines) == 0 {
		t.Fatalf("ListMachines: %v %+v", err, ms)
	}
	if _, err := w.app.client.SetProjectAutoAllow(ctx, &localv1.SetProjectAutoAllowRequest{MachineId: ms.Machines[0].MachineId, ProjectId: "demo", AcpAutoAllow: "once"}); err != nil {
		t.Fatalf("SetProjectAutoAllow: %v", err)
	}
	s, r := w.startSession(time.Minute, "--agent", "gemini", "--wait", "--prompt", "say hi")
	if r.code != 0 || s.Status != "idle" {
		t.Fatalf("start: %+v\n%s", s, r.stdout+r.stderr)
	}
	mctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	res, err := w.app.client.SetSessionMode(mctx, &sessionv1.SetSessionModeRequest{SessionId: s.SessionID, Mode: "plan"})
	if err != nil || res.Session.GetMode() != "plan" {
		t.Fatalf("SetSessionMode: %v %+v", err, res)
	}
	if s2, r := w.send(time.Minute, s.SessionID, "config"); r.code != 0 || s2.Result != "config:   plan" {
		t.Fatalf("the agent's mode after the change: %+v\n%s", s2, r.stdout+r.stderr)
	}
}
