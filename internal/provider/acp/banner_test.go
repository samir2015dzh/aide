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
	evs, done = run(`stream ⚠ careful:\nthis is fine`)
	if done.IsError || !strings.Contains(said(evs), "⚠ careful:") {
		t.Fatalf("a ⚠ line that goes on: %+v shown %q", done, said(evs))
	}
}
