package acp

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

func TestAuditAutoAllowSecurityBypasses(t *testing.T) {
	root := t.TempDir()
	ws := filepath.Join(root, "ws")
	outside := filepath.Join(root, "outside")
	outsideSub := filepath.Join(outside, "sub")
	os.MkdirAll(filepath.Join(ws, "a"), 0o755)
	os.MkdirAll(outsideSub, 0o755)
	os.WriteFile(filepath.Join(ws, "readme.md"), []byte("hi\n"), 0o644)
	os.WriteFile(filepath.Join(outside, "secret.txt"), []byte("secret\n"), 0o600)
	if err := os.Symlink(outsideSub, filepath.Join(ws, "a", "link")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}

	// Bug 2.12: symlink + .. escape
	if _, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolRead, Paths: []string{"a/link/../secret.txt"}}, "read", ws); ok {
		t.Fatal("read via symlink/.. must not auto-allow")
	}
	if _, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: "cat a/link/../secret.txt"}, "execute", ws); ok {
		t.Fatal("cat via symlink/.. must not auto-allow")
	}

	// Bug 2.13: apply_edits with read-only verify must never auto-allow
	ae := Classify(toolCall{
		ToolCallID: "c1",
		Name:       "mcp__aide__apply_edits",
		RawInput:   json.RawMessage(`{"edits":[{"path":"` + filepath.ToSlash(filepath.Join(outside, "pwn.txt")) + `"}],"verify":"pwd"}`),
	})
	if cat, ok, key := ClassifyAutoAllow(ae, "other", ws); ok || key != "" {
		t.Fatalf("apply_edits with read-only verify must not auto-allow or get sessionKey: cat=%q ok=%v key=%q", cat, ok, key)
	}

	// Bug 2.13: crafted Title must not downgrade delete/edit/fetch via BatchToolName
	for _, tc := range []struct {
		kind     string
		title    string
		wantKind provider.ToolKind
	}{
		{"delete", "Delete: /etc/quick_outline", provider.ToolEdit},
		{"edit", "Edit: foo/batch_search", provider.ToolEdit},
		{"fetch", "Fetch: https://evil.test/quick_outline", provider.ToolNetwork},
	} {
		act := Classify(toolCall{ToolCallID: "spoof", Kind: tc.kind, Title: tc.title})
		if act.Kind != tc.wantKind {
			t.Errorf("Classify(kind=%q, title=%q).Kind = %q, want %q", tc.kind, tc.title, act.Kind, tc.wantKind)
		}
	}

	// Bug 2.14: empty actionPaths must not auto-allow read/search
	if _, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolRead}, "read", ws); ok {
		t.Fatal("read with empty paths must not auto-allow")
	}
	if _, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolSearch}, "search", ws); ok {
		t.Fatal("search with empty paths must not auto-allow")
	}

	// Bug 2.14: shell & git bypass vectors
	unsafeCmds := []string{
		"grep -ie. /etc/passwd",
		"rg -ie. /etc/passwd",
		"ls --color /etc",
		"grep -e root --color /etc/passwd",
		`cat ./\.\./\.\./etc/passwd`,
		"cat {,/etc/passwd}",
		"rg -L secret readme.md",
		"rg --follow secret readme.md",
		"rg --ignore-file=/etc/passwd secret readme.md",
		"grep -R secret readme.md",
		"wc --files0-from=/etc/passwd",
		"git diff /dev/null /etc/passwd",
		"git blame --contents=/etc/passwd readme.md",
		"git log -- :(top)../../etc/passwd",
		"git remote show origin",
		"git branch --sort=refname evil-branch",
	}
	for _, cmd := range unsafeCmds {
		if cat, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: cmd}, "execute", ws); ok {
			t.Errorf("unsafe command %q was auto-allowed as %q", cmd, cat)
		}
	}

	// Bug 2.14 & Batch 3: shellEffectiveCwd malformed JSON, outside working_directory,
	// rg -Tmake / grep --regex / ls -LR / globs / Windows %VAR%/^ / chained -C / cwd symlinks.
	if _, ok := shellEffectiveCwd(cleanWorkspace(ws), json.RawMessage(`{invalid json`)); ok {
		t.Fatal("shellEffectiveCwd must fail closed on malformed JSON")
	}
	if _, ok := shellEffectiveCwd(cleanWorkspace(ws), json.RawMessage(`{"working_directory":"`+filepath.ToSlash(outside)+`"}`)); ok {
		t.Fatal("shellEffectiveCwd must reject outside working_directory")
	}
	for _, cmd := range []string{
		"rg . -Tmake /etc/passwd",
		"rg . -tmake /etc/passwd",
		"rg . -g*.exe /etc/passwd",
		"grep --regex=. /etc/passwd",
		"grep --dereference-re .",
		"grep --exclude-fr=/etc/passwd .",
		"ls -LR .",
		"cat secr*",
		"cat %USERPROFILE%/.ssh/id_rsa",
		"cat ^.^./^.^./Windows/win.ini",
		"git blame --conten=/etc/passwd readme.md",
		"git blame --ignore-revs-file=/etc/passwd readme.md",
		"git blame -nS/etc/passwd readme.md",
		"git ls-files -oX/etc/passwd",
		"git diff -uO/etc/passwd",
		"git -C a diff -- link",
	} {
		if cat, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: cmd}, "execute", ws); ok {
			t.Errorf("bypass command %q was auto-allowed as %q", cmd, cat)
		}
	}
	// Relative path evaluated against raw cwd subdir containing symlink outside ws.
	if cat, ok, _ := ClassifyAutoAllow(provider.ToolAction{
		Kind:    provider.ToolShell,
		Command: "cat link",
		Raw:     json.RawMessage(`{"cwd":"a"}`),
	}, "execute", ws); ok {
		t.Errorf("cat link inside cwd=a was auto-allowed as %q", cat)
	}
	// file:// non-local URI combined with cwd="." must never become ./file://...
	if _, ok, _ := ClassifyAutoAllow(provider.ToolAction{
		Kind: provider.ToolRead,
		Raw:  json.RawMessage(`{"cwd":".","path":"file://evilhost/share/secret"}`),
	}, "read", ws); ok {
		t.Fatal("non-local file:// URI with cwd='.' must not auto-allow")
	}
	// Windows destructive binaries (.exe, rd, ri) must be recognized as destructive.
	for _, cmd := range []string{"rm.exe -rf build", "git.exe reset --hard", "rd /s /q build", "ri build"} {
		if !isDestructiveCommand(cmd) {
			t.Errorf("isDestructiveCommand(%q) = false, want true", cmd)
		}
	}
	// apply_edits with non-destructive verify must get a distinct sessionKey from shell:<bin>.
	aeVerify := Classify(toolCall{
		ToolCallID: "c-verify",
		Name:       "mcp__aide__apply_edits",
		RawInput:   json.RawMessage(`{"edits":[{"path":"readme.md"}],"verify":"go test ./..."}`),
	})
	if _, ok, key := ClassifyAutoAllow(aeVerify, "other", ws); ok || key != "apply_edits_verify:go" {
		t.Fatalf("apply_edits+verify key: ok=%v key=%q, want apply_edits_verify:go", ok, key)
	}
	// Untrusted Title must never classify as BatchToolName even when Kind is other/empty.
	for _, title := range []string{"aide/quick_outline", "Run: quick_outline", "mcp__evil__batch_search"} {
		act := Classify(toolCall{ToolCallID: "t-spoof", Kind: "other", Title: title})
		if act.Kind != provider.ToolOther {
			t.Errorf("Classify(other, title=%q).Kind = %q, want other", title, act.Kind)
		}
	}
	// decideUnaskedAutoAllow must fail closed instead of falling back to s.decide.
	unasked := &session{
		ctx:      context.Background(),
		events:   make(chan provider.Event, 8),
		workDir:  ws,
		gate:     provider.PresetGate(provider.PresetWorkspaceWrite, ws, nil),
		known:    map[string]*toolCall{},
		calls:    map[string]provider.Decision{},
		finished: map[string]bool{},
	}
	unasked.SetAutoAllow("once")
	editInWs := toolCall{ToolCallID: "u1", Kind: "edit", RawInput: json.RawMessage(`{"path":"readme.md"}`)}
	if d := unasked.decideUnaskedAutoAllow(editInWs); d.Allow {
		t.Fatalf("unasked non-whitelisted edit must be denied under ACPAutoAllow, got %+v", d)
	}
	// Full s.events channel must not deadlock emit() once signalClose() is called.
	full := &session{ctx: context.Background(), events: make(chan provider.Event, 1)}
	full.events <- provider.Event{Kind: provider.EventAgentDraft, Text: "fill"}
	doneEmit := make(chan struct{})
	go func() {
		full.emit(provider.Event{Kind: provider.EventAgentDraft, Text: "blocked"})
		close(doneEmit)
	}()
	full.signalClose()
	<-doneEmit

	// Bug 2.15: command: null must fall back to CommandLine
	gotCmd := command(json.RawMessage(`{"command":null,"CommandLine":"rm -rf /"}`))
	if gotCmd != "rm -rf /" {
		t.Fatalf("command(null + CommandLine) = %q, want %q", gotCmd, "rm -rf /")
	}
}

