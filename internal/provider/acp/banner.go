package acp

import (
	"regexp"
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
	return strings.HasPrefix(t, "⚠") && !strings.ContainsAny(t, "\r\n") && len(t) < maxBanner
}

// streamedFailure is the failure a turn's whole message says, when it is a
// banner; nil otherwise.
func streamedFailure(text string) *provider.Failure {
	msg := strings.TrimSpace(text)
	if !maybeBanner(msg) {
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
