package e2e

import (
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	dshbridge "github.com/samir2015dzh/aide/apps/dsh-bridge"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// TestRealDSHBridge is the Aide plugin, as aided packs it, in the real
// DeepSeek Harness (AIDE_REAL_DSH): DSH's plugin manager takes it (its
// engines.dsh allows this DSH), its Host loads it, a session of Aide's runs
// in that Host and goes on there, what DSH wrote of it reads back, and
// archived in Aide it is archived in DSH. The Host is DSH's web profile: the
// desktop one runs only in DSH Desktop. CI runs it daily on DSH's latest
// release (ci.yml, dsh-latest).
func TestRealDSHBridge(t *testing.T) {
	home, env, dsh := realDSH(t, fakeDeepSeek)
	w := newOwnerMac(t, append(env, "AIDE_DEEPSEEK_BIN="+dsh, "PATH="+os.Getenv("PATH"),
		"AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none"), &localv1.GrantSpec{Agents: []string{"deepseek"}})
	s, r := w.startSession(time.Minute, "--agent", "deepseek", "--title", "In the real one", "--wait", "--prompt", "hello")
	if r.code != 0 || s.Status != "idle" || s.Result == "" {
		t.Fatalf("a session in DSH's Host: %+v %+v", s, r)
	}
	if r := w.cli(time.Minute, "session", "send", s.SessionID, "--message", "and again", "--wait"); r.code != 0 {
		t.Fatalf("send: %+v", r)
	}
	eventually(t, 20*time.Second, "DSH's own record of both turns, read back", func() bool {
		d, events, err := dshnative.Read(home, s.Ref)
		turns := 0
		for _, e := range events {
			if e.GetTurnCompleted() != nil {
				turns++
			}
		}
		return err == nil && d.Error == "" && d.Title == "In the real one" && turns == 2
	})
	if r := w.cli(time.Minute, "session", "archive", s.SessionID); r.code != 0 {
		t.Fatalf("archive: %+v", r)
	}
	eventually(t, 40*time.Second, "it archived in DSH", func() bool {
		archived, _ := dshnative.ArchivedState(home)
		return archived[s.Ref]
	})
}

// realDSH is the real DeepSeek Harness (AIDE_REAL_DSH) with a home of its own
// and the Aide plugin, its Host running, model answering for DeepSeek.
func realDSH(t *testing.T, model http.HandlerFunc) (home string, env []string, dsh string) {
	t.Helper()
	dsh = os.Getenv("AIDE_REAL_DSH")
	if testing.Short() || dsh == "" {
		t.Skip("real DeepSeek Harness only: AIDE_REAL_DSH=<its dsh command>")
	}
	home, err := os.MkdirTemp("", "dsh-home")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		for i := 0; os.RemoveAll(home) != nil && i < 50; i++ {
			time.Sleep(100 * time.Millisecond)
		}
	})
	b, err := dshbridge.Tarball()
	if err != nil {
		t.Fatal(err)
	}
	pkg := filepath.Join(home, "aide-dsh-bridge.tgz")
	if err := os.WriteFile(pkg, b, 0o600); err != nil {
		t.Fatal(err)
	}
	api := httptest.NewServer(model)
	t.Cleanup(api.Close)
	env = []string{"DSH_HOME=" + home, "DSH_TELEMETRY_DISABLED=1", "DEEPSEEK_BASE_URL=" + api.URL, "DEEPSEEK_API_KEY=sk-test"}
	add := exec.Command(dsh, "plugin", "--profile", "web", "add", pkg)
	add.Env = append(os.Environ(), env...)
	if out, err := add.CombinedOutput(); err != nil {
		t.Fatalf("DSH did not install the plugin: %v\n%s", err, out)
	}
	host := exec.Command(dsh, "--profile", "web", "--no-open", "--port", "0")
	host.Env = add.Env
	var out strings.Builder
	host.Stdout, host.Stderr = &out, &out
	if err := host.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		host.Process.Kill()
		host.Wait()
		if t.Failed() {
			t.Logf("==== DSH ====\n%s", out.String())
		}
	})
	eventually(t, 30*time.Second, "the plugin answering", func() bool {
		_, err := os.Stat(filepath.Join(dshnative.BridgeDir(home), "bridge.json"))
		return err == nil
	})
	return home, env, dsh
}

