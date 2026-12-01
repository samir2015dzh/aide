package mcpgw

import (
	"context"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/hex"
	"errors"
	"fmt"
	"net"
	"net/netip"
	"net/url"
	"strings"
	"syscall"

	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/internal/legacy"
	"google.golang.org/protobuf/types/known/timestamppb"
)

// Doorbells an agent asks for, with their webhook given (工单 #228), and
// what a ring that failed says (工单 #228, #229).
//
// An agent asking for its doorbell may give the webhook's URL and the
// Authorization value it expects: `aide message wake --url … --authorization-file …`
// reads the key from a file, so the agent's model never sees it, and
// message_wake takes both too. The key is sealed in the vault at once; the
// owner sees it masked, with a fingerprint, and approves. A request that
// can't work as given (not https, a private address, …) says so to the
// agent, and to the owner as the request opens, never at its last step.
//
// The check that turns a doorbell on is the relay's own ring, the way every
// ring for messages goes: what failed is said as where the relay stopped
// (WakeCheck.step), never just "unreachable".

// wakeProblems is what is wrong with a doorbell's webhook as given.
func wakeProblems(raw, auth string, tests bool) []*relayv1.WakeProblem {
	var out []*relayv1.WakeProblem
	add := func(field, code, msg string) {
		out = append(out, &relayv1.WakeProblem{Field: field, Code: code, Message: msg})
	}
	if raw != "" {
		u, err := url.Parse(raw)
		switch {
		case err != nil || u.Host == "" || len(raw) > 2000:
			add("url", "invalid", "the webhook URL isn't a URL: give the whole address, starting https://")
		case u.User != nil:
			add("url", "credentials_in_url", "the webhook URL carries a user name or password: give the key as its Authorization value instead")
		case u.Scheme != "https" && !(tests && u.Scheme == "http"):
			add("url", "not_https", "the webhook URL must start https:// (Aide rings webhooks only over TLS)")
		default:
			if ip, err := netip.ParseAddr(strings.Trim(u.Hostname(), "[]")); err == nil && !doorbellAddr(ip) && !tests {
				add("url", "private_address", fmt.Sprintf("the webhook's address %s is neither public nor on a tailnet (100.64.0.0/10): Aide's relay can't ring it", ip))
			}
		}
	}
	if len(auth) > 4096 || strings.ContainsAny(auth, "\r\n") {
		add("authorization", "invalid", "the key is not one header value: give it on one line, as the endpoint expects it in Authorization")
	}
	return out
}

// authHint is how the owner sees a key: its scheme, its first and last
// characters, and a fingerprint, never the key.
func authHint(auth string) string {
	if auth == "" {
		return ""
	}
	scheme, key := "", auth
	if s, k, ok := strings.Cut(auth, " "); ok && !strings.ContainsAny(s, "=:") {
		scheme, key = s+" ", strings.TrimSpace(k)
	}
	shown := "••••"
	if r := []rune(key); len(r) >= 12 {
		shown = string(r[:4]) + "…" + string(r[len(r)-4:])
	}
	sum := sha256.Sum256([]byte(auth))
	return fmt.Sprintf("%s%s · sha256 %s", scheme, shown, hex.EncodeToString(sum[:4]))
}

