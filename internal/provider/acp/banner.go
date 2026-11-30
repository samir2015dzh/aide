package acp

import (
	"fmt"
	"regexp"
	"slices"
	"strings"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// Streamed failure banners (工单 #182, after upstream hermesh 592fae06): some
// ACP agents — Antigravity's server — say a failure as one ⚠ line of
// assistant text and then end the turn as if it went well. Such a line is
// held back while it streams (heldBanner) and, if the turn ends on it, the
// turn fails with its kind instead of storing it as the agent's reply.

// Antigravity's notices, as its server sends them.
const (
	antigravityQuotaNotice      = "⚠ Individual quota reached. Please upgrade your subscription to increase your limits."
	antigravityNetworkNotice    = "⚠ There was a network issue connecting to the server, please try again."
	antigravityTrafficNotice    = "⚠ Our servers are experiencing high traffic right now, please try again in a minute."
	antigravityImageQuotaNotice = "⚠ Your image generation quota has been exceeded. Please try again later."
)

// maxBanner is the longest line held back as a possible banner.
const maxBanner = 256

// usageLimitReached: how Antigravity's server (1.5 and later) says a
// consumer account's quota ran out (工单 #185; its quota_errors.py): plain
// text over two paragraphs, ended by when it refills — "Your limit will
// reset in 4 days, 23 hours." or "… reset on Oct 2, 2026 08:22 UTC." — or
// by nothing; and then the turn ends as if it went well.
const usageLimitReached = "Usage Limit Reached\n\nYou have reached your current quota for this period."

// usageLimit reads the rest of that message: false when text is not it.
func usageLimit(text string) (time.Duration, bool) {
	rest, ok := strings.CutPrefix(text, usageLimitReached)
	if !ok || strings.ContainsAny(rest, "\r\n") || len(rest) > maxBanner {
		return 0, false
	}
	rest = strings.TrimSpace(rest)
	if rest == "" {
		return 0, true
	}
	if in, ok := strings.CutPrefix(rest, "Your limit will reset in "); ok {
		return spelledDuration(strings.TrimSuffix(in, ".")), true
	}
	if on, ok := strings.CutPrefix(rest, "Your limit will reset on "); ok {
		if t, err := time.Parse("Jan 2, 2006 15:04 MST", strings.TrimSuffix(on, ".")); err == nil {
			if d := t.Sub(timeNow()); d > 0 {
				return d, true
			}
		}
		return 0, true
	}
	return 0, false
}

// timeNow is time.Now, but in tests.
var timeNow = time.Now

// spelledDuration reads a duration in words ("4 days, 23 hours", "1 minute,
// 5 seconds"); 0 when it is not one.
func spelledDuration(s string) time.Duration {
	units := map[string]time.Duration{"day": 24 * time.Hour, "hour": time.Hour, "minute": time.Minute, "second": time.Second}
	var d time.Duration
	for _, part := range strings.Split(s, ",") {
		var n int
		var unit string
		if _, err := fmt.Sscanf(strings.TrimSpace(part), "%d %s", &n, &unit); err != nil || n < 0 {
			return 0
		}
		u, ok := units[strings.TrimSuffix(unit, "s")]
		if !ok {
			return 0
		}
		d += time.Duration(n) * u
	}
	return d
}

var streamedQuotaRE = regexp.MustCompile(`(?i)^\s*⚠\x{fe0f}?\s*(?:individual |team |organization |weekly |daily |five[- ]hour |5[- ]hour |model |usage )?quota (?:reached|exceeded)[.!][^\r\n]*$`)

// normalizeWarning reads "⚠️" (with its variation selector) as "⚠".
func normalizeWarning(s string) string {
	if rest, ok := strings.CutPrefix(s, "⚠️"); ok {
		return "⚠" + rest
	}
	return s
}

// maybeBanner: what the agent said so far in this message may be a banner
// still coming — one ⚠ line, short.
func maybeBanner(text string) bool {
	t := strings.TrimSpace(text)
	if strings.HasPrefix(usageLimitReached, t) && t != "" { // the usage-limit message, so far
		return true
	}
	if rest, ok := strings.CutPrefix(t, usageLimitReached); ok && !strings.ContainsAny(rest, "\r\n") && len(rest) <= maxBanner {
		return true // and when it refills, maybe, still coming
	}
	return strings.HasPrefix(t, "⚠") && !strings.ContainsAny(t, "\r\n") && len(t) < maxBanner
}

// streamedFailure is the failure a turn's whole message says, when it is a
// banner; nil otherwise.
func streamedFailure(text string) *provider.Failure {
	msg := strings.TrimSpace(text)
	if after, ok := usageLimit(msg); ok {
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_QUOTA, Message: msg, RetryAfter: after}
	}
	if !maybeBanner(msg) || !strings.HasPrefix(msg, "⚠") {
		return nil
	}
	n := normalizeWarning(msg)
	if suffix, ok := strings.CutPrefix(n, antigravityQuotaNotice); ok {
		f := &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_QUOTA, Message: msg}
		if reset, ok := strings.CutPrefix(suffix, " Resets in "); ok {
			if d, err := time.ParseDuration(strings.TrimSuffix(reset, ".")); err == nil && d > 0 {
				f.RetryAfter = d
			}
		}
		return f
	}
	switch n {
	case antigravityNetworkNotice:
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_NETWORK, Message: msg}
	case antigravityTrafficNotice:
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT, Message: msg, RetryAfter: time.Minute}
	case antigravityImageQuotaNotice:
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_QUOTA, Message: msg}
	}
	if streamedQuotaRE.MatchString(msg) {
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_QUOTA, Message: msg}
	}
	return nil
}

// backendErrors are what Antigravity's backend says when it fails in the
// middle of a turn, which its agent then gives as its whole reply and ends
// the turn as done (工单 #201: "Requested entity was not found." after five
// tool calls, the backend having lost the conversation; the model was there
// and answered the next session).
var backendErrors = []string{
	"Requested entity was not found.",
	"Internal error encountered.",
	"The service is currently unavailable.",
}

// backendFailure is a turn Antigravity ended as done that its backend broke
// off (工单 #201): its reply (text, the message still streaming; said, one
// it finished before) is only one of backendErrors, or it said nothing and
// did nothing. Not a reply: a failure, retried with one click (a provider
// error), with the backend's own words and how far the turn had got. nil
// for a turn that answered.
func backendFailure(text, said string, calls int, lastTool string) *provider.Failure {
	reply := strings.TrimSpace(text)
	if reply == "" && strings.TrimSpace(said) == "" && calls == 0 {
		return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR,
			Message: "Antigravity ended its turn without a reply or any action: its backend may have dropped the conversation"}
	}
	if !slices.Contains(backendErrors, strings.Trim(reply, "\"'` ")) {
		return nil
	}
	step := "before any tool call"
	if calls > 0 {
		step = fmt.Sprintf("after %d tool call(s)", calls)
		if lastTool != "" {
			step += ", the last: " + lastTool
		}
	}
	return &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR,
		Message: fmt.Sprintf("Antigravity's backend failed mid-turn (%s) and gave its error as the reply: %q", step, reply)}
}
