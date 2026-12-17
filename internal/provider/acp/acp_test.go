package acp

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

var fakeBin string

func TestMain(m *testing.M) {
	if mode := os.Getenv("AIDE_TEST_FAKE_DSH"); mode != "" {
		fakeDSH(mode) // this binary, started as DSH (dshkeys_test.go)
		os.Exit(0)
	}
	dir, err := os.MkdirTemp("", "fakeacp")
	if err != nil {
		panic(err)
	}
	fakeBin = filepath.Join(dir, "fakeacp")
	if runtime.GOOS == "windows" {
		fakeBin += ".exe"
	}
	if out, err := exec.Command("go", "build", "-o", fakeBin, "./fakeacp").CombinedOutput(); err != nil {
		panic(fmt.Sprintf("build fakeacp: %v\n%s", err, out))
	}
	code := m.Run()
	os.RemoveAll(dir)
	os.Exit(code)
}

type recorder struct {
	mu    sync.Mutex
	calls []provider.ToolAction
	deny  bool
}

func (r *recorder) gate(_ context.Context, a provider.ToolAction) provider.Decision {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.calls = append(r.calls, a)
	if r.deny {
		return provider.Decision{Reason: "denied by test"}
	}
	return provider.Decision{Allow: true}
}

type fixture struct {
	t     *testing.T
	dir   string
	state string
	env   []string
	gate  *recorder
	p     *Provider
}

func newFixture(t *testing.T, env ...string) *fixture {
	f := &fixture{t: t, dir: t.TempDir(), state: t.TempDir(), gate: &recorder{}}
	f.dir, _ = filepath.EvalSymlinks(f.dir)
	f.env = append(append(os.Environ(), "FAKE_ACP_STATE="+f.state), env...)
	f.p = &Provider{Agent: Agent{Name: "fake", Command: "fakeacp", Args: []string{"acp"}}, Binary: fakeBin}
	return f
}

func (f *fixture) start(prompt, resume, model string) (provider.Session, error) {
	s, err := f.p.Start(context.Background(), provider.StartSpec{WorkDir: f.dir, TempDir: f.t.TempDir(),
		Prompt: prompt, ResumeRef: resume, Model: model, Env: f.env, Gate: f.gate.gate})
	if err == nil {
		f.t.Cleanup(func() { s.Close() }) // a running agent keeps its folders (Windows cannot delete them)
	}
	return s, err
}

func collect(t *testing.T, s provider.Session) (events []provider.Event, done provider.Event) {
	t.Helper()
	deadline := time.After(30 * time.Second)
	for {
		select {
		case e, ok := <-s.Events():
			if !ok {
				t.Fatalf("events closed: %v", s.Err())
			}
			events = append(events, e)
			if e.Kind == provider.EventTurnCompleted {
				return events, e
			}
		case <-deadline:
			t.Fatalf("timed out; events so far: %+v", events)
		}
	}
}

func of(events []provider.Event, k provider.EventKind) []provider.Event {
	var out []provider.Event
	for _, e := range events {
		if e.Kind == k {
			out = append(out, e)
		}
	}
	return out
}

func TestTurnsToolsAndLoad(t *testing.T) {
	f := newFixture(t)
	s, err := f.start("say hello world\nwrite sub/a.txt hi\nshell echo from-shell\nread sub/a.txt", "", "")
	if err != nil {
		t.Fatal(err)
	}
	evs, done := collect(t, s)
	refs := of(evs, provider.EventRef)
	if len(refs) != 1 || !strings.HasPrefix(refs[0].Ref, "fake-") {
		t.Fatalf("refs: %+v", refs)
	}
	ref := refs[0].Ref
	if msgs := of(evs, provider.EventAgentMessage); len(msgs) != 1 || msgs[0].Text != "hello world" {
		t.Fatalf("chunks must merge into one message: %+v", msgs)
	}
	calls := of(evs, provider.EventToolCall)
	if len(calls) != 3 || calls[0].ToolKind != provider.ToolEdit || calls[1].ToolKind != provider.ToolShell || calls[2].ToolKind != provider.ToolRead ||
		calls[0].Decision == nil || !calls[0].Decision.Allow || calls[0].Summary != "Write sub/a.txt" {
		t.Fatalf("tool calls: %+v", calls)
	}
	// One gate decision per tool call, made once its input is known
	// (each is announced empty, then filled in, then asks permission).
	g := f.gate.calls
	if len(g) != 3 || g[0].Paths[0] != filepath.Join(f.dir, "sub/a.txt") || g[1].Command != "echo from-shell" || g[2].Paths[0] != filepath.Join(f.dir, "sub/a.txt") {
		t.Fatalf("gate: %+v", g)
	}
	results := of(evs, provider.EventToolResult)
	if len(results) != 3 || results[0].IsError || !strings.Contains(results[1].Summary, "from-shell") || results[2].Summary != "hi\n" {
		t.Fatalf("results: %+v", results)
	}
	if done.IsError || done.Text != "hello world" || done.Usage.InputTokens != 105 || done.Usage.OutputTokens != 20 {
		t.Fatalf("turn: %+v", done)
	}
	if b, _ := os.ReadFile(filepath.Join(f.dir, "sub/a.txt")); string(b) != "hi\n" {
		t.Fatalf("file: %q", b)
	}

	if err := s.Send(context.Background(), provider.Input{Text: "history"}); err != nil {
		t.Fatal(err)
	}
	if _, done := collect(t, s); done.Text != "history: 2 turns" {
		t.Fatalf("turn 2: %+v", done)
	}
	s.Close()
	<-s.Done()

	// A new process loads the session; the replayed history is not
	// reported again.
	s, err = f.start("history", ref, "")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	evs, done = collect(t, s)
	if done.Text != "history: 3 turns" || len(of(evs, provider.EventToolCall)) != 0 || len(of(evs, provider.EventAgentMessage)) != 1 {
		t.Fatalf("after load: %+v", evs)
	}
	if r := of(evs, provider.EventRef); len(r) != 1 || r[0].Ref != ref {
		t.Fatalf("ref after load: %+v", r)
	}
}

// The reply streams as drafts (each agent_message_chunk) that add up to
// the one message stored when the agent moves on.
func TestDraftsAddUpToMessage(t *testing.T) {
	f := newFixture(t)
	s, err := f.start("stream Hello, world\\nand more\nshell echo x", "", "")
	if err != nil {
		t.Fatal(err)
	}
	evs, _ := collect(t, s)
	var drafts string
	for _, e := range of(evs, provider.EventAgentDraft) {
		drafts += e.Text
	}
	msgs := of(evs, provider.EventAgentMessage)
	if len(of(evs, provider.EventAgentDraft)) < 2 || drafts != "Hello, world\nand more" || len(msgs) != 1 || msgs[0].Text != drafts {
		t.Fatalf("drafts %q, messages %+v", drafts, msgs)
	}
}

