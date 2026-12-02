package acp

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

func TestClassifyAutoAllowWhitelistAndGuards(t *testing.T) {
	ws, _ := filepath.EvalSymlinks(t.TempDir())
	outside, _ := filepath.EvalSymlinks(t.TempDir())
	os.WriteFile(filepath.Join(ws, "readme.md"), []byte("hello\n"), 0o644)

	// 1. read_workspace & search_workspace
	cat, ok, key := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolRead, Paths: []string{"readme.md"}}, "read", ws)
	if !ok || cat != "read_workspace" || key != "read_workspace" {
		t.Fatalf("read inside: %q %v %q", cat, ok, key)
	}
	if _, ok, key := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolRead, Paths: []string{filepath.Join(outside, "secret.txt")}}, "read", ws); ok || key != "" {
		t.Fatalf("read outside must not auto-allow or get session key: ok=%v key=%q", ok, key)
	}
	cat, ok, _ = ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolSearch, Paths: []string{"sub"}}, "search", ws)
	if !ok || cat != "search_workspace" {
		t.Fatalf("search inside: %q %v", cat, ok)
	}
	if _, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolSearch, Raw: json.RawMessage(`{"path":"../outside"}`)}, "search", ws); ok {
		t.Fatal("search escaping workspace must not auto-allow")
	}

	// Symlink escape check.
	if err := os.Symlink(outside, filepath.Join(ws, "escape-link")); err == nil {
		if _, ok, key := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolRead, Paths: []string{"escape-link/secret.txt"}}, "read", ws); ok || key != "" {
			t.Fatalf("read via symlink escape: ok=%v key=%q", ok, key)
		}
		if !isDestructive(provider.ToolAction{Kind: provider.ToolEdit, Paths: []string{"escape-link/out.txt"}}, "edit", ws) {
			t.Fatal("edit via symlink escape must be destructive")
		}
	}

	// 2. git_readonly safe vs unsafe commands.
	safeGit := []string{
		"git status",
		"git status -sb",
		"git diff HEAD~1 -- readme.md",
		"git log -n 5 --oneline",
		"git show HEAD",
		"git branch",
		"git branch -a",
		"git branch --list 'feat/*'",
		"git rev-parse HEAD",
		"git ls-files",
		"git blame readme.md",
		"git shortlog -sn",
		"git describe --tags",
		"git tag -l",
		"git tag --list",
		"git remote -v",
		"git remote show -n origin",
		"git remote get-url origin",
	}
	for _, cmd := range safeGit {
		cat, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: cmd}, "execute", ws)
		if !ok || cat != "git_readonly" {
			t.Errorf("expected git_readonly for %q, got cat=%q ok=%v", cmd, cat, ok)
		}
	}

	unsafeGit := []string{
		"git status && rm -rf .",
		"git status; whoami",
		"git log | cat",
		"git diff > out.patch",
		"git show $(whoami)",
		"git show `whoami`",
		"git status\nrm -rf .",
		"git -c core.pager=evil log",
		"git --config-env=core.sshCommand=EVIL status",
		"git --exec-path=/tmp status",
		"git --git-dir=/etc status",
		"git --work-tree=/etc status",
		"git diff --output=/tmp/x",
		"git diff --ext-diff",
		"git diff --no-index readme.md /etc/hosts",
		"git diff /dev/null /etc/passwd",
		"git blame --contents=/etc/passwd readme.md",
		"git log -- :(top)../../etc/passwd",
		"git branch new-branch",
		"git branch --sort=refname new-branch",
		"git branch -D main",
		"git branch -m old new",
		"git tag v1.0.0",
		"git remote show origin",
		"git remote show -n https://example.com",
		"git remote add evil https://example.com",
		"git commit -m test",
		"git reset --hard",
		"git clean -fd",
		"git push --force",
	}
	for _, cmd := range unsafeGit {
		if cat, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: cmd}, "execute", ws); ok {
			t.Errorf("unsafe git command %q was auto-allowed as %q", cmd, cat)
		}
	}

	// 3. shell_readonly safe vs unsafe commands.
	safeShell := []string{
		"pwd",
		"ls -la",
		"ls readme.md",
		"stat readme.md",
		"wc -l readme.md",
		"head -n 20 readme.md",
		"tail -n 10 readme.md",
		"cat readme.md",
		"rg TODO",
		"rg -n pattern readme.md",
		"grep -rn hello readme.md",
	}
	for _, cmd := range safeShell {
		cat, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: cmd}, "execute", ws)
		if !ok || cat != "shell_readonly" {
			t.Errorf("expected shell_readonly for %q, got cat=%q ok=%v", cmd, cat, ok)
		}
	}

	unsafeShell := []string{
		"cat /etc/passwd",
		`cat \Windows\win.ini`,
		"ls ../",
		"cat ~/secret",
		"rg --pre=sh pattern readme.md",
		"grep -f /etc/passwd readme.md",
		"tail -f readme.md",
		"cat readme.md | head -n 1",
		"ls && echo pwn",
	}
	for _, cmd := range unsafeShell {
		if cat, ok, _ := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: cmd}, "execute", ws); ok {
			t.Errorf("unsafe shell command %q was auto-allowed as %q", cmd, cat)
		}
	}

	// 4. sessionKey and destructive guards.
	if _, ok, key := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolEdit, Paths: []string{"readme.md"}}, "edit", ws); ok || key != "edit_workspace" {
		t.Fatalf("in-workspace edit sessionKey: ok=%v key=%q", ok, key)
	}
	if _, ok, key := ClassifyAutoAllow(provider.ToolAction{Kind: provider.ToolShell, Command: "go test ./..."}, "execute", ws); ok || key != "shell:go" {
		t.Fatalf("go test sessionKey: ok=%v key=%q", ok, key)
	}
	for _, d := range []struct {
		name string
		act  provider.ToolAction
		kind string
	}{
		{"delete kind", provider.ToolAction{Kind: provider.ToolEdit, Paths: []string{"readme.md"}}, "delete"},
		{"outside edit", provider.ToolAction{Kind: provider.ToolEdit, Paths: []string{"../out.txt"}}, "edit"},
		{"rm command", provider.ToolAction{Kind: provider.ToolShell, Command: "rm -rf build"}, "execute"},
		{"reset hard", provider.ToolAction{Kind: provider.ToolShell, Command: "git reset --hard HEAD"}, "execute"},
		{"clean -f", provider.ToolAction{Kind: provider.ToolShell, Command: "git clean -fd"}, "execute"},
		{"push --force", provider.ToolAction{Kind: provider.ToolShell, Command: "git push --force origin main"}, "execute"},
		{"sql drop", provider.ToolAction{Kind: provider.ToolShell, Command: "sqlite3 app.db 'DROP TABLE users'"}, "execute"},
		{"disk format", provider.ToolAction{Kind: provider.ToolShell, Command: "format C:"}, "execute"},
		{"wipe", provider.ToolAction{Kind: provider.ToolShell, Command: "wipe secret.txt"}, "execute"},
	} {
		if !isDestructive(d.act, d.kind, ws) {
			t.Errorf("%s must be classified as destructive", d.name)
		}
		if _, ok, key := ClassifyAutoAllow(d.act, d.kind, ws); ok || key != "" {
			t.Errorf("%s must get no auto-allow and empty sessionKey, got ok=%v key=%q", d.name, ok, key)
		}
	}
}

