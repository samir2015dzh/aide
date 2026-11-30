package e2e

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestUpgradeFromRelease (工单 #198): what an earlier release left on disk —
// the relay's, the owner's and the machine's databases and files, the agent
// CLI's — is taken up by this build. The earlier release's relay, aided and
// aide (AIDE_E2E_UPGRADE_FROM, a folder of them as the e2e build makes them;
// CI builds the latest releases') set up an owner with its machine, a session
// with turns and an archived one; then this build's start on the same
// folders, and every one of them goes on: the machine opens (0.2.20 failed
// there: "migration 25: table sent_messages already exists"), the sessions
// are listed, the old one takes a new turn in its own conversation, the
// archived one comes back, and a new session runs. Once with the relay
// upgraded too, once with the earlier one kept (a server not updated yet).
// Without AIDE_E2E_UPGRADE_FROM it is skipped.
func TestUpgradeFromRelease(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	from := os.Getenv("AIDE_E2E_UPGRADE_FROM")
	if from == "" {
		t.Skip("AIDE_E2E_UPGRADE_FROM names no earlier release's binaries")
	}
	if _, err := os.Stat(filepath.Join(from, "aided"+exe)); err != nil {
		t.Fatalf("AIDE_E2E_UPGRADE_FROM=%q: %v", from, err)
	}
	for _, tc := range []struct {
		name         string
		upgradeRelay bool
	}{{"relay upgraded", true}, {"relay kept", false}} {
		t.Run(tc.name, func(t *testing.T) {
			upgradeFrom(t, from, tc.upgradeRelay)
		})
	}
}

func upgradeFrom(t *testing.T, from string, upgradeRelay bool) {
	w := newOwnerMacWith(t, from, 0, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	cli := func(args ...string) result { return w.cli(time.Minute, args...) }

	// The earlier release: a session with two turns, and an archived one.
	kept, r := w.startSession(time.Minute, "--wait", "--prompt", "write one.txt first\nsay one")
	if r.code != 0 {
		t.Fatalf("start, earlier release: %+v", r)
	}
	if r := cli("session", "send", kept.SessionID, "--wait", "--message", "say two"); r.code != 0 {
		t.Fatalf("send, earlier release: %+v", r)
	}
	archived, r := w.startSession(time.Minute, "--wait", "--prompt", "say archived")
	if r.code != 0 {
		t.Fatalf("second start, earlier release: %+v", r)
	}
	if r := cli("session", "archive", archived.SessionID); r.code != 0 {
		t.Fatalf("archive, earlier release: %+v", r)
	}

	// This build, on the same folders.
	w.bin = binaries(t)
	if upgradeRelay {
		w.restartRelay()
	}
	w.aided = filepath.Join(w.bin, "aided")
	w.restartOwner(false)
	ctx := context.Background()
	eventually(t, 30*time.Second, "machine online", func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		return err == nil && len(res.Machines) == 1 && res.Machines[0].Online
	})

	if r := cli("session", "list", "-o", "json"); r.code != 0 || !strings.Contains(r.stdout, kept.SessionID) {
		t.Fatalf("sessions after the upgrade: %+v", r)
	}
	if r := cli("session", "list", "--archived", "-o", "json"); r.code != 0 || !strings.Contains(r.stdout, archived.SessionID) {
		t.Fatalf("archived sessions after the upgrade: %+v", r)
	}
	if r := cli("session", "get", kept.SessionID, "-o", "json"); r.code != 0 || !strings.Contains(r.stdout, `"idle"`) {
		t.Fatalf("the earlier session after the upgrade: %+v", r)
	}
	if r := cli("session", "send", kept.SessionID, "--wait", "--message", "say three"); r.code != 0 || !strings.Contains(r.stdout, "three") {
		t.Fatalf("a turn in the earlier session after the upgrade: %+v", r)
	}
	if r := cli("session", "unarchive", archived.SessionID); r.code != 0 {
		t.Fatalf("unarchive after the upgrade: %+v", r)
	}
	if r := cli("session", "send", archived.SessionID, "--wait", "--message", "say back"); r.code != 0 || !strings.Contains(r.stdout, "back") {
		t.Fatalf("a turn in the unarchived session: %+v", r)
	}
	if _, r := w.startSession(time.Minute, "--wait", "--prompt", "say fresh"); r.code != 0 {
		t.Fatalf("a new session after the upgrade: %+v", r)
	}
	for _, args := range [][]string{{"project", "list"}, {"agent", "list"}, {"auth", "status"}} {
		if r := cli(args...); r.code != 0 {
			t.Errorf("%s after the upgrade: %+v", strings.Join(args, " "), r)
		}
	}
	// Nothing it keeps failed to open: the machine starts even when its
	// database does not, saying so.
	if out := w.owner.output(); strings.Contains(out, "did not start") || strings.Contains(out, "migration ") {
		t.Fatalf("the owner's aided after the upgrade:\n%s", out)
	}
}