func TestResumeModes(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_RESUME=resume")
	s, err := f.start("say one", "", "")
	if err != nil {
		t.Fatal(err)
	}
	evs, _ := collect(t, s)
	ref := of(evs, provider.EventRef)[0].Ref
	s.Close()
	s, err = f.start("history", ref, "")
	if err != nil {
		t.Fatal(err)
	}
	if _, done := collect(t, s); done.Text != "history: 2 turns" {
		t.Fatalf("resume: %+v", done)
	}
	s.Close()
	if _, err := f.start("history", "fake-missing", ""); err == nil || !strings.Contains(err.Error(), "session/resume") || kind(err) != sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED {
		t.Fatalf("unknown session must be a refused resume, so the kernel starts fresh: %v", err)
	}

	f2 := newFixture(t, "FAKE_ACP_RESUME=none")
	f2.state = f.state
	if _, err := f2.start("history", ref, ""); err == nil || !strings.Contains(err.Error(), "cannot resume") || kind(err) != sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED {
		t.Fatalf("agent without resume: %v", err)
	}
}

func TestGateDenies(t *testing.T) {
	f := newFixture(t)
	f.gate.deny = true
	s, err := f.start("write a.txt nope\nsay after", "", "")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	evs, done := collect(t, s)
	calls := of(evs, provider.EventToolCall)
	if len(calls) != 1 || calls[0].Decision.Allow || calls[0].Decision.Reason != "denied by test" {
		t.Fatalf("calls: %+v", calls)
	}
	if r := of(evs, provider.EventToolResult); len(r) != 1 || !r[0].IsError {
		t.Fatalf("results: %+v", r)
	}
	if _, err := os.Stat(filepath.Join(f.dir, "a.txt")); err == nil {
		t.Fatal("denied write happened")
	}
	if done.IsError || done.Text != "after" {
		t.Fatalf("turn: %+v", done)
	}
}

// A grant the agent would remember beyond this session is never chosen.
func TestNeverAllowAlways(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_ALLOW_ALWAYS_ONLY=1")
	s, err := f.start("write a.txt x", "", "")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	collect(t, s)
	if _, err := os.Stat(filepath.Join(f.dir, "a.txt")); err == nil {
		t.Fatal("write went through an allow_always option")
	}
}

func TestAuthAndModel(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_AUTH=cursor_login", "FAKE_ACP_MODELS=m1")
	if _, err := f.start("say x", "", ""); err == nil || !strings.Contains(err.Error(), "Authentication required") || kind(err) != sessionv1.FailureKind_FAILURE_KIND_AUTH {
		t.Fatalf("without authenticate: %v", err)
	}
	f.p.Auth = []string{"cursor_login"}
	s, err := f.start("say x", "", "m1")
	if err != nil {
		t.Fatal(err)
	}
	collect(t, s)
	s.Close()
	if _, err := f.start("say x", "", "m2"); err == nil || !strings.Contains(err.Error(), `model "m2"`) || kind(err) != sessionv1.FailureKind_FAILURE_KIND_MODEL_UNAVAILABLE {
		t.Fatalf("unknown model must fail the start: %v", err)
	}
}

// Agents that list models as a session config option (the current ACP way)
// get session/set_config_option; unknown models fail before the prompt.
func TestModelConfigOption(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large")
	s, err := f.start("say x", "", "large")
	if err != nil {
		t.Fatal(err)
	}
	collect(t, s)
	s.Close()
	if _, err := f.start("say x", "", "huge"); err == nil || !strings.Contains(err.Error(), "available: small, large") {
		t.Fatalf("unknown model: %v", err)
	}
}

// A new session says what it offers (models with their reasoning efforts,
// modes) and what it runs with unless told, as config options; a model,
// effort and mode Aide names are set through them, an effort after the
// model it depends on. One not offered fails the start.
func TestSessionConfigOptions(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large", "FAKE_ACP_EFFORTS=small=low;large=low|high", "FAKE_ACP_MODES=ask,code")
	run := func(spec provider.StartSpec) (provider.Event, string) {
		t.Helper()
		spec.WorkDir, spec.TempDir, spec.Prompt, spec.Env, spec.Gate = f.dir, t.TempDir(), "config", f.env, f.gate.gate
		s, err := f.p.Start(context.Background(), spec)
		if err != nil {
			t.Fatal(err)
		}
		defer s.Close()
		events, done := collect(t, s)
		return of(events, provider.EventRef)[0], done.Text
	}
	ref, ran := run(provider.StartSpec{})
	want := &provider.Offers{
		Models: []provider.Model{{ID: "small", Name: "small", Source: "Models", Efforts: []string{"low"}}, {ID: "large", Name: "large", Source: "Models"}},
		Modes:  []provider.Mode{{ID: "ask", Name: "Mode ask"}, {ID: "code", Name: "Mode code"}},
		Own:    provider.Settings{Model: "small", Mode: "ask"}}
	if !reflect.DeepEqual(ref.Offers, want) || ref.Model != "small" || ref.Effort != "" || ran != "config: small  ask" {
		t.Fatalf("unset: %+v %+v, ran %q", ref, ref.Offers, ran)
	}
	ref, ran = run(provider.StartSpec{Model: "large", Effort: "high", Mode: "code"})
	want.Models[1].Efforts = []string{"low", "high"} // the chosen model's, as the agent said once it was chosen
	if !reflect.DeepEqual(ref.Offers, want) || ref.Model != "large" || ref.Effort != "high" || ran != "config: large high code" {
		t.Fatalf("set: %+v %+v, ran %q", ref, ref.Offers, ran)
	}
	for _, c := range []struct {
		spec provider.StartSpec
		want string
		kind sessionv1.FailureKind
	}{
		{provider.StartSpec{Model: "small", Effort: "high"}, `reasoning effort "high": not offered by the agent (available: low)`, sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST},
		{provider.StartSpec{Mode: "yolo"}, `mode "yolo": not offered by the agent (available: ask, code)`, sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST},
		{provider.StartSpec{Model: "huge"}, `model "huge": not offered by the agent (available: small, large)`, sessionv1.FailureKind_FAILURE_KIND_MODEL_UNAVAILABLE},
	} {
		c.spec.WorkDir, c.spec.TempDir, c.spec.Prompt, c.spec.Env = f.dir, t.TempDir(), "config", f.env
		if _, err := f.p.Start(context.Background(), c.spec); err == nil || !strings.Contains(err.Error(), c.want) || kind(err) != c.kind {
			t.Fatalf("%+v: %v", c.spec, err)
		}
	}
}