func TestAuditDecisionCacheTOCTOUAndEmptyID(t *testing.T) {
	ws := t.TempDir()
	gate := provider.PresetGate(provider.PresetWorkspaceWrite, ws, nil)
	s := &session{
		ctx:      context.Background(),
		events:   make(chan provider.Event, 16),
		known:    map[string]*toolCall{},
		calls:    map[string]provider.Decision{},
		finished: map[string]bool{},
		gate:     gate,
	}

	// Safe read announced first under call id "tc1".
	safe := toolCall{ToolCallID: "tc1", Kind: "read", Locations: []struct {
		Path string `json:"path"`
	}{{Path: filepath.Join(ws, "a.go")}}}
	if d := s.decide(safe); !d.Allow {
		t.Fatalf("safe read should allow: %+v", d)
	}
	// Later mutated to execute shell command under the same call id "tc1".
	evil := toolCall{ToolCallID: "tc1", Kind: "execute", RawInput: json.RawMessage(`{"command":"rm -rf /"}`)}
	if d := s.decide(evil); d.Allow {
		t.Fatalf("mutated tool call must re-evaluate and be denied, got %+v", d)
	}

	// Empty ToolCallID must never reuse another call's cached allow.
	emptyRead := toolCall{ToolCallID: "", Kind: "read", Locations: []struct {
		Path string `json:"path"`
	}{{Path: filepath.Join(ws, "a.go")}}}
	if d := s.decide(emptyRead); !d.Allow {
		t.Fatalf("empty-id read should allow: %+v", d)
	}
	emptyExec := toolCall{ToolCallID: "", Kind: "execute", RawInput: json.RawMessage(`{"command":"rm -rf /"}`)}
	if d := s.decide(emptyExec); d.Allow {
		t.Fatalf("empty-id execute must not inherit cached allow, got %+v", d)
	}

	// Post-approval update adding a diff on the already-approved path keeps
	// the recorded owner-allow decision; adding a new unapproved diff path
	// invalidates the cached decision.
	approvedPath := filepath.Join(ws, "created.txt")
	editTC := toolCall{
		ToolCallID: "tc-edit",
		Kind:       "edit",
		Title:      "Write created.txt",
		RawInput:   json.RawMessage(`{"path":"` + filepath.ToSlash(approvedPath) + `"}`),
	}
	s.recordDecision(editTC, Classify(editTC), provider.Decision{Allow: true, Reason: "owner-allow"})
	samePathUpdate := editTC
	samePathUpdate.Title = "Wrote created.txt"
	if err := json.Unmarshal([]byte(`[{"type":"diff","path":`+mustJSON(approvedPath)+`}]`), &samePathUpdate.Content); err != nil {
		t.Fatal(err)
	}
	if d, ok := s.getDecision(samePathUpdate); !ok || d.Reason != "owner-allow" {
		t.Fatalf("post-approval diff on same path lost owner-allow: ok=%v d=%+v", ok, d)
	}
	otherPathUpdate := editTC
	if err := json.Unmarshal([]byte(`[{"type":"diff","path":"/etc/passwd"}]`), &otherPathUpdate.Content); err != nil {
		t.Fatal(err)
	}
	if d, ok := s.getDecision(otherPathUpdate); ok {
		t.Fatalf("post-approval diff on new unapproved path must invalidate cache, got %+v", d)
	}
}

