package mcpgw

import (
	"context"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"regexp"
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
func (g *Gateway) wakeRequestProto(l *WakeLink) *relayv1.WakeRequest {
	tests := g.localWebhooks()
	problems := wakeProblems(l.URL, "", tests)
	for _, p := range l.Problems {
		if p != nil && p.Field != "url" {
			problems = append(problems, p)
		}
	}
	r := &relayv1.WakeRequest{RequestId: l.CodeHash, ClientId: l.Inbox, Name: l.Name, Url: l.URL, AuthorizationHint: l.AuthHint,
		Problems: problems, RequestedAt: timestamppb.New(l.ExpiresAt.Add(-wakeLinkTTL)), ExpiresAt: timestamppb.New(l.ExpiresAt)}
	if l.SealedSecret != nil {
		if secret, err := g.cfg.Vault.Open(l.SealedSecret, linkSecretAAD(l.CodeHash)); err == nil {
			sum := sha256.Sum256(secret)
			r.SigningSecretHint = "sha256 " + hex.EncodeToString(sum[:4])
		}
	}
	return r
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
			out = append(out, g.wakeRequestProto(l))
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

// wakeCodeRE is a wake link's code: 15 random bytes in lower-case base32.
var wakeCodeRE = regexp.MustCompile(`^[a-z2-7]{24}$`)

// handleWakePage is the relay's page for a wake link (工单 #228): a chat
// makes a link of https, never of aide://, so the agent gives this one.
// It opens aide://wake?code=… in the Aide app, on a computer or a phone,
// and says the request waits in the app too. It reads nothing: the code
// works only for the owner's own devices, once.
func (g *Gateway) handleWakePage(w http.ResponseWriter, r *http.Request) {
	code := r.PathValue("code")
	if !wakeCodeRE.MatchString(code) {
		http.NotFound(w, r)
		return
	}
	app := "aide://wake?code=" + code
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("Referrer-Policy", "no-referrer")
	w.Header().Set("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'")
	fmt.Fprintf(w, wakePage, app, app)
}

const wakePage = `<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>在 Aide 中设置门铃 · Set up a doorbell in Aide</title>
<style>body{font:16px/1.5 system-ui,sans-serif;max-width:34rem;margin:12vh auto;padding:0 1.25rem;color:#222}
a.btn{display:inline-block;margin:1rem 0;padding:.7rem 1.2rem;border-radius:.6rem;background:#2563eb;color:#fff;text-decoration:none;font-weight:600}
p{margin:.4rem 0}.en{color:#666;font-size:.9rem}@media(prefers-color-scheme:dark){body{background:#111;color:#eee}.en{color:#aaa}}</style></head>
<body><h1>在 Aide 中设置门铃</h1>
<p>一个 agent 请你批准它的门铃：有新消息时，Aide 叫醒它。</p>
<a class="btn" href="%s">在 Aide 中打开</a>
<p>这个请求也已经出现在你的 Aide App「需要你」里，在那里点开也一样。链接只能用一次，30 分钟内有效。</p>
<p class="en">An agent asks you to approve its doorbell. <a href="%s">Open it in Aide</a>; it also waits in your Aide app, under Needs You.</p>
<script>setTimeout(function(){location.href=document.querySelector("a.btn").href},300)</script>
</body></html>
`

// linkSecretAAD seals the signing secret an agent gave with its wake link.
func linkSecretAAD(codeHash string) []byte {
	return []byte(legacy.MCPDoorbell + "request-secret\x00" + codeHash)
}

// parseSigningSecret reads a Standard Webhooks signing secret: "whsec_"
// and its bytes in base64 (as Aide shows its own), or the base64 alone.
func parseSigningSecret(s string) ([]byte, error) {
	b, err := base64.StdEncoding.DecodeString(strings.TrimPrefix(strings.TrimSpace(s), "whsec_"))
	if err != nil || len(b) < 16 || len(b) > 64 {
		return nil, errors.New("the signing secret isn't a Standard Webhooks secret: give it as whsec_ and its base64, 16 to 64 bytes")
	}
	return b, nil
}