// Agents older than config options offer modes (session/set_mode); an
// effort they cannot take fails the start. A resumed session offers
// nothing new.
func TestSessionModes(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_MODES=default,plan", "FAKE_ACP_MODELS=m1")
	s, err := f.p.Start(context.Background(), provider.StartSpec{WorkDir: f.dir, TempDir: t.TempDir(), Prompt: "config", Mode: "plan", Model: "m1", Env: f.env})
	if err != nil {
		t.Fatal(err)
	}
	events, done := collect(t, s)
	s.Close()
	ref := of(events, provider.EventRef)[0]
	if o := ref.Offers; o == nil || len(o.Models) != 0 || !reflect.DeepEqual(o.Modes, []provider.Mode{{ID: "default", Name: "Mode default"}, {ID: "plan", Name: "Mode plan"}}) ||
		o.Own != (provider.Settings{Mode: "default"}) || done.Text != "config: m1  plan" {
		t.Fatalf("offers %+v, ran %q", ref.Offers, done.Text)
	}
	if _, err := f.p.Start(context.Background(), provider.StartSpec{WorkDir: f.dir, TempDir: t.TempDir(), Prompt: "config", Effort: "high", Env: f.env}); err == nil ||
		!strings.Contains(err.Error(), `reasoning effort "high": the agent offers no choice of it`) {
		t.Fatalf("an effort it cannot take: %v", err)
	}
	s, err = f.p.Start(context.Background(), provider.StartSpec{WorkDir: f.dir, TempDir: t.TempDir(), Prompt: "config", Mode: "plan", ResumeRef: ref.Ref, Env: f.env})
	if err != nil {
		t.Fatal(err)
	}
	events, done = collect(t, s)
	s.Close()
	if ref := of(events, provider.EventRef)[0]; ref.Offers != nil || done.Text != "config:   plan" {
		t.Fatalf("resumed: %+v, ran %q", ref, done.Text)
	}
}

// Stopping a session of an agent that takes session/close (DSH) closes it
// first, a turn in progress too, so the agent keeps what it has; one that
// does not take it is only stopped.
func TestCloseSession(t *testing.T) {
	for _, closes := range []bool{true, false} {
		env := []string{}
		if closes {
			env = append(env, "FAKE_ACP_CLOSE=1")
		}
		f := newFixture(t, env...)
		s, err := f.start("say waiting\nsleep 30s", "", "")
		if err != nil {
			t.Fatal(err)
		}
		for e := range s.Events() {
			if e.Kind == provider.EventAgentMessage || e.Kind == provider.EventAgentDraft {
				break
			}
		}
		started := time.Now()
		s.Close()
		if took := time.Since(started); took > 5*time.Second {
			t.Fatalf("close took %v", took)
		}
		b, _ := os.ReadFile(filepath.Join(f.state, "closed.log"))
		if ref := s.(*session).sessionID; closes != (strings.TrimSpace(string(b)) == ref) {
			t.Fatalf("session/close %v: closed.log %q, session %s", closes, b, ref)
		}
	}
}

