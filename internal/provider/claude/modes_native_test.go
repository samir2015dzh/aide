package claude

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// TestNativeModeList (工单 #200): Claude Code offers its own modes, auto
// among them, by the ids its CLI takes, then Aide's presets; none chosen is
// still full access.
func TestNativeModeList(t *testing.T) {
	want := []string{"default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions", "read-only", "workspace-write", "danger-full-access"}
	if ids := modeIDs(Modes()); !slices.Equal(ids, want) || DefaultMode != provider.PresetFullAccess {
		t.Fatalf("modes %v, default %s", ids, DefaultMode)
	}
	for _, m := range want {
		if !ValidMode(m) {
			t.Errorf("%s not valid", m)
		}
	}
}

// TestNativeModeArgs: one of its own modes goes to the CLI as
// --permission-mode, bypass only within reach; a preset, or none, skips
// every check, Aide's gate deciding, as before.
func TestNativeModeArgs(t *testing.T) {
	for mode, want := range map[string]string{
		"auto":              "--permission-mode auto --allow-dangerously-skip-permissions",
		"default":           "--permission-mode default --allow-dangerously-skip-permissions",
		"plan":              "--permission-mode plan --allow-dangerously-skip-permissions",
		"bypassPermissions": "--permission-mode bypassPermissions --allow-dangerously-skip-permissions",
		"":                  "--dangerously-skip-permissions",
		"workspace-write":   "--dangerously-skip-permissions",
	} {
		args := Args(provider.StartSpec{Mode: mode})
		if !strings.Contains(strings.Join(args, " "), "stdio "+want+" --settings") {
			t.Errorf("mode %q: %v", mode, args)
		}
		if IsNative(mode) && slices.Contains(args, "--dangerously-skip-permissions") {
			t.Errorf("mode %q skips every check: %v", mode, args)
		}
	}
}

// TestWithinCeiling: a project's preset holds Claude Code's modes by what
// each lets it do unasked.
func TestWithinCeiling(t *testing.T) {
	for _, c := range []struct {
		ceiling string
		within  []string
	}{
		{"", []string{"", "default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions", "read-only", "workspace-write", "danger-full-access"}},
		{"read-only", []string{"default", "plan", "dontAsk", "read-only"}},
		{"workspace-write", []string{"default", "acceptEdits", "plan", "dontAsk", "read-only", "workspace-write"}},
		{"danger-full-access", []string{"", "default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions", "read-only", "workspace-write", "danger-full-access"}},
	} {
		var got []string
		for _, m := range append([]string{""}, modeIDs(Modes())...) {
			if Within(m, c.ceiling) {
				got = append(got, m)
			}
		}
		slices.Sort(got)
		slices.Sort(c.within)
		if !slices.Equal(got, c.within) {
			t.Errorf("within %q: %v, want %v", c.ceiling, got, c.within)
		}
	}
}

