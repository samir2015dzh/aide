package acp

import (
	"strings"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

func TestStreamedFailure(t *testing.T) {
	for _, c := range []struct {
		text  string
		kind  sessionv1.FailureKind
		after time.Duration
	}{
		{antigravityNetworkNotice, sessionv1.FailureKind_FAILURE_KIND_NETWORK, 0},
		{"⚠️ There was a network issue connecting to the server, please try again.", sessionv1.FailureKind_FAILURE_KIND_NETWORK, 0},
		{antigravityTrafficNotice, sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT, time.Minute},
		{antigravityImageQuotaNotice, sessionv1.FailureKind_FAILURE_KIND_QUOTA, 0},
		{antigravityQuotaNotice + " Resets in 2h30m.", sessionv1.FailureKind_FAILURE_KIND_QUOTA, 150 * time.Minute},
		{"⚠ Weekly quota exceeded. Try tomorrow.", sessionv1.FailureKind_FAILURE_KIND_QUOTA, 0},
	} {
		f := streamedFailure(" " + c.text + "\n")
		if f == nil || f.Kind != c.kind || f.RetryAfter != c.after {
			t.Errorf("%q: %+v", c.text, f)
		}
	}
	// Antigravity 1.5's own words for a used-up quota (工单 #185).
	timeNow = func() time.Time { return time.Date(2026, 10, 1, 8, 22, 0, 0, time.UTC) }
	defer func() { timeNow = time.Now }()
	for text, after := range map[string]time.Duration{
		"Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 4 days, 23 hours.":      4*24*time.Hour + 23*time.Hour,
		"Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 1 minute, 5 seconds.":   65 * time.Second,
		"Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset on Oct 2, 2026 08:22 UTC.": 24 * time.Hour,
		"Usage Limit Reached\n\nYou have reached your current quota for this period.":                                                 0,
	} {
		f := streamedFailure(text)
		if f == nil || f.Kind != sessionv1.FailureKind_FAILURE_KIND_QUOTA || f.RetryAfter != after || f.Message != text {
			t.Errorf("%q: %+v", text, f)
		}
		for i := 1; i <= len(text); i++ { // held back however it streams
			if !maybeBanner(text[:i]) {
				t.Fatalf("%q not held at %d", text, i)
			}
		}
	}
	for _, text := range []string{"Usage Limit Reached\n\nYou have reached your current quota for this period. Here is more.\nAnd more.", "Usage is fine.", "Usage Limit Reached is a heading I wrote"} {
		if f := streamedFailure(text); f != nil {
			t.Errorf("%q is no failure: %+v", text, f)
		}
	}
	for _, text := range []string{"⚠ careful: this deletes files", "⚠ There was a network issue connecting to the server, please try again.\nand more", "All done."} {
		if f := streamedFailure(text); f != nil {
			t.Errorf("%q is no banner: %+v", text, f)
		}
	}
}

// TestStreamedFailureBanner (工单 #182): a turn the agent ends on a ⚠ banner
// fails with its kind; the banner never shows as its reply, not even as a
// draft, and what it did before (a tool) stays. A ⚠ line that goes on is
// an ordinary reply.
func TestStreamedFailureBanner(t *testing.T) {
	f := newFixture(t)
	run := func(prompt string) ([]provider.Event, provider.Event) {
		t.Helper()
		s, err := f.start(prompt, "", "")
		if err != nil {
			t.Fatal(err)
		}
		return collect(t, s)
	}
	said := func(evs []provider.Event) string {
		var b strings.Builder
		for _, e := range evs {
			if e.Kind == provider.EventAgentDraft || e.Kind == provider.EventAgentMessage {
				b.WriteString(e.Text)
			}
		}
		return b.String()
	}
	evs, done := run("write a.txt hi\nstream " + antigravityNetworkNotice)
	if !done.IsError || done.Failure == nil || done.Failure.Kind != sessionv1.FailureKind_FAILURE_KIND_NETWORK {
		t.Fatalf("banner turn: %+v", done)
	}
	if strings.Contains(said(evs), "⚠") || len(of(evs, provider.EventToolCall)) == 0 {
		t.Fatalf("shown %q, tools %d", said(evs), len(of(evs, provider.EventToolCall)))
	}
	evs, done = run("say " + antigravityTrafficNotice)
	if !done.IsError || done.Failure.GetKind() != sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT || done.Failure.RetryAfter != time.Minute || strings.Contains(said(evs), "⚠") {
		t.Fatalf("traffic: %+v shown %q", done, said(evs))
	}
	// Antigravity 1.5's used-up quota, over two paragraphs (工单 #185).
	evs, done = run(`stream Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 hours, 5 minutes.`)
	if !done.IsError || done.Failure.GetKind() != sessionv1.FailureKind_FAILURE_KIND_QUOTA || done.Failure.RetryAfter != 125*time.Minute || said(evs) != "" {
		t.Fatalf("usage limit: %+v shown %q", done, said(evs))
	}
	evs, done = run(`stream Usage is fine:\nnothing to worry about`)
	if done.IsError || !strings.Contains(said(evs), "Usage is fine:") {
		t.Fatalf("a reply that starts like it: %+v shown %q", done, said(evs))
	}
	evs, done = run(`stream ⚠ careful:\nthis is fine`)
	if done.IsError || !strings.Contains(said(evs), "⚠ careful:") {
		t.Fatalf("a ⚠ line that goes on: %+v shown %q", done, said(evs))
	}
}

// 工单 #201: Antigravity's backend error given as the whole reply, or a turn with nothing in it, is a failed turn,
// with how far it got; a reply that mentions such words is a reply.
func TestBackendFailure(t *testing.T) {
	f := backendFailure("Requested entity was not found.\n", "", 5, "gh pr view 94")
	if f == nil || f.Kind != sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR ||
		f.Message != `Antigravity's backend failed mid-turn (after 5 tool call(s), the last: gh pr view 94) and gave its error as the reply: "Requested entity was not found."` {
		t.Fatalf("mid-turn: %+v", f)
	}
	if f := backendFailure("Internal error encountered.", "", 0, ""); f == nil || !strings.Contains(f.Message, "before any tool call") {
		t.Fatalf("before any tool: %+v", f)
	}
	if f := backendFailure("  ", "", 0, ""); f == nil || f.Kind != sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR {
		t.Fatalf("nothing said or done: %+v", f)
	}
	for _, c := range []struct {
		text, said string
		calls      int
	}{
		{"", "done earlier in the turn", 0},
		{"", "", 2},
		{"The requested entity was not found in the docs, so I made one.", "", 1},
		{"Done.", "", 0},
	} {
		if f := backendFailure(c.text, c.said, c.calls, ""); f != nil {
			t.Errorf("%+v: %+v", c, f)
		}
	}
}