func TestInterruptAndFailure(t *testing.T) {
	f := newFixture(t)
	s, err := f.start("say waiting\nsleep 30s\nsay never", "", "")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	time.Sleep(300 * time.Millisecond)
	if err := s.Interrupt(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, done := collect(t, s); !done.IsError || done.Text != "interrupted" {
		t.Fatalf("interrupted turn: %+v", done)
	}
	s.Send(context.Background(), provider.Input{Text: "fail model overloaded"})
	if _, done := collect(t, s); !done.IsError || !strings.Contains(done.Text, "model overloaded") || done.Failure == nil || done.Failure.Kind != sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT {
		t.Fatalf("failed turn: %+v", done)
	}
	s.Send(context.Background(), provider.Input{Text: "say still alive"})
	if _, done := collect(t, s); done.IsError || done.Text != "still alive" {
		t.Fatalf("turn after failure: %+v", done)
	}
}

// A JSON-RPC auth_required error on a prompt is AUTH whatever its text.
func TestPromptAuthRequired(t *testing.T) {
	f := newFixture(t)
	s, err := f.start("fail-code -32000 please sign in again", "", "")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	if _, done := collect(t, s); done.Failure == nil || done.Failure.Kind != sessionv1.FailureKind_FAILURE_KIND_AUTH {
		t.Fatalf("turn: %+v", done)
	}
}

// ACP's -32003 (Quota exceeded) is QUOTA whatever its text, and the reset
// time its data names is the failure's retry_after (工单 #292, for #293):
// as claude-agent-acp and codex-acp send it.
func TestPromptQuotaExceeded(t *testing.T) {
	f := newFixture(t)
	s, err := f.start("quota 2h the 5-hour limit is used up", "", "")
	if err != nil {
		t.Fatal(err)
	}
	_, done := collect(t, s)
	if done.Failure == nil || done.Failure.Kind != sessionv1.FailureKind_FAILURE_KIND_QUOTA || !done.IsError {
		t.Fatalf("turn: %+v", done)
	}
	if got := done.Failure.RetryAfter; got < 2*time.Hour-time.Minute || got > 2*time.Hour+time.Second {
		t.Fatalf("retry after %v, want about 2h", got)
	}
	if p := done.Failure.Proto(); p.RetryAfterSeconds < 7140 || p.RetryAfterSeconds > 7201 || p.Retryable {
		t.Fatalf("proto: %+v", p)
	}
	// One that names no reset time is QUOTA still, with none.
	s.Send(context.Background(), provider.Input{Text: "quota - Quota exceeded"})
	if _, done := collect(t, s); done.Failure == nil || done.Failure.Kind != sessionv1.FailureKind_FAILURE_KIND_QUOTA || done.Failure.RetryAfter != 0 {
		t.Fatalf("without a reset time: %+v", done)
	}
}

func TestQuotaResetIn(t *testing.T) {
	now := time.Date(2026, 12, 17, 10, 0, 0, 0, time.UTC)
	defer func(f func() time.Time) { timeNow = f }(timeNow)
	timeNow = func() time.Time { return now }
	for _, c := range []struct {
		data string
		want time.Duration
	}{
		{`{"poolId":"plan","meterId":"five_hour","resetsAt":"2026-12-17T12:30:00Z"}`, 150 * time.Minute},
		{`{"resetsAt":"2026-12-17T19:00:00+08:00"}`, time.Hour},  // an offset
		{`{"resetsAt":"2026-12-17T10:00:00.400Z"}`, time.Second}, // never before it
		{`{"resetsAt":"2026-12-17T09:00:00Z"}`, 0},               // past
		{`{"resetsAt":"soon"}`, 0},
		{`{"errorKind":"rate_limit"}`, 0},
		{`null`, 0},
		{``, 0},
	} {
		if got := quotaResetIn(json.RawMessage(c.data)); got != c.want {
			t.Errorf("%s: %v, want %v", c.data, got, c.want)
		}
	}
}

func kind(err error) sessionv1.FailureKind {
	return provider.FailureOf(err, sessionv1.FailureKind_FAILURE_KIND_UNKNOWN).Kind
}

func TestDiscover(t *testing.T) {
	info := (&Provider{Agent: Agent{Name: "fake", Command: "fakeacp"}, Binary: fakeBin}).Discover(context.Background())
	if !info.Available || info.Version != "1.2.3" {
		t.Fatalf("info: %+v", info)
	}
	info = (&Provider{Agent: Agent{Name: "nope", Command: "aide-no-such-agent"}, PathEnv: t.TempDir()}).Discover(context.Background())
	if info.Available || !strings.Contains(info.Detail, "not found") {
		t.Fatalf("missing agent: %+v", info)
	}
}

// An ACP server is found by its handshake, not by --version (工单 #175/#176):
// one that ends at once on --version, as Antigravity's does, is available,
// its version the one initialize gives. A check not on purpose keeps the
// last handshake while the program is the same file; on purpose, or the
// file changed, it is asked again. One that does not start, or does not
// answer, says which.
func TestDiscoverByHandshake(t *testing.T) {
	log := filepath.Join(t.TempDir(), "methods")
	t.Setenv("FAKE_ACP_LOG", log)
	t.Setenv("FAKE_ACP_NO_VERSION_FLAG", "1")
	bin := filepath.Join(t.TempDir(), filepath.Base(fakeBin))
	b, err := os.ReadFile(fakeBin)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(bin, b, 0o755); err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command(bin, "--version").CombinedOutput(); err == nil || !strings.Contains(string(out), "Unknown command line flag") {
		t.Fatalf("the stand-in takes --version: %v %s", err, out)
	}
	p := &Provider{Agent: Agent{Name: "fake", Command: "fakeacp"}, Binary: bin}
	handshakes := func() int { b, _ := os.ReadFile(log); return strings.Count(string(b), "initialize") }
	if info := p.Discover(context.Background()); !info.Available || info.Version != "1.2.3" || info.Problem != provider.ProblemNone {
		t.Fatalf("found by its handshake: %+v", info)
	}
	if info := p.Discover(context.Background()); !info.Available || info.Version != "1.2.3" || handshakes() != 1 {
		t.Fatalf("a passive check keeps it: %+v, %d handshakes", info, handshakes())
	}
	if info := p.Discover(provider.OnPurpose(context.Background())); !info.Available || handshakes() != 2 {
		t.Fatalf("on purpose, asked again: %+v, %d handshakes", info, handshakes())
	}
	later := time.Now().Add(time.Minute)
	os.Chtimes(bin, later, later) // another program in its place
	if info := p.Discover(context.Background()); !info.Available || handshakes() != 3 {
		t.Fatalf("a changed file, asked again: %+v, %d handshakes", info, handshakes())
	}

	if runtime.GOOS == "windows" {
		return // the rest stands in with shell scripts
	}
	dir := t.TempDir()
	script := func(name, body string) string {
		path := filepath.Join(dir, name)
		os.WriteFile(path, []byte("#!/bin/sh\n"+body+"\n"), 0o755)
		return path
	}
	broken := &Provider{Agent: Agent{Name: "fake", Command: "broken"}, Binary: script("broken", "echo 'cannot open its library' >&2; exit 3")}
	if info := broken.Discover(context.Background()); info.Available || info.Problem != provider.ProblemFailed || !strings.Contains(info.Detail, "cannot open its library") {
		t.Fatalf("one that does not start: %+v", info)
	}
	silent := &Provider{Agent: Agent{Name: "fake", Command: "silent"}, Binary: script("silent", "exec sleep 30")}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	if info := silent.Discover(ctx); info.Available || info.Problem != provider.ProblemTimedOut {
		t.Fatalf("one that does not answer: %+v", info)
	}
}

// Images go as image blocks only to agents that declare they take them;
// the text lists the files either way.
func TestImagesOnlyWhenTheAgentTakesThem(t *testing.T) {
	img := filepath.Join(t.TempDir(), "a.png")
	os.WriteFile(img, []byte("\x89PNG\r\n\x1a\nfake"), 0o600)
	for _, c := range []struct {
		env  string
		want string
	}{{"FAKE_ACP_IMAGES=1", "images: image/png"}, {"FAKE_ACP_IMAGES=0", "images: "}} {
		f := newFixture(t, c.env)
		s, err := f.p.Start(context.Background(), provider.StartSpec{WorkDir: f.dir, TempDir: t.TempDir(),
			Prompt: "images", Images: []provider.Image{{Path: img, MediaType: "image/png"}}, Env: f.env, Gate: f.gate.gate})
		if err != nil {
			t.Fatal(err)
		}
		if _, done := collect(t, s); done.Text != c.want {
			t.Fatalf("%s: %+v", c.env, done)
		}
		s.Close()
	}
}

// Every other attached file goes as a resource_link to the saved file, which
// the agent can read; an image does too when the agent takes no images (and
// the text then does not say it is shown one), audio goes inline to an
// agent that takes audio (工单 #91).
func TestFilesGoAsLinks(t *testing.T) {
	dir := t.TempDir()
	write := func(name, data string) string {
		p := filepath.Join(dir, name)
		os.WriteFile(p, []byte(data), 0o600)
		return p
	}
	sum := func(data string) string {
		b := sha256.Sum256([]byte(data))
		return hex.EncodeToString(b[:])[:12]
	}
	img, notes, voice := write("a.png", "\x89PNG\r\n\x1a\nfake"), write("notes.txt", "the secret is 42\n"), write("voice.wav", "RIFF....WAVEfmt ")
	for _, c := range []struct {
		env  string
		want string
	}{
		{"FAKE_ACP_IMAGES=1", "files: image image/png " + sum("\x89PNG\r\n\x1a\nfake") + "; link notes.txt text/plain " + sum("the secret is 42\n") + "; link voice.wav audio/wav " + sum("RIFF....WAVEfmt ")},
		{"FAKE_ACP_AUDIO=1", "files: link notes.txt text/plain " + sum("the secret is 42\n") + "; audio audio/wav " + sum("RIFF....WAVEfmt ") + "; link a.png image/png " + sum("\x89PNG\r\n\x1a\nfake")},
	} {
		f := newFixture(t, c.env)
		s, err := f.p.Start(context.Background(), provider.StartSpec{WorkDir: f.dir, TempDir: t.TempDir(),
			Prompt: "files\n- " + img + " (image/png, 12 bytes" + provider.ShownAsImage + ")",
			Images: []provider.Image{{Path: img, MediaType: "image/png"}},
			Files:  []provider.File{{Path: notes, Name: "notes.txt", MediaType: "text/plain", Size: 17}, {Path: voice, Name: "voice.wav", MediaType: "audio/wav", Size: 16}},
			Env:    f.env, Gate: f.gate.gate})
		if err != nil {
			t.Fatal(err)
		}
		if _, done := collect(t, s); done.Text != c.want {
			t.Fatalf("%s:\n got %q\nwant %q", c.env, done.Text, c.want)
		}
		s.Close()
	}
	if u := fileURI("/tmp/a b/x#1.txt"); u != "file:///tmp/a%20b/x%231.txt" {
		t.Fatalf("uri: %s", u)
	}
}

// A form elicitation is a question: options for an enum field, free text
// for a string, fields the schema does not require optional; the answer
// goes back in the schema's values.
func TestElicitationForm(t *testing.T) {
	for _, c := range []struct {
		reply provider.Reply
		want  string
	}{
		{provider.Reply{Answers: []provider.Answer{{ItemID: "choice", Selected: []string{"Blue"}}, {ItemID: "note", Text: "fast"}}}, "answer: v-blue fast"},
		// The note is not required: it can be left out.
		{provider.Reply{Answers: []provider.Answer{{ItemID: "choice", Selected: []string{"Red"}}}}, "answer: v-red <nil>"},
		{provider.Reply{Declined: true, Message: "nobody"}, "declined: decline"},
	} {
		f := newFixture(t)
		s, err := f.start("ask Pick a color|Red,Blue", "", "")
		if err != nil {
			t.Fatal(err)
		}
		deadline := time.After(30 * time.Second)
		for done := false; !done; {
			select {
			case e := <-s.Events():
				switch e.Kind {
				case provider.EventQuestion:
					q := e.Question
					if len(q.Items) != 2 || q.Items[0].ID != "choice" || len(q.Items[0].Options) != 2 || q.Items[0].Options[1].Label != "Blue" ||
						!strings.HasPrefix(q.Items[0].Text, "Pick a color") || q.Items[1].ID != "note" || !q.Items[1].AllowOther ||
						q.Items[0].Optional || !q.Items[1].Optional {
						t.Fatalf("question: %+v", q)
					}
					if err := s.Answer(context.Background(), q.ID, c.reply); err != nil {
						t.Fatal(err)
					}
				case provider.EventTurnCompleted:
					if e.Text != c.want {
						t.Fatalf("turn: %+v, want %q", e, c.want)
					}
					done = true
				}
			case <-deadline:
				t.Fatal("timed out")
			}
		}
		s.Close()
	}
}

// fakeApp makes a desktop app under $HOME/Applications whose executable,
// run as Node on its CLI script, is fakeacp (anything else fails).
func fakeApp(t *testing.T, a App) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	app := filepath.Join(home, "Applications", a.Bundle)
	script := filepath.Join(app, a.Script)
	os.MkdirAll(filepath.Dir(script), 0o755)
	os.WriteFile(script, nil, 0o644)
	exe := filepath.Join(app, a.Exec)
	os.MkdirAll(filepath.Dir(exe), 0o755)
	os.WriteFile(exe, []byte(fmt.Sprintf("#!/bin/sh\n[ \"$ELECTRON_RUN_AS_NODE\" = 1 ] && [ \"$1\" = %q ] || exit 3\nshift\nexec %q \"$@\"\n", script, fakeBin)), 0o755)
}