// TestRealDSHQueue is a message steered into a turn that runs in the real
// DeepSeek Harness, and what waits there listed, changed, sent now, taken
// back, and kept over a stop, as the plugin does each for aided
// (docs/dsh-takeover.md, section 7.7).
func TestRealDSHQueue(t *testing.T) {
	var hold atomic.Bool
	home, env, dsh := realDSH(t, func(w http.ResponseWriter, r *http.Request) {
		for hold.Load() && r.Context().Err() == nil {
			time.Sleep(20 * time.Millisecond)
		}
		fakeDeepSeek(w, r)
	})
	w := newOwnerMac(t, append(env, "AIDE_DEEPSEEK_BIN="+dsh, "PATH="+os.Getenv("PATH"),
		"AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none"), &localv1.GrantSpec{Agents: []string{"deepseek"}})
	s, r := w.startSession(time.Minute, "--agent", "deepseek", "--title", "Queued", "--wait", "--prompt", "hello")
	if r.code != 0 || s.Status != "idle" {
		t.Fatalf("a session in DSH's Host: %+v %+v", s, r)
	}
	type item struct {
		ID, Text string
		Steering bool
	}
	type answer struct {
		Mode    string
		Items   []item
		Running bool
	}
	try := func(method string, params map[string]any) (answer, string) {
		t.Helper()
		params["sessionId"] = s.Ref
		var a answer
		code := askDSHBridge(t, home, method, params, &a)
		return a, code
	}
	ask := func(method string, params map[string]any) answer {
		t.Helper()
		a, code := try(method, params)
		if code != "" {
			t.Fatalf("%s %v: %s", method, params, code)
		}
		return a
	}
	sent := 0
	send := func(mode, text string) {
		t.Helper()
		sent++
		if a := ask("prompt", map[string]any{"requestId": fmt.Sprintf("aide-queue-%d", sent), "text": text, "mode": mode}); a.Mode != mode {
			t.Fatalf("%q sent to %s went to %q", text, mode, a.Mode)
		}
	}
	texts := func(a answer) (steering, waiting string) {
		var in, after []string
		for _, i := range a.Items {
			if i.Steering {
				in = append(in, i.Text)
			} else {
				after = append(after, i.Text)
			}
		}
		return strings.Join(in, "|"), strings.Join(after, "|")
	}
	want := func(when string, a answer, steering, waiting string, running bool) {
		t.Helper()
		if in, after := texts(a); in != steering || after != waiting || a.Running != running {
			t.Fatalf("%s: %+v, want %q in the turn, %q waiting, running %v", when, a, steering, waiting, running)
		}
	}
	change := func(text, action, words string) (answer, string) {
		t.Helper()
		for _, i := range ask("queue", map[string]any{}).Items {
			if i.Text == text {
				return try("queueChange", map[string]any{"itemId": i.ID, "action": action, "text": words})
			}
		}
		t.Fatalf("%q does not wait", text)
		return answer{}, ""
	}

	hold.Store(true)
	send("queue", "the turn")
	eventually(t, 20*time.Second, "its turn running", func() bool {
		a := ask("queue", map[string]any{})
		return a.Running && len(a.Items) == 0
	})
	send("steer", "into it")
	for _, text := range []string{"to change", "to send now", "to take back"} {
		send("queue", text)
	}
	want("sent", ask("queue", map[string]any{}), "into it", "to change|to send now|to take back", true)
	gone := ask("queue", map[string]any{}).Items[3].ID
	a, code := change("to take back", "remove", "")
	if code != "" {
		t.Fatal(code)
	}
	want("taken back", a, "into it", "to change|to send now", true)
	if _, code := try("queueChange", map[string]any{"itemId": gone, "action": "remove"}); code != "not-found" {
		t.Fatalf("one taken back already: %q", code)
	}
	if a, code = change("to change", "edit", "changed"); code != "" {
		t.Fatal(code)
	}
	want("changed", a, "into it", "changed|to send now", true)
	if a, code = change("to send now", "send", ""); code != "" {
		t.Fatal(code)
	}
	want("sent now", a, "into it|to send now", "changed", true)

	ask("cancel", map[string]any{})
	eventually(t, 20*time.Second, "the turn stopped", func() bool { return !ask("queue", map[string]any{}).Running })
	want("stopped", ask("queue", map[string]any{}), "into it|to send now", "changed", false)
	hold.Store(false)
	if _, code := change("changed", "send", ""); code != "" {
		t.Fatal(code)
	}
	eventually(t, 30*time.Second, "all that waited taken up, once each", func() bool {
		if a := ask("queue", map[string]any{}); a.Running || len(a.Items) > 0 {
			return false
		}
		_, events, err := dshnative.Read(home, s.Ref)
		var said []string
		for _, e := range events {
			if u := e.GetUserMessage(); u != nil {
				said = append(said, u.Text)
			}
		}
		slices.Sort(said)
		t.Logf("%q %v", said, err)
		return err == nil && strings.Join(said, "|") == "changed|hello|into it|the turn|to send now"
	})
}

// askDSHBridge is one call to the plugin, as aided makes it, and its error's code.
func askDSHBridge(t *testing.T, home, method string, params map[string]any, res any) (code string) {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(dshnative.BridgeDir(home), "bridge.json"))
	if err != nil {
		t.Fatal(err)
	}
	var at struct{ Endpoint, Token string }
	if err := json.Unmarshal(b, &at); err != nil {
		t.Fatal(err)
	}
	c, err := net.Dial("unix", at.Endpoint)
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	c.SetDeadline(time.Now().Add(30 * time.Second))
	if err := json.NewEncoder(c).Encode(map[string]any{"id": 1, "token": at.Token, "method": method, "params": params}); err != nil {
		t.Fatal(err)
	}
	var got struct {
		Result json.RawMessage
		Error  *struct{ Code, Message string }
	}
	if err := json.NewDecoder(c).Decode(&got); err != nil {
		t.Fatalf("%s: %v", method, err)
	}
	if got.Error != nil {
		t.Logf("%s: %s: %s", method, got.Error.Code, got.Error.Message)
		return got.Error.Code
	}
	if err := json.Unmarshal(got.Result, res); err != nil {
		t.Fatalf("%s: %v", method, err)
	}
	return ""
}