// TestNativeModeSession (工单 #200): a session in auto starts Claude Code
// in auto; Aide's hook has no say on a call within the ceiling (Claude
// Code's mode decides it), and refuses one past it; what Claude Code asks
// is asked of the person, and the answer goes back; the mode Claude Code
// says it changed to is the session's; a change of mode while it runs is
// told to Claude Code, a preset as bypass.
func TestNativeModeSession(t *testing.T) {
	scripted(t)
	dir := t.TempDir()
	bin := filepath.Join(dir, "claude")
	out := filepath.Join(dir, "out")
	argsFile := filepath.Join(dir, "args")
	hook := func(id, tool, input string) string {
		return `echo '{"type":"control_request","request_id":"` + id + `","request":{"subtype":"hook_callback","callback_id":"gate","input":{"tool_name":"` + tool + `","tool_input":` + input + `,"tool_use_id":"` + id + `"}}}'` + "\nread r; echo \"$r\" >> " + out + "\n"
	}
	// It takes the message (isReplay): the turn's result is not held back.
	replay := `echo '{"type":"user","message":{"role":"user","content":"hi"},"isReplay":true}'` + "\n"
	script := "#!/bin/sh\necho \"$@\" > " + argsFile + "\nread init\n" +
		`mode=$(echo "$@" | sed -n 's/.*--permission-mode \([a-zA-Z]*\).*/\1/p')` + "\n" +
		`echo '{"type":"system","subtype":"init","session_id":"s1","model":"m","permissionMode":"'$mode'"}'` + "\nread prompt\n" + replay +
		hook("a", "Read", `{"file_path":"`+filepath.Join(dir, "x.txt")+`"}`) +
		hook("b", "Write", `{"file_path":"/elsewhere/x.txt"}`) +
		`echo '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"` + filepath.Join(dir, "ok.txt") + `"},"title":"Claude wants to write ok.txt","decision_reason":"\u001b[1mModify workspace file\u001b[0m"}}'` + "\n" +
		"read r; echo \"$r\" >> " + out + "\n" +
		`echo '{"type":"system","subtype":"status","status":null,"permissionMode":"default"}'` + "\n" +
		`echo '{"type":"result","subtype":"success","result":"ok","usage":{"input_tokens":1,"output_tokens":1}}'` + "\n" +
		"while read r; do echo \"$r\" >> " + out + "; done\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	s, err := (&Provider{Binary: bin}).Start(context.Background(), provider.StartSpec{WorkDir: dir, Prompt: "hi", Mode: "acceptEdits", Ceiling: "workspace-write", Env: os.Environ()})
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	var modes []string
	var calls []*provider.Decision
	var q *provider.Question
wait:
	for {
		select {
		case e := <-s.Events():
			switch e.Kind {
			case provider.EventRef:
				modes = append(modes, e.Mode)
			case provider.EventToolCall:
				calls = append(calls, e.Decision)
			case provider.EventQuestion:
				q = e.Question
				if err := s.Answer(context.Background(), q.ID, provider.Reply{Answers: []provider.Answer{{ItemID: "1", Selected: []string{PermAllow}}}}); err != nil {
					t.Fatal(err)
				}
			case provider.EventTurnCompleted:
				break wait
			}
		case <-time.After(10 * time.Second):
			t.Fatal("timed out")
		}
	}
	if a, _ := os.ReadFile(argsFile); !strings.Contains(string(a), "--permission-mode acceptEdits --allow-dangerously-skip-permissions") || strings.Contains(string(a), "--dangerously-skip-permissions --") {
		t.Fatalf("args: %s", a)
	}
	// init said acceptEdits, as chosen: nothing to change; then default.
	if !slices.Equal(modes, []string{"", "default"}) {
		t.Fatalf("modes reported: %q", modes)
	}
	if len(calls) != 2 || !calls[0].Allow || calls[1].Allow || !strings.Contains(calls[1].Reason, "outside the session workspace") {
		t.Fatalf("decisions: %+v", calls)
	}
	if q == nil || q.Items[0].Text != "Claude wants to write ok.txt\nModify workspace file" || q.Items[0].Options[0].Label != PermAllow {
		t.Fatalf("question: %+v", q)
	}
	// Now in a preset: Claude Code is told to bypass, Aide's gate deciding.
	if err := s.(provider.ModeSetter).SetMode(context.Background(), "read-only"); err != nil {
		t.Fatal(err)
	}
	// Another preset: nothing to tell it.
	if err := s.(provider.ModeSetter).SetMode(context.Background(), "danger-full-access"); err != nil {
		t.Fatal(err)
	}
	if err := s.(provider.ModeSetter).SetMode(context.Background(), "plan"); err != nil {
		t.Fatal(err)
	}
	var lines []string
	for deadline := time.Now().Add(5 * time.Second); time.Now().Before(deadline); time.Sleep(50 * time.Millisecond) {
		b, _ := os.ReadFile(out)
		if lines = strings.Split(strings.TrimSpace(string(b)), "\n"); len(lines) >= 5 {
			break
		}
	}
	if len(lines) != 5 {
		t.Fatalf("written: %q", lines)
	}
	if !strings.Contains(lines[0], `"response":{}`) {
		t.Errorf("hook within the ceiling took a side: %s", lines[0])
	}
	if !strings.Contains(lines[1], `"permissionDecision":"deny"`) {
		t.Errorf("hook past the ceiling: %s", lines[1])
	}
	if !strings.Contains(lines[2], `"behavior":"allow"`) || !strings.Contains(lines[2], `"request_id":"p1"`) || !strings.Contains(lines[2], `"file_path":"`+filepath.Join(dir, "ok.txt")+`"`) {
		t.Errorf("answer: %s", lines[2])
	}
	if !strings.Contains(lines[3], `"subtype":"set_permission_mode"`) || !strings.Contains(lines[3], `"mode":"bypassPermissions"`) {
		t.Errorf("to a preset: %s", lines[3])
	}
	if !strings.Contains(lines[4], `"mode":"plan"`) {
		t.Errorf("to plan: %s", lines[4])
	}
}