// Without the CLI on PATH, the copy inside the agent's desktop app is used.
func TestDesktopAppCLI(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("desktop apps' bundled CLIs are found on macOS")
	}
	a := App{Bundle: "Fake Desktop.app", Exec: "Contents/MacOS/Fake Desktop", Script: "Contents/Resources/lib/cli.js"}
	fakeApp(t, a)
	f := newFixture(t)
	f.p = &Provider{Agent: Agent{Name: "fake", Command: "aide-no-such-agent", Args: []string{"acp"}, Apps: []App{a}}, PathEnv: t.TempDir()}
	if info := f.p.Discover(context.Background()); !info.Available || info.Version != "1.2.3" {
		t.Fatalf("info: %+v", info)
	}
	s, err := f.start("say hello from the app", "", "")
	if err != nil {
		t.Fatal(err)
	}
	if evs, _ := collect(t, s); len(of(evs, provider.EventAgentMessage)) != 1 || of(evs, provider.EventAgentMessage)[0].Text != "hello from the app" {
		t.Fatalf("events: %+v", evs)
	}
}

// A Windows app installs under the user's Programs, and its script sits
// inside the app.asar archive, which only the app's own Node reads.
func TestDesktopAppCLIAsar(t *testing.T) {
	local := t.TempDir()
	t.Setenv("LOCALAPPDATA", local)
	a := App{Bundle: "Fake Harness", Exec: "Fake Harness.exe", Script: "resources/app.asar/dsh/lib/bin.js"}
	app := filepath.Join(local, "Programs", a.Bundle)
	asar := filepath.Join(app, "resources", "app.asar")
	os.MkdirAll(filepath.Dir(asar), 0o755)
	os.WriteFile(asar, nil, 0o644)
	exe := filepath.Join(app, a.Exec)
	os.WriteFile(exe, nil, 0o755) // LookPath on Linux needs the execute bit
	p := &Provider{Agent: Agent{Name: "fake", Command: "aide-no-such-agent", Args: []string{"acp"}, Apps: []App{a}}, PathEnv: t.TempDir()}
	bin, pre, env := p.command()
	want := filepath.Join(app, "resources/app.asar/dsh/lib/bin.js")
	if bin != exe || len(pre) != 1 || pre[0] != want || len(env) != 1 || env[0] != "ELECTRON_RUN_AS_NODE=1" {
		t.Fatalf("command: %q %q %q", bin, pre, env)
	}
}

