package cli

import (
	"bytes"
	"context"
	"errors"
	"net/http"
	"path/filepath"
	"strings"
	"testing"
	"time"
	_ "time/tzdata" // the zones below, wherever the tests run

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/localipc"
)

// automationsApp is the Aide app's local API with one automation, on a
// machine in Asia/Shanghai, keeping what is saved and failing a run with
// runErr.
type automationsApp struct {
	localv1connect.UnimplementedLocalServiceHandler
	au     *machinev1.Automation
	saved  *machinev1.Automation
	runErr error
}

func (f *automationsApp) ListAutomations(context.Context, *localv1.ListAutomationsRequest) (*localv1.ListAutomationsResponse, error) {
	return &localv1.ListAutomationsResponse{Automations: []*localv1.AutomationEntry{{MachineId: "m_a", MachineName: "a", Automation: f.au}},
		Zones: []*localv1.AutomationZone{{MachineId: "m_a", TimeZone: "Asia/Shanghai", UtcOffsetSeconds: 8 * 3600}}}, nil
}

func (f *automationsApp) SaveAutomation(_ context.Context, r *localv1.SaveAutomationRequest) (*machinev1.SaveAutomationResponse, error) {
	f.saved = r.Automation
	return &machinev1.SaveAutomationResponse{Automation: r.Automation}, nil
}

func (f *automationsApp) RunAutomation(context.Context, *localv1.RunAutomationRequest) (*machinev1.RunAutomationResponse, error) {
	return nil, f.runErr
}

// serve has the CLI reach f as the app on this computer.
func (f *automationsApp) serve(t *testing.T) {
	sock := filepath.Join(t.TempDir(), "s")
	ln, err := localipc.Listen(sock)
	if err != nil {
		t.Fatal(err)
	}
	mux := http.NewServeMux()
	mux.Handle(localv1connect.NewLocalServiceHandler(f))
	srv := &http.Server{Handler: mux}
	go srv.Serve(ln)
	t.Cleanup(func() { srv.Close() })
	t.Setenv("AIDE_APP_SOCKET", sock)
	t.Setenv("HOME", t.TempDir())
}

func weeklyFriday() *machinev1.Automation {
	return &machinev1.Automation{AutomationId: "au_1", Name: "rep", ProjectId: "demo", Agent: "claude", Prompt: "hi", Enabled: true,
		Schedule:  &machinev1.AutomationSchedule{Kind: machinev1.AutomationSchedule_KIND_WEEKLY, Hour: 9, Minute: 0, Weekday: 5},
		NextRunAt: timestampOf(time.Date(2026, 12, 4, 1, 0, 0, 0, time.UTC))} // Friday 09:00 in Shanghai
}

// TestAutomationUpdateWeeklyKeepsItsDay (工单 #189): `--schedule weekly`
// without --day on one already weekly keeps its day.
func TestAutomationUpdateWeeklyKeepsItsDay(t *testing.T) {
	f := &automationsApp{au: weeklyFriday()}
	f.serve(t)
	var out, errb bytes.Buffer
	if code := Main([]string{"automation", "update", "au_1", "--schedule", "weekly", "--at", "10:00"}, &out, &errb); code != 0 {
		t.Fatalf("exit %d\n%s%s", code, out.String(), errb.String())
	}
	if f.saved == nil {
		t.Fatal("nothing saved")
	}
	if s := f.saved.Schedule; s.Weekday != 5 || s.Hour != 10 {
		t.Fatalf("saved %s, want Fridays at 10:00", scheduleWords(s))
	}
}

// TestAutomationTimesOnTheMachinesClock: the list's next run is on the
// machine's clock, as its schedule, said with its zone, whatever this
// computer's zone; in UTC, said so, when the machine's is not known.
func TestAutomationTimesOnTheMachinesClock(t *testing.T) {
	t.Setenv("TZ", "America/New_York")
	f := &automationsApp{au: weeklyFriday()}
	f.serve(t)
	var out, errb bytes.Buffer
	if code := Main([]string{"automation", "list"}, &out, &errb); code != 0 {
		t.Fatalf("exit %d\n%s%s", code, out.String(), errb.String())
	}
	if !strings.Contains(out.String(), "Fridays at 09:00 (Asia/Shanghai)") || !strings.Contains(out.String(), "2026-12-04 09:00 CST") {
		t.Fatalf("list:\n%s", out.String())
	}
	if got := whenText(time.Date(2026, 12, 4, 1, 0, 0, 0, time.UTC), true, machineZone{}); got != "2026-12-04 01:00 UTC" {
		t.Fatalf("zone not known: %s", got)
	}
	if got := zoneOf(&localv1.AutomationZone{TimeZone: "CST", UtcOffsetSeconds: 8 * 3600}); whenText(time.Date(2026, 12, 4, 1, 0, 0, 0, time.UTC), true, got) != "2026-12-04 09:00 CST" {
		t.Fatalf("an abbreviation: %v", got)
	}
}

// TestAutomationRunFailedKeepsItsCode: a run whose session could not start
// says why with the code the machine gave: an agent unavailable is not a
// usage error.
func TestAutomationRunFailedKeepsItsCode(t *testing.T) {
	for _, c := range []struct {
		err  error
		code int
		kind string
	}{
		{connect.NewError(connect.CodeUnavailable, errors.New("this machine can't start programs now")), exitUnavailable, "unreachable"},
		{connect.NewError(connect.CodeFailedPrecondition, errors.New("claude is not available here")), exitUsage, "invalid_state"},
		{connect.NewError(connect.CodeNotFound, errors.New(`project "demo" does not exist on this machine`)), exitUsage, "not_found"},
	} {
		f := &automationsApp{au: weeklyFriday(), runErr: c.err}
		f.serve(t)
		var out, errb bytes.Buffer
		code := Main([]string{"automation", "run", "au_1", "-o", "json"}, &out, &errb)
		if code != c.code || !strings.Contains(out.String(), `"kind": "`+c.kind+`"`) || strings.Contains(out.String(), "unavailable:") {
			t.Errorf("%v: exit %d\n%s%s", c.err, code, out.String(), errb.String())
		}
	}
}
