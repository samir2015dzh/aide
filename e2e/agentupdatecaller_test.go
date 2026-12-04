package e2e

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// An agent CLI update the owner's app stops waiting for goes on to its end
// on the machine, instead of being killed half way (工单 #239 M-02).
func TestAgentUpdateOutlivesItsCaller(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for Codex")
	}
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, "version"), []byte("0.170.0\n"), 0o600)
	codex := filepath.Join(dir, "codex")
	os.WriteFile(codex, []byte(`#!/bin/sh
d=$(dirname "$0")
case "$1" in
--version) echo "codex-cli $(cat "$d/version")";;
login) echo "Logged in using ChatGPT";;
update) echo "Updating Codex via npm…"; sleep 3; echo 0.171.0 > "$d/version"; echo "Updated to 0.171.0";;
*) exec `+filepath.Join(binaries(t), "fakecodex")+` "$@";;
esac
`), 0o755)
	w := newOwnerMac(t, []string{"AIDE_CODEX_BIN=" + codex}, &localv1.GrantSpec{Agents: []string{"codex"}})
	ctx := context.Background()
	var machineID string
	eventually(t, time.Minute, "codex checked", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(res.Machines) == 0 {
			return false
		}
		machineID = res.Machines[0].MachineId
		for _, a := range res.Machines[0].Status.GetAgents() {
			if a.Name == "codex" && a.Version == "0.170.0" {
				return true
			}
		}
		return false
	})
	short, cancel := context.WithTimeout(ctx, time.Second)
	defer cancel()
	if _, err := w.app.client.UpdateMachineAgent(short, &localv1.UpdateMachineAgentRequest{MachineId: machineID, Name: "codex"}); err == nil {
		t.Fatal("the update ended within a second")
	}
	eventually(t, 30*time.Second, "the update done all the same", func() bool {
		b, _ := os.ReadFile(filepath.Join(dir, "version"))
		return string(b) == "0.171.0\n"
	})
}