// DSH Desktop installed in a folder of the user's choosing, which Windows
// records (2026-11-20: installed and in use, and not found in the two
// folders looked in): found where Windows says, with either of its program
// names.
func TestDesktopAppWhereWindowsSays(t *testing.T) {
	t.Setenv("LOCALAPPDATA", t.TempDir())
	t.Setenv("ProgramFiles", t.TempDir())
	app := filepath.Join(t.TempDir(), "D", "Tools", "DSH")
	a := App{Bundle: "Fake Harness", Exec: "Fake Harness.exe", Script: "resources/app.asar/dsh/lib/bin.js",
		Windows: provider.WindowsApp{Names: []string{"Fake Harness"}, Exes: []string{"Fake Harness.exe", "Fake Desktop.exe"}}}
	asar := filepath.Join(app, "resources", "app.asar")
	os.MkdirAll(filepath.Dir(asar), 0o755)
	os.WriteFile(asar, nil, 0o644)
	exe := filepath.Join(app, "Fake Desktop.exe")
	os.WriteFile(exe, nil, 0o755)
	was := windowsAppDirs
	t.Cleanup(func() { windowsAppDirs = was })
	var asked provider.WindowsApp
	windowsAppDirs = func(w provider.WindowsApp) []string {
		asked = w
		return []string{filepath.Join(t.TempDir(), "elsewhere"), app}
	}
	p := &Provider{Agent: Agent{Name: "fake", Command: "aide-no-such-agent", Args: []string{"acp"}, Apps: []App{a}}, PathEnv: t.TempDir()}
	bin, pre, env := p.command()
	if bin != exe || len(pre) != 1 || pre[0] != filepath.Join(app, a.Script) || len(env) != 1 {
		t.Fatalf("command: %q %q %q", bin, pre, env)
	}
	if len(asked.Exes) != 2 || asked.Names[0] != "Fake Harness" {
		t.Fatalf("asked Windows for %+v", asked)
	}
	// Not there, or its script missing: not found.
	windowsAppDirs = func(provider.WindowsApp) []string { return []string{t.TempDir()} }
	if bin, _, _ := p.command(); bin != "" {
		t.Fatalf("found %q in a folder without the app", bin)
	}
}

// The app's code unpacked (resources\app, not app.asar: DeepSeek Harness in
// a folder of the owner's choosing, 2026-11-20), in app.asar.unpacked, or
// moved within it: its CLI's script is found by the same package path, and
// another package's bin.js beside it is not taken for it.
func TestDesktopAppScriptHoweverPacked(t *testing.T) {
	const script = "resources/app.asar/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js"
	write := func(t *testing.T, p string) {
		t.Helper()
		os.MkdirAll(filepath.Dir(p), 0o755)
		os.WriteFile(p, nil, 0o755)
	}
	for _, c := range []struct{ name, at string }{
		{"unpacked", "resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js"},
		{"asar.unpacked", "resources/app.asar.unpacked/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js"},
		{"moved", "resources/app/harness/runtime/node_modules/@deepseek-ai/dsh/lib/bin.js"},
	} {
		t.Run(c.name, func(t *testing.T) {
			app := t.TempDir()
			write(t, filepath.Join(app, "resources/app/dsh/node_modules/@deepseek-ai/cordis/bin.js"))
			want := filepath.Join(app, filepath.FromSlash(c.at))
			write(t, want)
			if got := appScript(app, script); got != want {
				t.Fatalf("got %q, want %q", got, want)
			}
		})
	}
	t.Run("none", func(t *testing.T) {
		app := t.TempDir()
		write(t, filepath.Join(app, "resources/app/dsh/node_modules/@deepseek-ai/cordis/bin.js"))
		if got := appScript(app, script); got != "" {
			t.Fatalf("got %q", got)
		}
	})
	// The app is where Windows says, its CLI not in it (a build that keeps
	// it elsewhere): the agent says the app is there without its CLI, with
	// the app's folder, not that nothing was found.
	t.Run("app without its CLI", func(t *testing.T) {
		t.Setenv("LOCALAPPDATA", t.TempDir())
		t.Setenv("ProgramFiles", t.TempDir())
		app := filepath.Join(t.TempDir(), "DSH")
		write(t, filepath.Join(app, "DeepSeek Harness.exe"))
		was := windowsAppDirs
		t.Cleanup(func() { windowsAppDirs = was })
		windowsAppDirs = func(provider.WindowsApp) []string { return []string{app} }
		var dsh Agent
		for _, a := range Agents {
			if a.Name == "deepseek" {
				dsh = a
			}
		}
		dsh.Command = "aide-no-such-agent"
		p := &Provider{Agent: dsh, PathEnv: t.TempDir()}
		if info := p.Discover(context.Background()); info.Problem != provider.ProblemAppWithoutCLI || info.Detail != "DeepSeek Harness ("+app+")" {
			t.Fatalf("info: %+v", info)
		}
		windowsAppDirs = func(provider.WindowsApp) []string { return nil }
		if info := p.Discover(context.Background()); info.Problem != provider.ProblemNotFound {
			t.Fatalf("no app: %+v", info)
		}
	})
	t.Run("found where Windows says", func(t *testing.T) {
		t.Setenv("LOCALAPPDATA", t.TempDir())
		t.Setenv("ProgramFiles", t.TempDir())
		app := filepath.Join(t.TempDir(), "DSH")
		exe := filepath.Join(app, "DeepSeek Harness.exe")
		write(t, exe)
		bin := filepath.Join(app, "resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js")
		write(t, bin)
		was := windowsAppDirs
		t.Cleanup(func() { windowsAppDirs = was })
		windowsAppDirs = func(provider.WindowsApp) []string { return []string{app} }
		var dsh Agent
		for _, a := range Agents {
			if a.Name == "deepseek" {
				dsh = a
			}
		}
		dsh.Command = "aide-no-such-agent"
		p := &Provider{Agent: dsh, PathEnv: t.TempDir()}
		if got, pre, _ := p.command(); got != exe || len(pre) != 1 || pre[0] != bin {
			t.Fatalf("command: %q %q", got, pre)
		}
	})
}