// ringFailure says where a ring to target stopped, from what the relay's
// client said: the step (WakeCheck.step), the host or address, and why, for
// the owner.
func ringFailure(target string, status int, err error) (step, at, reason string) {
	host := target
	if u, perr := url.Parse(target); perr == nil && u.Host != "" {
		host = u.Host
	}
	var refused *refusedAddr
	var dnsErr *net.DNSError
	var certErr *tls.CertificateVerificationError
	var unknownAuth x509.UnknownAuthorityError
	var hostErr x509.HostnameError
	var invalid x509.CertificateInvalidError
	var netErr net.Error
	switch {
	case err == nil && status >= 200 && status < 300:
		return "", "", ""
	case err == nil:
		return "http", host, wakeReason(status, nil)
	case errors.As(err, &refused):
		return "address", refused.ip.String(), fmt.Sprintf("Aide's relay won't ring %s: it resolves to %s, neither a public address nor a tailnet one (100.64.0.0/10)", host, refused.ip)
	case errors.As(err, &dnsErr):
		return "dns", host, fmt.Sprintf("Aide's relay can't find %s: its name doesn't resolve from the relay", dnsErr.Name)
	case errors.As(err, &certErr), errors.As(err, &unknownAuth), errors.As(err, &hostErr), errors.As(err, &invalid):
		return "tls", host, fmt.Sprintf("Aide's relay reached %s but can't trust its certificate: %s", host, certReason(err))
	case errors.Is(err, errRedirect):
		return "redirect", host, fmt.Sprintf("%s answered with a redirect, which Aide's relay doesn't follow: give the address it redirects to", host)
	case errors.Is(err, syscall.ECONNREFUSED):
		return "connect", host, fmt.Sprintf("Aide's relay reached %s, but nothing takes connections on its port", host)
	case errors.Is(err, context.DeadlineExceeded) || errors.As(err, &netErr) && netErr.Timeout():
		return "timeout", host, fmt.Sprintf("Aide's relay got no answer from %s in time: is it reachable from the relay?", host)
	}
	return "connect", host, fmt.Sprintf("Aide's relay couldn't connect to %s: %s", host, lastErr(err))
}

func certReason(err error) string {
	var hostErr x509.HostnameError
	var unknownAuth x509.UnknownAuthorityError
	var invalid x509.CertificateInvalidError
	switch {
	case errors.As(err, &hostErr):
		return "it is for another name"
	case errors.As(err, &unknownAuth):
		return "no authority the relay trusts signed it"
	case errors.As(err, &invalid) && invalid.Reason == x509.Expired:
		return "it has expired or isn't valid yet"
	}
	return lastErr(err)
}

// lastErr is the innermost words of err: "connection reset by peer", not
// the whole chain of Post "…": dial tcp ….
func lastErr(err error) string {
	s := err.Error()
	if i := strings.LastIndex(s, ": "); i >= 0 {
		return s[i+2:]
	}
	return s
}

// wakeRequestProto is a live wake link as its owner's apps list it.
func wakeRequestProto(l *WakeLink, tests bool) *relayv1.WakeRequest {
	return &relayv1.WakeRequest{RequestId: l.CodeHash, ClientId: l.Inbox, Name: l.Name, Url: l.URL, AuthorizationHint: l.AuthHint,
		Problems: wakeProblems(l.URL, "", tests), RequestedAt: timestamppb.New(l.ExpiresAt.Add(-wakeLinkTTL)), ExpiresAt: timestamppb.New(l.ExpiresAt)}
}

// ListWakeRequests lists the doorbells the owner's agents asked for and the
// owner hasn't set up yet, oldest first.
func (g *Gateway) ListWakeRequests(ctx context.Context, ownerID string) ([]*relayv1.WakeRequest, error) {
	links, err := g.doorbells.ListWakeLinks(ctx, ownerID, g.cfg.Now())
	if err != nil {
		return nil, err
	}
	var out []*relayv1.WakeRequest
	for _, l := range links {
		if g.cfg.Relay.IsAgent(ownerID, l.Inbox) {
			out = append(out, wakeRequestProto(l, g.localWebhooks()))
		}
	}
	return out, nil
}

// localWebhooks: a webhook client that may reach this computer (tests),
// whose doorbells may be http and private.
func (g *Gateway) localWebhooks() bool { return !isSafeTransport(g.cfg.WebhookClient) }

// linkAAD seals the key an agent gave with its wake link, until the owner
// sets the doorbell up.
func linkAAD(codeHash string) []byte { return []byte(legacy.MCPDoorbell + "request\x00" + codeHash) }
