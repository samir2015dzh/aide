package e2e

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// TestQuotaWarmupDailyWithoutAReading (工单 #278): Codex's plan usage comes
// only from its checks, and here its check reads none (the fake answers
// account/rateLimits/read with no window). With a daily time set, the
// warm-up does not wait for a reading at that time: it asks Codex again for
// one itself, says in the status why none came (with what Codex's check
// said), and sends its daily warm-up all the same, recorded.
func TestQuotaWarmupDailyWithoutAReading(t *testing.T) {
	unixOnly(t, "its fake codex is a shell script")
	if testing.Short() {
		t.Skip("e2e")
	}
	dir := t.TempDir()
	threads := filepath.Join(dir, "threads")
	os.Mkdir(threads, 0o755)
	codex := filepath.Join(dir, "codex")
	os.WriteFile(codex, []byte(`#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.171.0";;
login) echo "Logged in using ChatGPT";;
*) FAKE_CODEX_THREADS=`+threads+` exec `+filepath.Join(binaries(t), "fakecodex")+` "$@";;
esac
`), 0o755)
	w := newOwnerMac(t, []string{"AIDE_CODEX_BIN=" + codex, "TZ=UTC"}, &localv1.GrantSpec{Agents: []string{"codex"}})
	ctx := context.Background()
	status := func() (string, *machinev1.AgentStatus) {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(res.Machines) == 0 {
			return "", nil
		}
		for _, a := range res.Machines[0].Status.GetAgents() {
			if a.Name == "codex" {
				return res.Machines[0].MachineId, a
			}
		}
		return res.Machines[0].MachineId, nil
	}
	eventually(t, 30*time.Second, "codex checked", func() bool { _, a := status(); return a.GetLoggedIn() })
	machineID, _ := status()

	// A daily time a minute or two ahead, resets off: only the daily time
	// can send it.
	at := time.Now().UTC().Add(time.Minute)
	if at.Second() >= 45 {
		at = at.Add(time.Minute)
	}
	daily := at.Format("15:04")
	if _, err := w.app.client.SetAgentQuotaWarmup(ctx, &localv1.SetAgentQuotaWarmupRequest{MachineId: machineID, Agent: "codex", Enabled: true, DailyTimes: []string{daily}}); err != nil {
		t.Fatal(err)
	}
	// It waits for a reading, asks Codex for one again, and says why none
	// came, with what Codex's check said.
	eventually(t, 90*time.Second, "why it waits, said", func() bool {
		_, a := status()
		q := a.GetQuotaWarmup()
		return q.GetState() == "waiting_reading" && q.GetReason() == "no_usage" && q.GetDetail() != "" && q.GetRereadAt() != nil
	})
	// Its daily time goes all the same.
	eventually(t, 3*time.Minute, "the daily warm-up at "+daily, func() bool {
		_, a := status()
		r := a.GetQuotaWarmup().GetRecords()
		return len(r) > 0 && r[0].Trigger == "daily"
	})
	_, a := status()
	q := a.GetQuotaWarmup()
	if r := q.Records[0]; !r.Ok || r.Model == "" {
		t.Fatalf("its record: %+v", r)
	}
	if q.State != "waiting_reading" || q.Reason != "no_usage" {
		t.Fatalf("after its daily warm-up: %+v", q)
	}
}