// TestPermissionDenied: Deny, or text typed instead, refuses the call,
// the text telling Claude what to do instead; a question left unanswered
// (declined) refuses it too.
func TestPermissionDenied(t *testing.T) {
	scripted(t)
	for _, c := range []struct {
		reply provider.Reply
		want  string
	}{
		{provider.Reply{Answers: []provider.Answer{{ItemID: "1", Selected: []string{PermDeny}}}}, `"message":"The person did not allow this."`},
		{provider.Reply{Answers: []provider.Answer{{ItemID: "1", Text: "use git clean instead"}}}, `"message":"use git clean instead"`},
		{provider.Reply{Declined: true, Message: "nobody answered"}, `"message":"nobody answered"`},
	} {
		dir := t.TempDir()
		bin, out := filepath.Join(dir, "claude"), filepath.Join(dir, "out")
		script := "#!/bin/sh\nread init\nread prompt\n" +
			`echo '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"1. do it"}}}'` + "\n" +
			"read r; echo \"$r\" >> " + out + "\n" +
			`echo '{"type":"result","subtype":"success","result":"ok","usage":{"input_tokens":1,"output_tokens":1}}'` + "\nsleep 1\n"
		if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
		s, err := (&Provider{Binary: bin}).Start(context.Background(), provider.StartSpec{WorkDir: dir, Prompt: "hi", Mode: "plan", Env: os.Environ()})
		if err != nil {
			t.Fatal(err)
		}
	wait:
		for {
			select {
			case e := <-s.Events():
				if e.Kind == provider.EventQuestion {
					if e.Question.Items[0].Header != "Plan" || !strings.Contains(e.Question.Items[0].Text, "1. do it") {
						t.Errorf("plan question: %+v", e.Question.Items[0])
					}
					s.Answer(context.Background(), e.Question.ID, c.reply)
				}
				if e.Kind == provider.EventTurnCompleted {
					break wait
				}
			case <-time.After(10 * time.Second):
				t.Fatal("timed out")
			}
		}
		s.Close()
		b, _ := os.ReadFile(out)
		if !strings.Contains(string(b), `"behavior":"deny"`) || !strings.Contains(string(b), c.want) {
			t.Errorf("reply %+v: %s", c.reply, b)
		}
	}
}

