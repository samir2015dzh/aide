package e2e

import (
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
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
	dsh := os.Getenv("AIDE_REAL_DSH")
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
	api := httptest.NewServer(http.HandlerFunc(fakeDeepSeek))
	t.Cleanup(api.Close)
	env := []string{"DSH_HOME=" + home, "DSH_TELEMETRY_DISABLED=1", "DEEPSEEK_BASE_URL=" + api.URL, "DEEPSEEK_API_KEY=sk-test"}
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