// 工单 #210: in workspace-write with ACPAutoAllow="once", whitelisted read-only
// calls (read, search, git status, ls) auto-allow on the ACP wire without
// emitting EventQuestion and record "auto-allow:<category>" reasons; writes
// emit EventQuestion without blocking the reader goroutine and proceed upon
// Answer("Allow once") or fail upon Answer("Deny").
func TestAutoAllowOnceReadGitAndOwnerPrompt(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_REQUIRE_MODE=1", "FAKE_ACP_ASK_ALL=1")
	f.p.Agent = antigravityAgent("darwin")
	os.WriteFile(filepath.Join(f.dir, "existing.txt"), []byte("hello\n"), 0o644)

	runPrompt := func(prompt string, answerLabel string) ([]provider.Event, []*provider.Question, provider.Event) {
		t.Helper()
		s, err := f.p.Start(context.Background(), provider.StartSpec{
			WorkDir:      f.dir,
			TempDir:      t.TempDir(),
			Prompt:       prompt,
			Mode:         "workspace-write",
			ACPAutoAllow: "once",
			Env:          f.env,
			Gate:         f.gate.gate,
		})
		if err != nil {
			t.Fatal(err)
		}
		defer s.Close()

		var events []provider.Event
		var questions []*provider.Question
		deadline := time.After(30 * time.Second)
		for {
			select {
			case e, ok := <-s.Events():
				if !ok {
					t.Fatalf("events closed early: %v", s.Err())
				}
				events = append(events, e)
				if e.Kind == provider.EventQuestion {
					questions = append(questions, e.Question)
					if err := s.Answer(context.Background(), e.Question.ID, provider.Reply{
						Answers: []provider.Answer{{ItemID: e.Question.Items[0].ID, Selected: []string{answerLabel}}},
					}); err != nil {
						t.Fatal(err)
					}
				}
				if e.Kind == provider.EventTurnCompleted {
					return events, questions, e
				}
			case <-deadline:
				t.Fatalf("timed out; events=%+v", events)
			}
		}
	}

	// Allow once on the write after multiple whitelisted read-only calls.
	script := strings.Join([]string{
		"read existing.txt",
		"search hello existing.txt",
		"shell git status",
		"shell ls existing.txt",
		"write created.txt approved",
		"say done",
	}, "\n")
	evs, qs, done := runPrompt(script, PermAllowOnce)
	if done.IsError || done.Text != "done" {
		t.Fatalf("turn failed: %+v", done)
	}
	if len(qs) != 1 {
		t.Fatalf("expected exactly 1 EventQuestion (for write), got %d: %+v", len(qs), qs)
	}
	calls := of(evs, provider.EventToolCall)
	if len(calls) != 5 {
		t.Fatalf("expected 5 tool calls, got %d: %+v", len(calls), calls)
	}
	wantReasons := []string{
		"auto-allow:read_workspace",
		"auto-allow:search_workspace",
		"auto-allow:git_readonly",
		"auto-allow:shell_readonly",
		"owner-allow",
	}
	for i, w := range wantReasons {
		if calls[i].Decision == nil || !calls[i].Decision.Allow || calls[i].Decision.Reason != w {
			t.Fatalf("call %d: got %+v, want Allow=true Reason=%q", i, calls[i].Decision, w)
		}
	}
	if b, err := os.ReadFile(filepath.Join(f.dir, "created.txt")); err != nil || string(b) != "approved\n" {
		t.Fatalf("approved write did not land: %q %v", b, err)
	}

	// Deny on the write: file must not be created and decision reason is "denied by owner".
	evsDeny, qsDeny, doneDeny := runPrompt("read existing.txt\nwrite denied.txt nope\nsay after-deny", PermDeny)
	if doneDeny.IsError || doneDeny.Text != "after-deny" || len(qsDeny) != 1 {
		t.Fatalf("deny turn: done=%+v qs=%d", doneDeny, len(qsDeny))
	}
	denyCalls := of(evsDeny, provider.EventToolCall)
	if len(denyCalls) != 2 || !denyCalls[0].Decision.Allow || denyCalls[1].Decision.Allow || denyCalls[1].Decision.Reason != "denied by owner" {
		t.Fatalf("deny calls: %+v", denyCalls)
	}
	if _, err := os.Stat(filepath.Join(f.dir, "denied.txt")); err == nil {
		t.Fatal("denied write must not create file")
	}
}