// A check waits for an ACP server's cold start (工单 #201: 15–20 s on a busy
// machine, where the 20 s bound it had made an answer that came late a
// "no answer"): it allows more than twice that, a start within it answers,
// and one past it says how long it was waited for.
func TestCheckWaitsForAColdStart(t *testing.T) {
	if checkTimeout < 40*time.Second {
		t.Fatalf("a check waits %s: an ACP server's cold start takes up to 20 s", checkTimeout)
	}
	start := filepath.Join(t.TempDir(), "start")
	t.Setenv("FAKE_ACP_START", start)
	t.Setenv("AIDE_ACP_CHECK_TIMEOUT", "2s") // the bound, scaled down
	p := &Provider{Agent: Agent{Name: "fake", Command: "fakeacp"}, Binary: fakeBin}
	os.WriteFile(start, []byte("sleep 1s"), 0o600)
	if info := p.Discover(provider.OnPurpose(context.Background())); !info.Available {
		t.Fatalf("a cold start within the bound: %+v", info)
	}
	os.WriteFile(start, []byte("sleep 5s"), 0o600)
	info := p.Discover(provider.OnPurpose(context.Background()))
	if info.Available || info.Problem != provider.ProblemTimedOut || info.Detail != "no answer to ACP's handshake within 2s" {
		t.Fatalf("one past it: %+v", info)
	}
	os.WriteFile(start, []byte("fail cannot open its database"), 0o600)
	info = p.Discover(context.Background())
	if info.Available || info.Problem != provider.ProblemFailed || !strings.Contains(info.Detail, "cannot open its database") {
		t.Fatalf("one that ends before answering: %+v", info)
	}
}

// 工单 #206: native ACP session/fork copies session history into a new session
// ID and sets ForkNative=true on EventRef; when unadvertised or rejected (e.g.
// subagent trajectory or FAKE_ACP_FORK_FAIL=1), Start falls back cleanly to
// session/new with ForkNative=false.
func TestSessionForkAndFallback(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_FORK=1")
	s1, err := f.start("say turn-one", "", "")
	if err != nil {
		t.Fatal(err)
	}
	evs1, _ := collect(t, s1)
	srcRef := of(evs1, provider.EventRef)[0].Ref
	s1.Close()

	// 1. Native session/fork succeeds.
	sFork, err := f.p.Start(context.Background(), provider.StartSpec{
		WorkDir: f.dir, TempDir: t.TempDir(), ForkRef: srcRef, Prompt: "history", Env: f.env, Gate: f.gate.gate,
	})
	if err != nil {
		t.Fatal(err)
	}
	evsFork, doneFork := collect(t, sFork)
	sFork.Close()
	refFork := of(evsFork, provider.EventRef)[0]
	if !refFork.ForkNative || refFork.Ref == "" || refFork.Ref == srcRef || doneFork.Text != "history: 2 turns" {
		t.Fatalf("native fork: ref=%+v done=%+v", refFork, doneFork)
	}

	// Source session itself was not mutated by the fork's turn.
	sOrig, err := f.start("history", srcRef, "")
	if err != nil {
		t.Fatal(err)
	}
	_, doneOrig := collect(t, sOrig)
	sOrig.Close()
	if doneOrig.Text != "history: 2 turns" {
		t.Fatalf("source session mutated: %+v", doneOrig)
	}

	// 2. Fallback when agent does not advertise sessionCapabilities.fork.
	fNoCap := newFixture(t)
	fNoCap.state = f.state
	fNoCap.env = append(os.Environ(), "FAKE_ACP_STATE="+f.state)
	sNoCap, err := fNoCap.p.Start(context.Background(), provider.StartSpec{
		WorkDir: f.dir, TempDir: t.TempDir(), ForkRef: srcRef, Prompt: "history", Env: fNoCap.env,
	})
	if err != nil {
		t.Fatal(err)
	}
	evsNoCap, doneNoCap := collect(t, sNoCap)
	sNoCap.Close()
	if ref := of(evsNoCap, provider.EventRef)[0]; ref.ForkNative || doneNoCap.Text != "history: 1 turns" {
		t.Fatalf("unadvertised fork fallback: ref=%+v done=%+v", ref, doneNoCap)
	}

	// 3. Fallback when session/fork returns an error (subagent trajectory or FAKE_ACP_FORK_FAIL=1).
	sSub, err := f.start("say spawned subagent task", "", "")
	if err != nil {
		t.Fatal(err)
	}
	evsSub, _ := collect(t, sSub)
	subRef := of(evsSub, provider.EventRef)[0].Ref
	sSub.Close()

	sFallback, err := f.p.Start(context.Background(), provider.StartSpec{
		WorkDir: f.dir, TempDir: t.TempDir(), ForkRef: subRef, Prompt: "history", Env: f.env,
	})
	if err != nil {
		t.Fatal(err)
	}
	evsFb, doneFb := collect(t, sFallback)
	sFallback.Close()
	if ref := of(evsFb, provider.EventRef)[0]; ref.ForkNative || doneFb.Text != "history: 1 turns" {
		t.Fatalf("subagent fork error fallback: ref=%+v done=%+v", ref, doneFb)
	}

	failEnv := append(append([]string{}, f.env...), "FAKE_ACP_FORK_FAIL=1")
	sFailEnv, err := f.p.Start(context.Background(), provider.StartSpec{
		WorkDir: f.dir, TempDir: t.TempDir(), ForkRef: srcRef, Prompt: "history", Env: failEnv,
	})
	if err != nil {
		t.Fatal(err)
	}
	evsFailEnv, doneFailEnv := collect(t, sFailEnv)
	sFailEnv.Close()
	if ref := of(evsFailEnv, provider.EventRef)[0]; ref.ForkNative || doneFailEnv.Text != "history: 1 turns" {
		t.Fatalf("FAKE_ACP_FORK_FAIL fallback: ref=%+v done=%+v", ref, doneFailEnv)
	}
}

// 工单 #208 / #214: turnDone preserves CacheReadTokens, CacheWriteTokens,
// ThinkingTokens, ContextTokens, TtftMs, and StreamingMs.
func TestUsageCacheTimingAndThinking(t *testing.T) {
	f := newFixture(t)
	s, err := f.start("sleep 20ms\nstream hello world\ntokens 200 40 80 15 12", "", "")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	_, done := collect(t, s)
	u := done.Usage
	if u.InputTokens != 295 || u.OutputTokens != 40 || u.CacheReadTokens != 80 || u.CacheWriteTokens != 15 || u.ThinkingTokens != 12 || u.ContextTokens != 295 {
		t.Fatalf("usage tokens: %+v", u)
	}
	if u.TtftMs == 0 || u.StreamingMs == 0 {
		t.Fatalf("expected positive timing metrics, got: %+v", u)
	}
}