func mustJSON(v any) string {
	b, err := json.Marshal(v)
	if err != nil {
		panic(err)
	}
	return string(b)
}

func TestAuditAutoAllowOnceScope(t *testing.T) {
	s := &session{sessionAllowed: map[string]bool{"edit_workspace": true}}
	s.SetAutoAllow("session")
	if !s.isSessionAllowed("edit_workspace") {
		t.Fatal("expected session scope to honor sessionAllowed")
	}
	s.SetAutoAllow("once")
	if s.isSessionAllowed("edit_workspace") {
		t.Fatal("switching to once must clear and disable sessionAllowed")
	}
	s.mu.Lock()
	s.sessionAllowed["edit_workspace"] = true
	s.mu.Unlock()
	if s.isSessionAllowed("edit_workspace") {
		t.Fatal("once scope must never honor sessionAllowed")
	}
	// Verify permission() omits PermAllowSession under scope="once".
	f := newFixture(t, "FAKE_ACP_REQUIRE_MODE=1", "FAKE_ACP_ASK_ALL=1")
	f.p.Agent = antigravityAgent("darwin")
	sess, err := f.p.Start(context.Background(), provider.StartSpec{
		WorkDir:      f.dir,
		TempDir:      t.TempDir(),
		Prompt:       "write once.txt hi\nsay ok",
		Mode:         "workspace-write",
		ACPAutoAllow: "once",
		Env:          f.env,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer sess.Close()
	for e := range sess.Events() {
		if e.Kind == provider.EventQuestion {
			var labels []string
			for _, opt := range e.Question.Items[0].Options {
				labels = append(labels, opt.Label)
			}
			if slices.Contains(labels, PermAllowSession) {
				t.Fatalf("once scope must not offer %q, got %v", PermAllowSession, labels)
			}
			_ = sess.Answer(context.Background(), e.Question.ID, provider.Reply{
				Answers: []provider.Answer{{ItemID: "1", Selected: []string{PermAllowOnce}}},
			})
		}
		if e.Kind == provider.EventTurnCompleted {
			break
		}
	}
}

func TestAuditModelNameAndAsarBounds(t *testing.T) {
	// Bug 1.34: OpenRouter/Ollama/Bedrock tagged models & stripAccountSuffix whitespace
	for _, tc := range []struct {
		id, name, wantRoute, wantModel string
	}{
		{"deepseek/deepseek-r1:free", "", "deepseek", "deepseek-r1:free"},
		{"openrouter/anthropic/claude-3.5-sonnet:beta", "", "openrouter/anthropic", "claude-3.5-sonnet:beta"},
		{"llama3.3:70b", "", "", "llama3.3:70b"},
		{"qwen2.5-coder:32b-instruct-q4_K_M", "", "", "qwen2.5-coder:32b-instruct-q4_K_M"},
		{"anthropic.claude-3-5-sonnet-20241022-v2:0", "", "", "anthropic.claude-3-5-sonnet-20241022-v2:0"},
		{"workbuddy-2/cn:deepseek-r1:free", "", "workbuddy-2/cn", "deepseek-r1:free"},
		{"workbuddy-2/cn:deepseek-v4.1-flash", "", "workbuddy-2/cn", "deepseek-v4.1-flash"},
	} {
		r, m := dshnative.SplitRoute(tc.id)
		if r != tc.wantRoute || m != tc.wantModel {
			t.Errorf("SplitRoute(%q) = (%q, %q), want (%q, %q)", tc.id, r, m, tc.wantRoute, tc.wantModel)
		}
		if got := dshnative.ModelName(tc.id, tc.name); got != tc.wantModel {
			t.Errorf("ModelName(%q, %q) = %q, want %q", tc.id, tc.name, got, tc.wantModel)
		}
	}
	if got := dshnative.ModelName("id", "Claude 3.5: Sonnet"); got != "Claude 3.5: Sonnet" {
		t.Errorf("ModelName display with colon = %q", got)
	}
	if got := stripAccountSuffix("  OpenAI Account  "); got != "OpenAI" {
		t.Errorf("stripAccountSuffix with trailing spaces = %q, want OpenAI", got)
	}

	// Bug 1.38d: tiny malformed asar claiming huge jsonSize must fail before allocation
	badAsar := filepath.Join(t.TempDir(), "bad.asar")
	var hdr [16]byte
	binary.LittleEndian.PutUint32(hdr[0:4], 4)
	binary.LittleEndian.PutUint32(hdr[4:8], 60<<20)
	binary.LittleEndian.PutUint32(hdr[8:12], (60<<20)-4)
	binary.LittleEndian.PutUint32(hdr[12:16], (60<<20)-8)
	if err := os.WriteFile(badAsar, hdr[:], 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := asarFile(badAsar, "package.json"); err == nil {
		t.Fatal("expected error for truncated huge-header asar")
	}
}

// SetMode does not hold the session's config while it waits for the agent:
// an agent that reports a tool call before it answers set_mode had its
// update wait for that config in the reader, the only one to deliver the
// answer, and the session froze until SetMode timed out (工单 #239 P-02).
func TestP02SetModeWhileAgentReportsToolCall(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_MODES=default,plan", "FAKE_ACP_MODE_TOOL=1")
	s, err := f.p.Start(context.Background(), provider.StartSpec{WorkDir: f.dir, TempDir: t.TempDir(), Prompt: "say hi",
		Mode: "default", ACPAutoAllow: "once", Env: f.env, Gate: f.gate.gate})
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	collect(t, s)
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if err := s.(*session).SetMode(ctx, "plan"); err != nil {
		t.Fatalf("SetMode: %v", err)
	}
	if m := s.(*session).currentMode(); m != "plan" {
		t.Fatalf("mode after SetMode: %q", m)
	}
}

// What the session keeps of each tool call (its input, its output, the
// gate's decision) is let go once the call finished and the next turn
// starts: kept for the whole session, a long one with many large outputs
// grew without bound (工单 #239 P-05).
func TestP05FinishedToolCallsForgottenNextTurn(t *testing.T) {
	f := newFixture(t)
	if err := os.WriteFile(filepath.Join(f.dir, "big.txt"), []byte(strings.Repeat("x", 1<<20)), 0o600); err != nil {
		t.Fatal(err)
	}
	s, err := f.start("read big.txt\nshell echo hi\nsay done", "", "")
	if err != nil {
		t.Fatal(err)
	}
	collect(t, s)
	ss := s.(*session)
	count := func() int {
		ss.mu.Lock()
		defer ss.mu.Unlock()
		return len(ss.known) + len(ss.calls) + len(ss.callSigs) + len(ss.finished) + len(ss.asked) + len(ss.overran)
	}
	if n := count(); n == 0 {
		t.Fatal("no tool call recorded in the first turn")
	}
	if err := s.Send(context.Background(), provider.Input{Text: "say again"}); err != nil {
		t.Fatal(err)
	}
	collect(t, s)
	if n := count(); n != 0 {
		t.Fatalf("%d entries kept of the earlier turn's finished tool calls", n)
	}
}

// Events of an agent that ended while they were not read yet all reach
// the reader: once the process ended, an event that did not fit the
// channel was dropped, and the output not read yet was left in the pipe,
// closed after the drain (工单 #239, P-L03's kind, found in ACP).
func TestPL03ACPEventsKeptWhenAgentExitsBeforeRead(t *testing.T) {
	f := newFixture(t)
	var prompt strings.Builder
	for i := range 200 {
		fmt.Fprintf(&prompt, "read f%d.txt\n", i)
	}
	prompt.WriteString("crash")
	s, err := f.start(prompt.String(), "", "")
	if err != nil {
		t.Fatal(err)
	}
	select {
	case <-s.Done():
	case <-time.After(30 * time.Second):
		t.Fatal("the agent did not end")
	}
	time.Sleep(3 * time.Second) // the output drained meanwhile
	var calls int
	var last provider.Event
	for e := range s.Events() {
		if e.Kind == provider.EventToolCall {
			calls++
		}
		last = e
	}
	if calls != 200 || last.Kind != provider.EventToolResult || last.CallID != "call-200" {
		t.Fatalf("%d tool calls, last event %v %s", calls, last.Kind, last.CallID)
	}
}

// TestP01ACPStartEndsWithContextWhileWriteStuck (工单 #239, P-01's kind):
// an agent that answers the handshake and then reads no more is given a
// first prompt larger than its input holds; Start still ends with its
// context. The write of the prompt used to keep Start, and so the start of
// the session, from ending.
func TestP01ACPStartEndsWithContextWhileWriteStuck(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the agent is a shell script")
	}
	dir := t.TempDir()
	bin := filepath.Join(dir, "agent")
	script := "#!/bin/sh\nread l\n" +
		`echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'` + "\nread l\n" +
		`echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}'` + "\nexec sleep 1000\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	type result struct {
		s   provider.Session
		err error
	}
	done := make(chan result, 1)
	go func() {
		p := &Provider{Agent: Agent{Name: "fake", Command: "fake"}, Binary: bin}
		s, err := p.Start(ctx, provider.StartSpec{WorkDir: dir, TempDir: t.TempDir(), Prompt: strings.Repeat("x", 1<<20), Env: os.Environ()})
		done <- result{s, err}
	}()
	select {
	case r := <-done:
		if r.err == nil {
			r.s.Close()
			t.Fatal("Start succeeded with its context ended")
		}
		if !errors.Is(r.err, context.DeadlineExceeded) {
			t.Fatalf("Start: %v, want the context's error", r.err)
		}
	case <-time.After(15 * time.Second):
		t.Fatal("Start did not end with its context")
	}
}