// 工单 #210: "Allow similar in this session" remembers non-destructive
// sessionKey in memory for subsequent calls in the same session, never offers
// session-wide memory on destructive actions, supports live SetAutoAllow, and
// cancels pending permission prompts cleanly on Interrupt.
func TestAutoAllowSessionMemoryDestructiveGuardAndInterrupt(t *testing.T) {
	f := newFixture(t, "FAKE_ACP_REQUIRE_MODE=1", "FAKE_ACP_ASK_ALL=1")
	f.p.Agent = antigravityAgent("darwin")

	s, err := f.p.Start(context.Background(), provider.StartSpec{
		WorkDir:      f.dir,
		TempDir:      t.TempDir(),
		Prompt:       "write first.txt one\nwrite second.txt two\nshell rm -rf scratch-nonexistent\nsay finished",
		Mode:         "workspace-write",
		ACPAutoAllow: "session",
		Env:          f.env,
	})
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()

	var calls []provider.Event
	var questions []*provider.Question
	deadline := time.After(30 * time.Second)
	for done := false; !done; {
		select {
		case e := <-s.Events():
			switch e.Kind {
			case provider.EventToolCall:
				calls = append(calls, e)
			case provider.EventQuestion:
				questions = append(questions, e.Question)
				var labels []string
				for _, opt := range e.Question.Items[0].Options {
					labels = append(labels, opt.Label)
				}
				choose := PermDeny
				if len(questions) == 1 {
					// First write: "Allow similar in this session" must be offered.
					if !slices.Contains(labels, PermAllowSession) {
						t.Fatalf("non-destructive edit missing session option: %v", labels)
					}
					choose = PermAllowSession
				} else {
					// Destructive rm command: "Allow similar in this session" must NOT be offered.
					if slices.Contains(labels, PermAllowSession) {
						t.Fatalf("destructive rm offered session option: %v", labels)
					}
				}
				if err := s.Answer(context.Background(), e.Question.ID, provider.Reply{
					Answers: []provider.Answer{{ItemID: "1", Selected: []string{choose}}},
				}); err != nil {
					t.Fatal(err)
				}
			case provider.EventTurnCompleted:
				if e.IsError || e.Text != "finished" {
					t.Fatalf("turn 1: %+v", e)
				}
				done = true
			}
		case <-deadline:
			t.Fatal("timed out on turn 1")
		}
	}
	// Only 2 questions should have been asked (first write + destructive rm);
	// second write was auto-approved from session memory!
	if len(questions) != 2 || len(calls) != 3 {
		t.Fatalf("questions=%d calls=%+v", len(questions), calls)
	}
	if calls[0].Decision.Reason != "owner-allow-session:edit_workspace" ||
		calls[1].Decision.Reason != "session-allow:edit_workspace" ||
		calls[2].Decision.Allow || calls[2].Decision.Reason != "denied by owner" {
		t.Fatalf("decisions: %+v, %+v, %+v", calls[0].Decision, calls[1].Decision, calls[2].Decision)
	}
	if _, err := os.Stat(filepath.Join(f.dir, "second.txt")); err != nil {
		t.Fatalf("second write did not run from session memory: %v", err)
	}

	// Mid-session SetAutoAllow("") clears session memory; then SetAutoAllow("once")
	// asks again and Interrupt cancels a pending permission cleanly without deadlock.
	setter, ok := s.(provider.AutoAllowSetter)
	if !ok {
		t.Fatal("session does not implement provider.AutoAllowSetter")
	}
	setter.SetAutoAllow("off")
	setter.SetAutoAllow("once")
	if err := s.Send(context.Background(), provider.Input{Text: "write third.txt three\nsleep 10s"}); err != nil {
		t.Fatal(err)
	}
	for done := false; !done; {
		select {
		case e := <-s.Events():
			if e.Kind == provider.EventQuestion {
				if err := s.Interrupt(context.Background()); err != nil {
					t.Fatal(err)
				}
			}
			if e.Kind == provider.EventTurnCompleted {
				if !e.IsError || e.Text != "interrupted" {
					t.Fatalf("expected interrupted turn, got: %+v", e)
				}
				done = true
			}
		case <-deadline:
			t.Fatal("timed out waiting for interrupt while permission pending")
		}
	}
	if _, err := os.Stat(filepath.Join(f.dir, "third.txt")); err == nil {
		t.Fatal("interrupted pending permission must not allow write")
	}
}
