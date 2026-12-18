package e2e

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
	"time"

	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/proto"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// TestAndroidAutoResumeSwitch (工单 #293 跟进, 所有者 2026-12-18 裁定) is the
// phone's switch for an agent's auto-resume after its quota resets, through
// the phone's own core (mobile.Start) to a real machine, as the app sets it:
// it reads the agent's whole policy (protojson), changes only
// autoResumeOnReset in that JSON and sets it back. The policy's other
// paths, as the desktop set them (fallback agents, handing off, switching
// accounts with its risk acknowledged and when it was turned on), come
// back exactly as they were; the machine's status says the switch at
// once. What the phone read is recorded for the app's AutoResumeSwitchTest
// (AIDE_ANDROID_AUTORESUME_RECORD names the file;
// apps/android/app/src/test/resources/autoresume293-recorded.json holds one).
func TestAndroidAutoResumeSwitch(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	phone, st := newPhone(t, w)
	machineID := st.LocalMachineId

	// The desktop's settings set the other paths first.
	eventually(t, time.Minute, "the desktop's policy set through the phone's core", func() bool {
		_, err := phone.SetQuotaRecoveryPolicy(ctx, &localv1.SetQuotaRecoveryPolicyRequest{MachineId: machineID, Policy: &machinev1.QuotaRecoveryPolicy{
			Agent: "claude", FallbackAgents: []string{"codex", "gemini"}, AutoHandoffFallback: true,
			AutoSwitchAccount: true, AutoSwitchRiskAcknowledged: true,
		}})
		return err == nil
	})
	get := func() *machinev1.QuotaRecoveryPolicy {
		t.Helper()
		res, err := phone.GetQuotaRecoveryPolicy(ctx, &localv1.GetQuotaRecoveryPolicyRequest{MachineId: machineID, Agent: "claude"})
		if err != nil {
			t.Fatal(err)
		}
		if len(res.Policies) != 1 || res.Policies[0].Agent != "claude" {
			t.Fatalf("policies read: %v", res.Policies)
		}
		return res.Policies[0]
	}
	// As the app sets it (model/Resets.kt withAutoResume): the JSON it read, only autoResumeOnReset changed.
	set := func(read *machinev1.QuotaRecoveryPolicy, on bool) {
		t.Helper()
		var p map[string]any
		if err := json.Unmarshal(appJSON(t, read), &p); err != nil {
			t.Fatal(err)
		}
		p["agent"], p["autoResumeOnReset"] = "claude", on
		b, err := json.Marshal(map[string]any{"machineId": machineID, "policy": p})
		if err != nil {
			t.Fatal(err)
		}
		req := &localv1.SetQuotaRecoveryPolicyRequest{}
		if err := protojson.Unmarshal(b, req); err != nil {
			t.Fatal(err)
		}
		if _, err := phone.SetQuotaRecoveryPolicy(ctx, req); err != nil {
			t.Fatal(err)
		}
	}
	status := func(what string, on bool) *localv1.Machine {
		t.Helper()
		var m *localv1.Machine
		eventually(t, time.Minute, what, func() bool {
			res, err := phone.ListMachines(ctx, &localv1.ListMachinesRequest{})
			if err != nil {
				return false
			}
			for _, x := range res.Machines {
				for _, a := range x.GetStatus().GetAgents() {
					if x.MachineId == machineID && a.Name == "claude" && a.GetQuotaRecovery().GetAutoSwitchAccount() && a.GetQuotaRecovery().GetAutoResumeOnReset() == on {
						m = x
						return true
					}
				}
			}
			return false
		})
		return m
	}

	read := get()
	if read.AutoResumeOnReset || read.AutoSwitchEnabledAt == nil || len(read.FallbackAgents) != 2 {
		t.Fatalf("the desktop's policy as the phone reads it: %v", read)
	}
	offMachine := status("the machine's status: auto-resume off", false)

	// On from the phone: the rest as read.
	set(read, true)
	got := get()
	want := proto.Clone(read).(*machinev1.QuotaRecoveryPolicy)
	want.AutoResumeOnReset = true
	if !proto.Equal(got, want) {
		t.Fatalf("turned on from the phone:\n got %v\nwant %v", got, want)
	}
	onMachine := status("the machine's status: auto-resume on", true)

	// And off again, the same.
	set(got, false)
	if back := get(); !proto.Equal(back, read) {
		t.Fatalf("turned off from the phone:\n got %v\nwant %v", back, read)
	}
	status("the machine's status: auto-resume off again", false)

	doc := map[string]json.RawMessage{
		"read":       appJSON(t, &machinev1.GetQuotaRecoveryPolicyResponse{Policies: []*machinev1.QuotaRecoveryPolicy{read}}),
		"offMachine": appJSON(t, offMachine),
		"onMachine":  appJSON(t, onMachine),
	}
	if out := os.Getenv("AIDE_ANDROID_AUTORESUME_RECORD"); out != "" {
		b, _ := json.MarshalIndent(doc, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}
