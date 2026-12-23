package e2e

import (
	"bufio"
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// The bridge plugin as DSH Desktop runs it (apps/dsh-bridge, loaded by Node
// with DSH's services faked) and aided's client of it speak the same
// protocol: hello, state, a prompt in queue mode under Aide's request id,
// cancel, a DSH that never takes a message failing as a timeout, and the
// rendezvous gone when DSH disposes the plugin (the token's refusal is in
// the plugin's own tests). On Windows the endpoint is a named pipe.
func TestDSHBridgePlugin(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	node, err := exec.LookPath("node")
	if err != nil {
		t.Skip("node not installed")
	}
	entry, _ := filepath.Abs(filepath.Join("apps", "dsh-bridge", "src", "index.ts")) // TestMain runs from the repository root
	script, _ := filepath.Abs(filepath.Join("e2e", "testdata", "dsh-bridge-host.mjs"))
	home, err := os.MkdirTemp("", "hmdsh-") // short: a Unix socket's path is
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(home) })

	cmd := exec.Command(node, script, entry)
	cmd.Env = append(os.Environ(), "DSH_HOME="+home)
	stdin, _ := cmd.StdinPipe()
	stdout, _ := cmd.StdoutPipe()
	// Node's own errors, kept for the failure message as well as shown.
	var stderr lockedBuffer
	cmd.Stderr = io.MultiWriter(os.Stderr, &stderr)
	began := time.Now()
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	exited := make(chan error, 1)
	go func() { exited <- cmd.Wait() }()
	t.Cleanup(func() { cmd.Process.Kill(); <-exited })
	lines := make(chan map[string]any, 16)
	go func() {
		sc := bufio.NewScanner(stdout)
		for sc.Scan() {
			var m map[string]any
			json.Unmarshal(sc.Bytes(), &m)
			lines <- m
		}
		close(lines)
	}()
	// what failed to come, and everything known of the Host process then:
	// how long it ran, whether it ended and how, and what Node printed.
	fail := func(what string, ended error) {
		t.Helper()
		state := "still running"
		if ended != nil || cmd.ProcessState != nil {
			state = fmt.Sprintf("ended (%v)", ended)
		}
		t.Fatalf("no %s from the plugin after %s; the Host is %s; node's stderr: %q",
			what, time.Since(began).Round(time.Millisecond), state, stderr.String())
	}
	// The next line within d, failing at once if the Host ends first.
	nextWithin := func(what string, d time.Duration) map[string]any {
		t.Helper()
		select {
		case m, ok := <-lines:
			if !ok {
				select {
				case err := <-exited:
					exited <- err
					fail(what, err)
				case <-time.After(5 * time.Second):
					fail(what, nil)
				}
			}
			return m
		case err := <-exited:
			exited <- err
			fail(what, err)
		case <-time.After(d):
			fail(what, nil)
		}
		return nil
	}
	next := func(what string) map[string]any { t.Helper(); return nextWithin(what, 15*time.Second) }
	// Readiness comes in two steps, each with its own signal:
	//  1. Node runs: the Host script's first line, {"node": version}, written
	//     before it loads anything. How long that takes is the computer's, not
	//     the plugin's: a fresh Windows runner scans the first node.exe it
	//     starts before it runs, which once took longer than the 15 s this
	//     test allowed for everything (windows-e2e, 2026-11-19). So it may take
	//     up to 2 minutes while Node is alive; Node ending fails at once, with
	//     what it printed.
	//  2. The plugin is ready: {"ready": true}, once DSH's apply() returned:
	//     the plugin loaded (its TypeScript stripped by Node) and its
	//     rendezvous is up. That is the plugin's own work: 15 s, as before.
	hello := nextWithin("start of node", 2*time.Minute)
	if hello["node"] == nil {
		t.Fatalf("plugin: %v", hello)
	}
	nodeStarted := time.Since(began)
	// Where DSH has a tool registry, the plugin registers the tool a
	// taken-over session answers with, as it starts.
	if m := next("the tool registered"); m["registered"] != "aide_message_send" {
		t.Fatalf("plugin: %v", m)
	}
	if m := next("start"); m["ready"] != true {
		t.Fatalf("plugin: %v", m)
	}
	ready := time.Since(began) - nodeStarted
	timing := fmt.Sprintf("node %v started in %s; the plugin was ready %s later", hello["node"], nodeStarted.Round(time.Millisecond), ready.Round(time.Millisecond))
	t.Log(timing)
	// In CI, also where a passing run shows it (the job's summary).
	if f := os.Getenv("GITHUB_STEP_SUMMARY"); f != "" {
		if w, err := os.OpenFile(f, os.O_APPEND|os.O_WRONLY|os.O_CREATE, 0o644); err == nil {
			fmt.Fprintf(w, "TestDSHBridgePlugin: %s\n\n", timing)
			w.Close()
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	var b *dshnative.Bridge
	for deadline := time.Now().Add(10 * time.Second); ; time.Sleep(50 * time.Millisecond) {
		if b, err = dshnative.DialBridge(ctx, home); err == nil || time.Now().After(deadline) {
			break
		}
	}
	if err != nil {
		t.Fatal(err)
	}
	defer b.Close()
	if b.Hello.Protocol != 1 || b.Hello.Version == "" || !b.Hello.Services.Agents {
		t.Fatalf("hello: %+v", b.Hello)
	}
	if live, status, err := b.State(ctx, "s_live"); err != nil || !live || status != "running" {
		t.Fatalf("state: %v %q %v", live, status, err)
	}
	if live, _, err := b.State(ctx, "s_cold"); err != nil || live {
		t.Fatalf("state of a session the Host doesn't run: %v %v", live, err)
	}
	if err := b.Prompt(ctx, "s_cold", "aide-01h", "继续，按计划", dshnative.Selections{}); err != nil {
		t.Fatal(err)
	}
	m := next("prompt")
	p, _ := m["prompt"].(map[string]any)
	if p["sessionId"] != "s_cold" || p["requestId"] != "aide-01h" || p["mode"] != "queue" || m["signal"] != true ||
		!strings.Contains(asJSON(p["content"]), `"text":"继续，按计划"`) {
		t.Fatalf("DSH was asked %v", m)
	}
	// A message's pictures (工单 #315): the plugin reads them where Aide saved
	// them, and DSH gets them after the text; one that is gone goes nowhere.
	shot := filepath.Join(home, "截图 1.png")
	if err := os.WriteFile(shot, []byte("a picture"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := b.Prompt(ctx, "s_cold", "aide-img", "看图", dshnative.Selections{}, dshnative.Image{Path: shot, MediaType: "image/png"}); err != nil {
		t.Fatal(err)
	}
	p, _ = next("prompt with a picture")["prompt"].(map[string]any)
	if c, _ := p["content"].([]any); len(c) != 2 || asJSON(c[0]) != `{"text":"看图","type":"text"}` ||
		asJSON(c[1]) != asJSON(map[string]any{"type": "image", "mediaType": "image/png", "data": base64.StdEncoding.EncodeToString([]byte("a picture"))}) {
		t.Fatalf("DSH was asked %v", p)
	}
	if err := b.Prompt(ctx, "s_cold", "aide-img2", "看图", dshnative.Selections{}, dshnative.Image{Path: shot + "x", MediaType: "image/png"}); !errors.As(err, new(*dshnative.BridgeError)) {
		t.Fatalf("a picture that is gone: %v", err)
	}
	// The session's options, then a message that sets its model and permission preset first,
	// as DSH's own pickers do; only what changes is set.
	if !b.Hello.Has("options") || !b.Hello.Has("selections") {
		t.Fatalf("features: %v", b.Hello.Features)
	}
	o, err := b.Options(ctx, "s_live")
	if err != nil || len(o.Models) != 2 || o.Models[0].Model != "deepseek-v4" || strings.Join(o.Models[0].Efforts, ",") != "low,high" ||
		len(o.Permissions) != 2 || o.Current.Permission != "ask" || o.Current.Model == nil || o.Current.Model.Model != "deepseek-v4-flash" {
		t.Fatalf("options: %+v %v", o, err)
	}
	sel := dshnative.Selections{Model: &dshnative.Model{Provider: "deepseek", Model: "deepseek-v4", Effort: "high"}, Permission: "auto"}
	if err := b.Prompt(ctx, "s_live", "aide-sel", "换个模型接着做", sel); err != nil {
		t.Fatal(err)
	}
	if m := next("selectModel"); asJSON(m["selectModel"]) != `{"model":"deepseek-v4","provider":"deepseek","reasoningEffort":"high","sessionId":"s_live"}` {
		t.Fatalf("DSH was asked %v", m)
	}
	if m := next("permission"); m["command"] != "/permission auto" {
		t.Fatalf("DSH was asked %v", m)
	}
	if m := next("prompt"); m["prompt"].(map[string]any)["requestId"] != "aide-sel" {
		t.Fatalf("DSH was asked %v", m)
	}
	if m := next("flush"); m["flush"] != true {
		t.Fatalf("DSH was asked %v", m)
	}
	if err := b.Prompt(ctx, "s_live", "aide-sel2", "同样的设置", sel); err != nil { // nothing to change now
		t.Fatal(err)
	}
	if m := next("prompt"); m["prompt"].(map[string]any)["requestId"] != "aide-sel2" {
		t.Fatalf("set again what the session already has: %v", m)
	}
	next("flush")
	if err := b.Prompt(ctx, "s_live", "aide-bad", "x", dshnative.Selections{Model: &dshnative.Model{Provider: "deepseek", Model: "gpt"}}); !errors.As(err, new(*dshnative.BridgeError)) {
		t.Fatalf("a model DSH doesn't offer: %v", err)
	}

	if ok, err := b.Cancel(ctx, "s_live"); err != nil || !ok {
		t.Fatalf("cancel: %v %v", ok, err)
	}
	if m := next("cancel"); m["cancel"] != "s_live" || asJSON(m["reason"]) != `{"kind":"user"}` {
		t.Fatalf("DSH was asked %v", m)
	}
	if ok, err := b.Cancel(ctx, "s_cold"); err != nil || ok {
		t.Fatalf("cancel of a session the Host doesn't run: %v %v", ok, err)
	}
	var be *dshnative.BridgeError
	if err := b.Prompt(ctx, "s_live", "aide-02", "  ", dshnative.Selections{}); !errors.As(err, &be) || be.Code != "bad-request" {
		t.Fatalf("an empty message: %v", err)
	}
	// The plugin gives up on DSH after 20 s and says so.
	pctx, pcancel := context.WithTimeout(ctx, 25*time.Second)
	err = b.Prompt(pctx, "s_live", "aide-03", "hang", dshnative.Selections{})
	pcancel()
	if !errors.As(err, &be) || be.Code != "timeout" {
		t.Fatalf("a DSH that never takes it: %v", err)
	}

	// A session another DSH process wrote (Aide's `dsh --profile acp`) goes
	// in DSH Desktop's sidebar (工单 #279): in a workspace made for its
	// folder, under Aide's title.
	// One DSH has not written yet, or whose folder is gone, is refused so.
	if !b.Hello.Has("attach") {
		t.Fatalf("features: %v", b.Hello.Features)
	}
	work := filepath.Join(home, "wt", "s-aide")
	writePlainDSHLog(t, home, "s-aide", work)
	at, err := b.Attach(ctx, "s-aide", "demo · Aide")
	if err != nil || !at.Created || !at.Added || at.Title != "demo · Aide" {
		t.Fatalf("attach: %+v %v", at, err)
	}
	if m := next("the session in a workspace"); asJSON(m["workspaceAttached"]) != asJSON(map[string]any{"sessionId": "s-aide", "path": at.Path, "title": "demo · Aide"}) {
		t.Fatalf("DSH was asked %v", m)
	}
	if again, err := b.Attach(ctx, "s-aide", "demo · Aide"); err != nil || again.Added || again.Created || again.WorkspaceID != at.WorkspaceID {
		t.Fatalf("attach again: %+v %v", again, err)
	}
	next("the session in a workspace again")
	if _, err := b.Attach(ctx, "s-unwritten", ""); !errors.As(err, &be) || be.Code != "not-found" {
		t.Fatalf("a session DSH has not written: %v", err)
	}
	writePlainDSHLog(t, home, "s-removed", filepath.Join(home, "wt", "s-removed"))
	os.RemoveAll(filepath.Join(home, "wt", "s-removed"))
	if _, err := b.Attach(ctx, "s-removed", ""); !errors.As(err, &be) || be.Code != "gone" {
		t.Fatalf("a session whose folder is gone: %v", err)
	}

	// Archived in Aide, archived in DSH Desktop's sidebar (工单 #67) by DSH's
	// own workspace registry, never stopping work: once, then back; a session
	// DSH does not know, or one at work here, is refused so.
	if !b.Hello.Has("archive") {
		t.Fatalf("features: %v", b.Hello.Features)
	}
	if err := b.Archive(ctx, "s-aide", true); err != nil {
		t.Fatalf("archive: %v", err)
	}
	if m := next("the session archived"); asJSON(m["archived"]) != `{"sessionId":"s-aide","stopActivity":false}` {
		t.Fatalf("DSH was asked %v", m)
	}
	if err := b.Archive(ctx, "s-aide", true); err != nil {
		t.Fatalf("archive again: %v", err)
	}
	if err := b.Archive(ctx, "s-aide", false); err != nil {
		t.Fatalf("unarchive: %v", err)
	}
	if m := next("the session unarchived"); asJSON(m["unarchived"]) != `{"sessionId":"s-aide"}` {
		t.Fatalf("DSH was asked %v (archived twice?)", m)
	}
	if err := b.Archive(ctx, "s-unwritten", true); !errors.As(err, &be) || be.Code != "not-found" {
		t.Fatalf("archiving a session DSH does not know: %v", err)
	}
	if err := b.Archive(ctx, "s_live", true); !errors.As(err, &be) || be.Code != "busy" {
		t.Fatalf("archiving a session at work: %v", err)
	}

	// Disposed with DSH: the rendezvous goes, and nothing answers.
	stdin.Close()
	for m := next("disposal"); m["disposed"] != true; m = next("disposal") {
	}
	if _, err := os.Stat(filepath.Join(dshnative.BridgeDir(home), "bridge.json")); !os.IsNotExist(err) {
		t.Fatalf("bridge.json after disposal: %v", err)
	}
	if _, err := dshnative.DialBridge(ctx, home); !errors.Is(err, dshnative.ErrBridgeNotInstalled) {
		t.Fatalf("after disposal: %v", err)
	}
}

// lockedBuffer is a bytes.Buffer safe to write from os/exec's copying goroutine
// while the test reads it.
type lockedBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (l *lockedBuffer) Write(p []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.b.Write(p)
}

func (l *lockedBuffer) String() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.b.String()
}

func asJSON(v any) string {
	b, _ := json.Marshal(v)
	return string(b)
}

// writePlainDSHLog writes DSH session id's header, working in cwd (made),
// as DSH writes a session.v4.jsonl the stand-in Host reads.
func writePlainDSHLog(t *testing.T, home, id, cwd string) {
	t.Helper()
	if err := os.MkdirAll(cwd, 0o700); err != nil {
		t.Fatal(err)
	}
	key := "--" + strings.Trim(strings.NewReplacer("/", "-", `\`, "-", ":", "-").Replace(cwd), "-") + "--"
	dir := filepath.Join(home, "sessions", key, id)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	h, _ := json.Marshal(map[string]any{"type": "session", "version": 4, "id": id, "createdAt": time.Now().UnixMilli(), "cwd": cwd, "isSeeded": false, "delegationDepth": 0})
	if err := os.WriteFile(filepath.Join(dir, "session.v4.jsonl"), append(h, '\n'), 0o600); err != nil {
		t.Fatal(err)
	}
}
