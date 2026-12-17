package e2e

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// TestAccountUsageEachAccount (工单 #294): Claude Code with two accounts
// added in Aide, each signed in as its own address and keeping its own
// plan usage in its folder, as Claude Code does (its cache, docs/claude-usage.md):
// the machine's entry lists both, each with the address Claude Code names
// and its own reading, the one in use and the other alike; the system
// default, signed out, names none. The phone (the Android app's own core)
// reads the same; what it read is recorded for the app's
// AccountUsageUiTest (AIDE_ANDROID_ACCOUNTS_RECORD names the file;
// apps/android/app/src/test/resources/accounts294-recorded.json holds one).
func TestAccountUsageEachAccount(t *testing.T) {
	unixOnly(t, "its fake Claude Code is a shell script")
	if testing.Short() {
		t.Skip("e2e")
	}
	home := t.TempDir() // the system default's: signed out, nothing kept
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusTooManyRequests)
	}))
	defer endpoint.Close()
	// `auth status` names the account whose folder holds "email"; /usage
	// outside a terminal gives that call's own totals only (工单 #104).
	claude := filepath.Join(t.TempDir(), "claude")
	totals := `{"type":"result","subtype":"success","is_error":false,"result":"Estimated cost:        $0.0000\\nTotal duration (API):  0s","local_command":"usage"}`
	os.WriteFile(claude, []byte(`#!/bin/sh
d="${CLAUDE_CONFIG_DIR:-/nonexistent}"
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f "$d/email" ]; then echo "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"$(cat "$d/email")\"}"; else echo '{"loggedIn":false}'; fi;;
"-p /usage") echo '`+totals+`';;
esac
`), 0o755)
	w := newOwnerMac(t, []string{"AIDE_CLAUDE_BIN=" + claude, "HOME=" + home, "CLAUDE_CONFIG_DIR=", "AIDE_CLAUDE_USAGE_URL=" + endpoint.URL}, &localv1.GrantSpec{})
	ctx := context.Background()
	ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil || len(ms.Machines) == 0 {
		t.Fatal(err)
	}
	mid := ms.Machines[0].MachineId
	change := func(c *machinev1.ChangeAgentAccountRequest) *machinev1.AgentAccount {
		t.Helper()
		r, err := w.app.client.ChangeMachineAgentAccount(ctx, &localv1.ChangeMachineAgentAccountRequest{MachineId: mid, Change: c})
		if err != nil {
			t.Fatal(err)
		}
		return r.Account
	}
	// Signed in as Claude Code would be: its address, and the plan usage it
	// last read (a minute ago), in the account's own folder.
	signIn := func(label, email, uuid string, fiveHour, week float64) *machinev1.AgentAccount {
		t.Helper()
		a := change(&machinev1.ChangeAgentAccountRequest{Agent: "claude", Change: &machinev1.ChangeAgentAccountRequest_Add{Add: label}})
		os.WriteFile(filepath.Join(a.Dir, ".claude.json"), claudeCache(t, uuid, fiveHour, week), 0o600)
		os.WriteFile(filepath.Join(a.Dir, "email"), []byte(email), 0o600)
		return a
	}
	work := signIn("工作号", "work@example.com", "00000000-0000-4000-8000-0000000000a1", 31, 64)
	side := signIn("副号", "side@example.com", "00000000-0000-4000-8000-0000000000a2", 77, 12)
	change(&machinev1.ChangeAgentAccountRequest{Agent: "claude", Change: &machinev1.ChangeAgentAccountRequest_Select{Select: work.Id}})

	row := func(a *machinev1.AgentStatus, id string) *machinev1.AgentAccount {
		for _, x := range a.GetAccounts() {
			if x.Id == id {
				return x
			}
		}
		return nil
	}
	pct := func(x *machinev1.AgentAccount, key string) float64 {
		for _, w := range x.GetUsage().GetWindows() {
			if w.Key == key {
				return w.Utilization
			}
		}
		return -1
	}
	both := func(a *machinev1.AgentStatus) bool {
		wr, sr := row(a, work.Id), row(a, side.Id)
		return wr.GetSignedInAs() == "work@example.com" && pct(wr, "five_hour") == 31 && pct(wr, "seven_day") == 64 &&
			sr.GetSignedInAs() == "side@example.com" && pct(sr, "five_hour") == 77 && pct(sr, "seven_day") == 12
	}
	claudeOf := func(ms *localv1.ListMachinesResponse) *machinev1.AgentStatus {
		for _, m := range ms.GetMachines() {
			for _, a := range m.GetStatus().GetAgents() {
				if a.Name == "claude" {
					return a
				}
			}
		}
		return nil
	}
	var a *machinev1.AgentStatus
	eventually(t, 2*time.Minute, "both accounts with their own address and reading", func() bool {
		ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		a = claudeOf(ms)
		return err == nil && both(a)
	})
	if a.ActiveAccount != work.Id || a.SignedInAs != "work@example.com" {
		t.Fatalf("the one in use: %q as %q", a.ActiveAccount, a.SignedInAs)
	}
	for _, x := range []*machinev1.AgentAccount{row(a, work.Id), row(a, side.Id)} {
		if x.Usage.Source != "claude_code_cache" || x.Usage.Stale || x.NoUsage || x.SignIn != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN {
			t.Fatalf("%s: %v", x.Label, x)
		}
	}
	if d := row(a, ""); d.GetSignedInAs() != "" || d.GetSignIn() == machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN || len(d.GetUsage().GetWindows()) > 0 {
		t.Fatalf("the system default, signed out: %v", d)
	}

	// The phone reads the same.
	phone, _ := newPhone(t, w)
	var pa *machinev1.AgentStatus
	eventually(t, time.Minute, "the phone reads both accounts", func() bool {
		ms, err := phone.ListMachines(ctx, &localv1.ListMachinesRequest{})
		pa = claudeOf(ms)
		return err == nil && both(pa)
	})
	if out := os.Getenv("AIDE_ANDROID_ACCOUNTS_RECORD"); out != "" {
		// No path of this machine in what is kept.
		pa.Binary, pa.Detail = "", ""
		for _, x := range pa.Accounts {
			if x.Dir != "" {
				x.Dir = filepath.Join("/work/demo/aide/accounts/claude", x.Id)
			}
		}
		b, _ := json.MarshalIndent(map[string]json.RawMessage{"claude": appJSON(t, pa)}, "", " ")
		if err := os.WriteFile(filepath.Clean(out), append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}

// accounts294World is a machine's environment for the desktop's
// accounts294 spec (工单 #294): Claude Code and Codex, each naming the
// account whose folder holds a file "email" (Claude Code with its plan
// usage cached there, as it keeps it: a file "claude.json" is copied in by
// the spec as .claude.json), Codex answering its week from "pct" and as an
// API key where "apikey" is; their normal folders signed in as
// home@example.com. The usage endpoint, never to be asked, answers 429.
func accounts294World(t *testing.T) []string {
	t.Helper()
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusTooManyRequests)
	}))
	t.Cleanup(endpoint.Close)
	dir := t.TempDir()
	claudeHome, codexHome := filepath.Join(dir, "claude-home"), filepath.Join(dir, "codex-home")
	os.MkdirAll(claudeHome, 0o700)
	os.MkdirAll(codexHome, 0o700)
	os.WriteFile(filepath.Join(claudeHome, "email"), []byte("home@example.com"), 0o600)
	os.WriteFile(filepath.Join(claudeHome, ".claude.json"), claudeCache(t, "00000000-0000-4000-8000-0000000000a0", 20, 40), 0o600)
	os.WriteFile(filepath.Join(codexHome, "email"), []byte("home@example.com"), 0o600)
	os.WriteFile(filepath.Join(codexHome, "pct"), []byte("50"), 0o600)
	claude := filepath.Join(dir, "claude")
	os.WriteFile(claude, []byte(`#!/bin/sh
d="$CLAUDE_CONFIG_DIR"
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f "$d/email" ]; then echo "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"$(cat "$d/email")\"}"; else echo '{"loggedIn":false}'; fi;;
esac
`), 0o755)
	codex := filepath.Join(dir, "codex")
	os.WriteFile(codex, []byte(`#!/bin/sh
d="$CODEX_HOME"
case "$1" in
--version) echo "codex-cli 0.178.0"; exit;;
login) if [ -f "$d/email" ] || [ -f "$d/apikey" ]; then echo "Logged in using ChatGPT"; else echo "Not logged in"; exit 1; fi; exit;;
esac
while read req; do
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"account/read"'*)
    if [ -f "$d/email" ]; then echo '{"id":'$id',"result":{"account":{"type":"chatgpt","email":"'$(cat "$d/email")'","planType":"plus"},"requiresOpenaiAuth":true}}'
    elif [ -f "$d/apikey" ]; then echo '{"id":'$id',"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}'
    else echo '{"id":'$id',"result":{"account":null,"requiresOpenaiAuth":true}}'; fi;;
  *'"account/rateLimits/read"'*)
    if [ -f "$d/pct" ]; then echo '{"id":'$id',"result":{"rateLimits":{"primary":{"usedPercent":'$(cat "$d/pct")',"windowDurationMins":10080,"resetsAt":1795678770},"secondary":null,"planType":"plus"}}}'
    else echo '{"id":'$id',"result":{"rateLimits":{"primary":null,"secondary":null}}}'; fi;;
  *'"model/list"'*) echo '{"id":'$id',"result":{"data":[{"id":"gpt-fake","displayName":"Fake","isDefault":true}]}}';;
  *) echo '{"id":'$id',"result":{}}';;
  esac
done
`), 0o755)
	return []string{"AIDE_CLAUDE_BIN=" + claude, "CLAUDE_CONFIG_DIR=" + claudeHome, "AIDE_CLAUDE_USAGE_URL=" + endpoint.URL,
		"AIDE_CODEX_BIN=" + codex, "CODEX_HOME=" + codexHome}
}

// claudeCache is a .claude.json as Claude Code keeps it signed in to the
// account uuid, its plan usage read a minute ago (工单 #104).
func claudeCache(t *testing.T, uuid string, fiveHour, week float64) []byte {
	t.Helper()
	b, err := json.Marshal(map[string]any{
		"oauthAccount": map[string]any{"accountUuid": uuid},
		"cachedUsageUtilization": map[string]any{"fetchedAtMs": time.Now().Add(-time.Minute).UnixMilli(), "accountUuid": uuid, "utilization": map[string]any{
			"five_hour": map[string]any{"utilization": fiveHour, "resets_at": time.Now().Add(2 * time.Hour).UTC().Format(time.RFC3339)},
			"seven_day": map[string]any{"utilization": week, "resets_at": time.Now().Add(72 * time.Hour).UTC().Format(time.RFC3339)},
		}},
	})
	if err != nil {
		t.Fatal(err)
	}
	return b
}