func TestNativeModeCanUseToolGateAndSetModeControlResponse(t *testing.T) {
	scripted(t)
	if act := Classify("PowerShell", []byte(`{"command":"Get-Process"}`)); act.Kind != provider.ToolShell {
		t.Fatalf("PowerShell classified as %q, want shell", act.Kind)
	}
	if act := Classify("pwsh", []byte(`{"command":"ls"}`)); act.Kind != provider.ToolShell {
		t.Fatalf("pwsh classified as %q, want shell", act.Kind)
	}

	dir := t.TempDir()
	bin, out := filepath.Join(dir, "claude"), filepath.Join(dir, "out")
	// 1. In acceptEdits with Ceiling=workspace-write, can_use_tool for Bash must be
	//    denied immediately by s.gate without asking the owner.
	// 2. Then a Write in workspace asks the owner; while waiting, owner switches to
	//    read-only and answers PermAllow -> answerPermission re-checks s.gate and denies.
	// 3. Switching from read-only to plan waits for control_response; error keeps read-only,
	//    while success switches to plan.
	script := "#!/bin/sh\nread init\nread prompt\n" +
		`echo '{"type":"control_request","request_id":"p-bash","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"id"}}}'` + "\n" +
		"read r1; echo \"$r1\" >> " + out + "\n" +
		`echo '{"type":"control_request","request_id":"p-write","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"` + filepath.Join(dir, "a.txt") + `"}}}'` + "\n" +
		"read r2; echo \"$r2\" >> " + out + "\n" +
		"read r3; echo \"$r3\" >> " + out + "\n" +
		`req3=$(printf '%s' "$r3" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')` + "\n" +
		"read r4; echo \"$r4\" >> " + out + "\n" +
		`req4=$(printf '%s' "$r4" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')` + "\n" +
		`echo '{"type":"control_response","response":{"subtype":"error","request_id":"'$req4'","error":"unsupported"}}'` + "\n" +
		"read r5; echo \"$r5\" >> " + out + "\n" +
		`req5=$(printf '%s' "$r5" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')` + "\n" +
		`echo '{"type":"control_response","response":{"subtype":"success","request_id":"'$req5'","response":{}}}'` + "\n" +
		`echo '{"type":"result","subtype":"success","result":"ok","usage":{"input_tokens":1,"output_tokens":1}}'` + "\nsleep 1\n"
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	sess, err := (&Provider{Binary: bin}).Start(context.Background(), provider.StartSpec{WorkDir: dir, Prompt: "hi", Mode: "acceptEdits", Ceiling: "workspace-write", Env: os.Environ()})
	if err != nil {
		t.Fatal(err)
	}
	defer sess.Close()
	cs := sess.(*session)

	var q *provider.Question
	select {
	case e := <-sess.Events():
		if e.Kind != provider.EventQuestion {
			t.Fatalf("expected EventQuestion for in-workspace Write (after Bash auto-denied), got %+v", e)
		}
		q = e.Question
	case <-time.After(10 * time.Second):
		t.Fatal("timed out waiting for Write question")
	}
	// Tighten mode to read-only before answering Allow -> must still deny on the wire!
	if err := sess.(provider.ModeSetter).SetMode(context.Background(), "read-only"); err != nil {
		t.Fatal(err)
	}
	if err := sess.Answer(context.Background(), q.ID, provider.Reply{Answers: []provider.Answer{{ItemID: "1", Selected: []string{PermAllow}}}}); err != nil {
		t.Fatal(err)
	}
	// Switch from read-only to plan; fake script returns error on first attempt.
	if err := sess.(provider.ModeSetter).SetMode(context.Background(), "plan"); err != nil {
		t.Fatal(err)
	}
	// Wait for error response to clear pendingModeID while keeping mode=="read-only".
	for deadline := time.Now().Add(5 * time.Second); time.Now().Before(deadline); time.Sleep(20 * time.Millisecond) {
		cs.mu.Lock()
		pending := cs.pendingModeID
		cs.mu.Unlock()
		if pending == "" {
			break
		}
	}
	if got := cs.mode.Load().(string); got != "read-only" {
		t.Fatalf("rejected set_permission_mode must keep read-only, got %q", got)
	}
	// Retry switch to plan -> fake script returns success -> mode becomes plan.
	if err := sess.(provider.ModeSetter).SetMode(context.Background(), "plan"); err != nil {
		t.Fatal(err)
	}
	for {
		select {
		case e := <-sess.Events():
			if e.Kind == provider.EventTurnCompleted {
				if got := cs.mode.Load().(string); got != "plan" {
					t.Fatalf("confirmed set_permission_mode should update mode to plan, got %q", got)
				}
				b, _ := os.ReadFile(out)
				text := string(b)
				if !strings.Contains(text, `"request_id":"p-bash"`) || !strings.Contains(text, `"behavior":"deny"`) {
					t.Fatalf("expected p-bash deny: %s", text)
				}
				if !strings.Contains(text, `"request_id":"p-write"`) || strings.Contains(text, `"behavior":"allow"`) {
					t.Fatalf("expected p-write re-checked and denied after read-only: %s", text)
				}
				return
			}
		case <-time.After(10 * time.Second):
			t.Fatal("timed out waiting for turn completion")
		}
	}
}
