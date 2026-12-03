package codex

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// Values from the app-server schema (codex app-server generate-json-schema,
// TurnError.codexErrorInfo).
func TestTurnErrorFailure(t *testing.T) {
	for _, c := range []struct {
		raw  string
		want sessionv1.FailureKind
		http int
	}{
		{`{"message":"Your input exceeds the context window","codexErrorInfo":"contextWindowExceeded"}`, sessionv1.FailureKind_FAILURE_KIND_CONTEXT_OVERFLOW, 0},
		{`{"message":"You've hit your usage limit","codexErrorInfo":"usageLimitExceeded"}`, sessionv1.FailureKind_FAILURE_KIND_QUOTA, 0},
		{`{"message":"rate limited","codexErrorInfo":"rateLimitExceeded"}`, sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT, 0},
		{`{"message":"x","codexErrorInfo":"unauthorized"}`, sessionv1.FailureKind_FAILURE_KIND_AUTH, 0},
		{`{"message":"stream disconnected","codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":null}}}`, sessionv1.FailureKind_FAILURE_KIND_NETWORK, 0},
		{`{"message":"failed","codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":401}}}`, sessionv1.FailureKind_FAILURE_KIND_AUTH, 401},
		{`{"message":"failed","codexErrorInfo":{"responseTooManyFailedAttempts":{"httpStatusCode":503}}}`, sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR, 503},
		// No code: the message decides.
		{`{"message":"unexpected status 429 Too Many Requests","codexErrorInfo":null}`, sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT, 0},
		{`{"message":"something","codexErrorInfo":"other"}`, sessionv1.FailureKind_FAILURE_KIND_UNKNOWN, 0},
	} {
		var te turnError
		if err := json.Unmarshal([]byte(c.raw), &te); err != nil {
			t.Fatal(err)
		}
		if f := te.failure(); f.Kind != c.want || f.HTTPStatus != c.http || f.Message == "" {
			t.Errorf("%s: %+v, want %v/%d", c.raw, f, c.want, c.http)
		}
	}
}

// thread/tokenUsage/updated carries the thread's running total: each turn
// reports its own tokens, not the total, also in a process that resumed a
// thread whose total already holds earlier turns. How full the context is
// is the turn's last request's input.
func TestTurnUsageIsTheTurns(t *testing.T) {
	out := filepath.Join(t.TempDir(), "out.jsonl")
	upd := func(in, outTok, lastIn, lastOut int) string {
		return fmt.Sprintf(`{"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"u","tokenUsage":{"total":{"totalTokens":%d,"inputTokens":%d,"cachedInputTokens":0,"outputTokens":%d,"reasoningOutputTokens":0},"last":{"totalTokens":%d,"inputTokens":%d,"cachedInputTokens":0,"outputTokens":%d,"reasoningOutputTokens":0},"modelContextWindow":258400}}}`,
			in+outTok, in, outTok, lastIn+lastOut, lastIn, lastOut) + "\n"
	}
	started := func(id string) string {
		return `{"method":"turn/started","params":{"turn":{"id":"` + id + `"}}}` + "\n"
	}
	done := func(id string) string {
		return `{"method":"turn/completed","params":{"turn":{"id":"` + id + `","status":"completed"}}}` + "\n"
	}
	// The thread had 5000/500 before this process.
	lines := started("u1") + upd(5600, 560, 600, 60) + upd(6300, 640, 700, 80) + done("u1") +
		upd(6300, 640, 700, 80) + // outside a turn: none of it is a turn's
		started("u2") + upd(7100, 730, 800, 90) + done("u2") +
		started("u3") + done("u3")
	if err := os.WriteFile(out, []byte(lines), 0o644); err != nil {
		t.Fatal(err)
	}
	proc, err := provider.StartProc(context.Background(), "cat", []string{out}, t.TempDir(), os.Environ())
	if err != nil {
		t.Fatal(err)
	}
	s := &session{proc: proc, events: make(chan provider.Event, 16), ctx: context.Background(), pending: map[int64]chan rpcResult{}}
	go s.read()
	want := []provider.Usage{{InputTokens: 1300, OutputTokens: 140, ContextTokens: 700}, {InputTokens: 800, OutputTokens: 90, ContextTokens: 800}, {}}
	for i := 0; i < len(want); {
		select {
		case e := <-s.events:
			if e.Kind != provider.EventTurnCompleted {
				continue
			}
			if e.Usage != want[i] {
				t.Fatalf("turn %d: usage %+v, want %+v", i+1, e.Usage, want[i])
			}
			i++
		case <-time.After(10 * time.Second):
			t.Fatal("timed out")
		}
	}
}

// What Codex 0.162 sends while it cannot reach the provider (it retries
// forever) is not progress; deltas and items are.
func TestNotProgress(t *testing.T) {
	for m, want := range map[string]bool{
		"error": true, "warning": true, "account/updated": true, "account/rateLimits/updated": true,
		"mcpServer/startupStatus/updated": true, "remoteControl/status/changed": true, "thread/status/changed": true,
		"item/started": false, "item/completed": false, "turn/completed": false, "item/agentMessage/delta": false, "": false,
	} {
		if notProgress(m) != want {
			t.Errorf("notProgress(%q) = %v", m, !want)
		}
	}
}

func TestReadDoesNotDeadlockOnDraftBurst(t *testing.T) {
	out := filepath.Join(t.TempDir(), "burst.jsonl")
	var b strings.Builder
	for i := 0; i < 400; i++ {
		b.WriteString(`{"method":"item/agentMessage/delta","params":{"delta":"a"}}` + "\n")
	}
	b.WriteString(`{"id":1,"result":{"ok":true}}` + "\n")
	if err := os.WriteFile(out, []byte(b.String()), 0o644); err != nil {
		t.Fatal(err)
	}
	proc, err := provider.StartProc(context.Background(), "cat", []string{out}, t.TempDir(), os.Environ())
	if err != nil {
		t.Fatal(err)
	}
	ch := make(chan rpcResult, 1)
	s := &session{proc: proc, events: make(chan provider.Event, 4), ctx: context.Background(), pending: map[int64]chan rpcResult{1: ch}}
	defer s.Close()
	go s.read()
	select {
	case r := <-ch:
		if r.err != nil {
			t.Fatalf("rpc response error: %v", r.err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("reader deadlocked on full s.events before delivering RPC response")
	}
}

// TestP01CodexStartEndsWithContextWhileWriteStuck (工单 #239, P-01's kind):
// a Codex that starts the thread and then reads no more is given a first
// prompt larger than its input holds; Start still ends with its context.
// The write of the prompt used to keep Start, and so the start of the
// session, from ending.
func TestP01CodexStartEndsWithContextWhileWriteStuck(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("the agent is a shell script")
	}
	dir := t.TempDir()
	bin := filepath.Join(dir, "codex")
	// initialize, initialized, thread/start.
	script := "#!/bin/sh\nread l\n" + `echo '{"id":1,"result":{}}'` + "\nread l\nread l\n" +
		`echo '{"id":2,"result":{"thread":{"id":"t1"}}}'` + "\nexec sleep 1000\n"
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
		s, err := (&Provider{Binary: bin}).Start(ctx, provider.StartSpec{WorkDir: dir, Prompt: strings.Repeat("x", 1<<20), Env: os.Environ()})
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
