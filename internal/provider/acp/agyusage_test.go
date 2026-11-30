package acp

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// agyUsageAnswer is /usage's answer as Antigravity's server writes it
// (usage.py).
const agyUsageAnswer = `### Session Usage\n- **Session total:** data not available yet\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 91% remaining (resets Oct 02, 2026, 08:22 UTC)\n  - **5-hour Limit Remaining:** 40% remaining\n- **Claude and GPT models**\n  *(Shared across models)*\n  - **Weekly Limit Remaining:** 100% remaining\n  - **Burst:** 1,000 units remaining\n  - **Daily Limit Remaining:** Disabled`

// TestAntigravityPlanUsage (工单 #185): a check on purpose that asks plan
// usage, signed in, reads it from the server's /usage — each limit by its
// group, how full, when it resets, and the plan from the tier it names —
// and leaves none of that session's files in the server's folder, others'
// untouched. Not asked: no session at all.
func TestAntigravityPlanUsage(t *testing.T) {
	home := t.TempDir()
	t.Setenv("GEMINI_HOME", home)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_AGY_STORE", home)
	t.Setenv("FAKE_ACP_USAGE", agyUsageAnswer)
	t.Setenv("FAKE_ACP_AGENT_VERSION", "1.5.2")
	acpDir := filepath.Join(home, "antigravity-acp")
	os.MkdirAll(filepath.Join(acpDir, "conversations"), 0o700)
	os.WriteFile(filepath.Join(acpDir, "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	other := filepath.Join(acpDir, "conversations", "11111111-2222-4333-8444-555555555555.db")
	os.WriteFile(other, []byte("the owner's"), 0o600)

	p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	if i := p.Discover(provider.AskUsage(context.Background())); i.PlanUsage != nil {
		t.Fatalf("asked though not on purpose: %+v", i.PlanUsage)
	}
	i := p.Discover(provider.AskUsage(provider.OnPurpose(context.Background())))
	u := i.PlanUsage
	if u == nil || u.Unavailable != "" || u.Plan != "Google AI Pro" {
		t.Fatalf("usage: %+v", u)
	}
	want := []provider.UsageWindow{
		{Key: "seven_day", Utilization: 9, ResetsAt: time.Date(2026, 10, 2, 8, 22, 0, 0, time.UTC), Label: "Gemini Models"},
		{Key: "five_hour", Utilization: 60, Label: "Gemini Models"},
		{Key: "seven_day", Utilization: 0, Label: "Claude and GPT models"},
	}
	if len(u.Windows) != len(want) {
		t.Fatalf("windows: %+v", u.Windows)
	}
	for k, w := range want {
		g := u.Windows[k]
		if g.Key != w.Key || g.Utilization != w.Utilization || !g.ResetsAt.Equal(w.ResetsAt) || g.Label != w.Label {
			t.Errorf("window %d: %+v, want %+v", k, g, w)
		}
	}
	left, _ := os.ReadDir(filepath.Join(acpDir, "conversations"))
	if len(left) != 1 || left[0].Name() != filepath.Base(other) {
		t.Fatalf("the server's conversations after: %v", left)
	}
	if b, _ := os.ReadDir(filepath.Join(acpDir, "brain")); len(b) != 0 {
		t.Fatalf("its brain folder after: %v", b)
	}

	// Signed out: not asked.
	os.WriteFile(filepath.Join(acpDir, "settings.json"), []byte(`{"auth":{"type":""}}`), 0o600)
	if i := p.Discover(provider.AskUsage(provider.OnPurpose(context.Background()))); i.PlanUsage != nil {
		t.Fatalf("asked though signed out: %+v", i.PlanUsage)
	}
}

func TestParseAgyUsage(t *testing.T) {
	for text, want := range map[string]struct {
		n    int
		none bool
	}{
		"### Quota Limits\n- No quota limits reported.":                                  {0, true},
		"### Quota Limits\n- Not applicable for current authentication method.":          {0, true},
		"### Quota Limits\n- Unable to retrieve quota status (503)":                      {0, false},
		"### Session Usage\n- **Session total:** 1 tokens":                               {0, false},
		"### Quota Limits\n- **Models**\n  - **Weekly Limit Remaining:** 5% remaining\r": {1, false},
	} {
		ws, why, none := parseAgyUsage(text)
		if len(ws) != want.n || none != want.none || (want.n == 0 && why == "") {
			t.Errorf("%q: %v %q %v", text, ws, why, none)
		}
	}
}

// An older server is not asked: nothing started for it, no session.
func TestAntigravityUsageOlderVersion(t *testing.T) {
	home := t.TempDir()
	t.Setenv("GEMINI_HOME", home)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_AGY_STORE", home)
	t.Setenv("FAKE_ACP_USAGE", agyUsageAnswer)
	t.Setenv("FAKE_ACP_AGENT_VERSION", "1.4.9")
	log := filepath.Join(t.TempDir(), "methods")
	t.Setenv("FAKE_ACP_LOG", log)
	os.MkdirAll(filepath.Join(home, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(home, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	u := p.Discover(provider.AskUsage(provider.OnPurpose(context.Background()))).PlanUsage
	if u == nil || u.Unavailable != provider.UsageNone || !strings.Contains(u.Detail, "1.4.9") {
		t.Fatalf("usage: %+v", u)
	}
	if b, _ := os.ReadFile(log); string(b) != "initialize\ninitialize\n" { // its check's handshake and its models', no more
		t.Fatalf("started it again for an older server: %q", b)
	}
}

// A server of a new enough version that names no /usage all the same: it
// is not sent (it would be a prompt, answered by the model), and its
// session is gone all the same.
func TestAntigravityUsageOlderServer(t *testing.T) {
	home := t.TempDir()
	t.Setenv("GEMINI_HOME", home)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_AGY_STORE", home)
	t.Setenv("FAKE_ACP_USAGE", "")
	t.Setenv("FAKE_ACP_AGENT_VERSION", "1.6.0")
	log := filepath.Join(t.TempDir(), "methods")
	t.Setenv("FAKE_ACP_LOG", log)
	defer func(w time.Duration) { offersWait = w }(offersWait)
	offersWait = 300 * time.Millisecond
	acpDir := filepath.Join(home, "antigravity-acp")
	os.MkdirAll(filepath.Join(acpDir, "conversations"), 0o700)
	os.WriteFile(filepath.Join(acpDir, "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	u := p.Discover(provider.AskUsage(provider.OnPurpose(context.Background()))).PlanUsage
	if u == nil || u.Unavailable != provider.UsageNone || len(u.Windows) != 0 {
		t.Fatalf("usage: %+v", u)
	}
	if b, _ := os.ReadFile(log); strings.Contains(string(b), "session/prompt") {
		t.Fatalf("prompted an older server: %s", b)
	}
	if left, _ := os.ReadDir(filepath.Join(acpDir, "conversations")); len(left) != 0 {
		t.Fatalf("left: %v", left)
	}
}

// TestAntigravityClientName (工单 #187): as the owner set, Aide tells
// Antigravity's server it is T3 Code — at its check, for its models — and
// what it found of its models as Aide is asked again; a name it does not
// take, or another agent, is refused.
func TestAntigravityClientName(t *testing.T) {
	t.Setenv("GEMINI_HOME", t.TempDir())
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_OPTIONS", "1")
	t.Setenv("FAKE_ACP_MODELS", "small")
	names := filepath.Join(t.TempDir(), "names")
	t.Setenv("FAKE_ACP_CLIENT_LOG", names)
	p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
	told := func() string { b, _ := os.ReadFile(names); return strings.Join(strings.Fields(string(b)), ",") }
	p.Discover(context.Background())
	if got := told(); got != "aide,aide" { // its check's handshake, its models'
		t.Fatalf("told %q", got)
	}
	if err := p.SetClientName("t3-code"); err != nil {
		t.Fatal(err)
	}
	p.Discover(context.Background()) // not on purpose: its models asked again all the same
	if got := told(); got != "aide,aide,t3-code,t3-code" {
		t.Fatalf("told %q", got)
	}
	if err := p.SetClientName("zed"); err == nil {
		t.Fatal("a name it does not take")
	}
	other := &Provider{Agent: Agent{Name: "gemini"}, Binary: fakeBin}
	if err := other.SetClientName("t3-code"); err == nil {
		t.Fatal("another agent took a name")
	}
	if err := p.SetClientName(""); err != nil || p.clientName() != "aide" {
		t.Fatalf("back to Aide's own: %v %q", err, p.clientName())
	}
}