// 工单 #287: the window the agent says its context has (usage_update.size; DSH: what the owner set for a model of
// their own) goes with the turn's usage, and stays for a later turn that says none; none said, none given.
func TestUsageContextWindowFromAgent(t *testing.T) {
	f := newFixture(t)
	s, err := f.start("stream hello", "", "")
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	if _, done := collect(t, s); done.Usage.ContextWindow != 0 {
		t.Fatalf("no usage_update: window %d, want 0", done.Usage.ContextWindow)
	}
	s.Send(context.Background(), provider.Input{Text: "context-size 1048576\nstream hello"})
	if _, done := collect(t, s); done.Usage.ContextWindow != 1048576 {
		t.Fatalf("usage_update size 1048576: window %d", done.Usage.ContextWindow)
	}
	s.Send(context.Background(), provider.Input{Text: "stream again"})
	if _, done := collect(t, s); done.Usage.ContextWindow != 1048576 {
		t.Fatalf("a later turn that says none: window %d, want 1048576 kept", done.Usage.ContextWindow)
	}
}

// 工单 #212: Classify recognizes Aide MCP batch tools, extracts apply_edits
// paths (array and JSON-stringified array, resolved against rawInput.cwd) for
// PresetGate workspace checks, and treats apply_edits with verify as ToolShell.
func TestClassifyBatchTools(t *testing.T) {
	ws, _ := filepath.EvalSymlinks(t.TempDir())
	outside, _ := filepath.EvalSymlinks(t.TempDir())
	gate := provider.PresetGate("workspace-write", ws, nil)

	bs := Classify(toolCall{ToolCallID: "c1", Name: "mcp__aide__batch_search", RawInput: json.RawMessage(`{"queries":["foo","bar"]}`)})
	if bs.Kind != provider.ToolSearch || bs.Name != "batch_search" || bs.Summary != "Batch search (2 queries)" {
		t.Fatalf("batch_search: %+v", bs)
	}

	qo := Classify(toolCall{ToolCallID: "c2", Name: "aide/quick_outline", RawInput: json.RawMessage(`{"paths":["a.go","b.go"]}`)})
	if qo.Kind != provider.ToolRead || qo.Name != "quick_outline" || qo.Summary != "Outline 2 files" || len(qo.Paths) != 2 {
		t.Fatalf("quick_outline: %+v", qo)
	}

	aeIn := Classify(toolCall{
		ToolCallID: "c3",
		Name:       "mcp__aide__apply_edits",
		RawInput:   json.RawMessage(fmt.Sprintf(`{"cwd":%q,"edits":[{"path":"sub/a.go"},{"path":"sub/b.go"}]}`, filepath.Join(ws, "pkg"))),
	})
	if aeIn.Kind != provider.ToolEdit || aeIn.Summary != "Apply edits (2 files)" || len(aeIn.Paths) != 2 {
		t.Fatalf("apply_edits in workspace: %+v", aeIn)
	}
	if d := gate(context.Background(), aeIn); !d.Allow {
		t.Fatalf("PresetGate should allow in-workspace apply_edits: %+v", d)
	}

	aeStrEscape := Classify(toolCall{
		ToolCallID: "c4",
		Name:       "apply_edits",
		RawInput:   json.RawMessage(fmt.Sprintf(`{"cwd":%q,"edits":%q}`, ws, fmt.Sprintf(`[{"path":"ok.go"},{"path":%q}]`, filepath.Join(outside, "escape.go")))),
	})
	if d := gate(context.Background(), aeStrEscape); d.Allow {
		t.Fatalf("PresetGate must deny stringified apply_edits escaping workspace: %+v", d)
	}

	aeVerify := Classify(toolCall{
		ToolCallID: "c5",
		Name:       "aide/apply_edits",
		RawInput:   json.RawMessage(`{"edits":[{"path":"a.go"}],"verify":"go test ./..."}`),
	})
	if aeVerify.Kind != provider.ToolShell || aeVerify.Command != "go test ./..." || len(aeVerify.Paths) != 1 {
		t.Fatalf("apply_edits with verify: %+v", aeVerify)
	}
}

// codex-acp 2.16.1 (#821) sends the command Codex runs in an approval's
// and a command's rawInput, its title a shortened form: the gate decides
// on the real command (工单 #292).
func TestCodexACPApprovalCommand(t *testing.T) {
	a := Classify(toolCall{ToolCallID: "call_1", Kind: "execute", Title: "ls -la",
		RawInput: json.RawMessage(`{"command":"/bin/zsh -lc 'ls -la'","cwd":"/work/demo"}`)})
	if a.Kind != provider.ToolShell || a.Command != "/bin/zsh -lc 'ls -la'" || a.Summary != "ls -la" {
		t.Fatalf("action: %+v", a)
	}
}

// A running session changes its model and reasoning effort in place (工单
// #296): through session/set_model from an agent that offers its models
// that way, through the model and thought_level options from one with
// config options; the next turn runs on them in the same conversation. A
// model or effort it does not offer is refused and changes nothing.
func TestSetModelWhileItRuns(t *testing.T) {
	for _, c := range []struct {
		name, effort, runs string
		env                []string
	}{
		{"set_model", "", "config: large", []string{"FAKE_ACP_MODELS=small,large"}},
		{"options", "high", "config: large high", []string{"FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large", "FAKE_ACP_EFFORTS=small=low;large=low|high"}},
	} {
		t.Run(c.name, func(t *testing.T) {
			f := newFixture(t, c.env...)
			s, err := f.start("config", "", "small")
			if err != nil {
				t.Fatal(err)
			}
			if _, done := collect(t, s); !strings.HasPrefix(done.Text, "config: small") {
				t.Fatalf("first turn: %+v", done)
			}
			m := s.(provider.ModelSetter)
			ctx := context.Background()
			if _, err := m.SetModel(ctx, "huge"); err == nil {
				t.Fatal("a model it does not offer was taken")
			}
			efforts, err := m.SetModel(ctx, "large")
			if err != nil || strings.Join(efforts, ",") != map[string]string{"options": "low,high"}[c.name] {
				t.Fatalf("set model: %v %v", efforts, err)
			}
			if c.effort != "" {
				if err := m.SetEffort(ctx, "extreme"); err == nil {
					t.Fatal("an effort it does not offer was taken")
				}
				if err := m.SetEffort(ctx, c.effort); err != nil {
					t.Fatal(err)
				}
			} else if err := m.SetEffort(ctx, "high"); err == nil {
				t.Fatal("an effort from an agent without any was taken")
			}
			s.Send(ctx, provider.Input{Text: "config\nhistory"})
			if _, done := collect(t, s); !strings.Contains(done.Text, c.runs) || !strings.Contains(done.Text, "history: 2 turns") {
				t.Fatalf("next turn: %+v", done)
			}
		})
	}
}
