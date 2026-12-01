package mcpgw

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"net/url"
	"strings"
	"syscall"
	"testing"
	"time"
)

// 工单 #229: a doorbell may ring a tailnet address (100.64.0.0/10); nothing
// else private, and fetching documents stays public only.
func TestDoorbellAddresses(t *testing.T) {
	for addr, want := range map[string]bool{
		"100.64.12.34": true, "100.64.0.1": true, "100.127.255.254": true, "8.8.8.8": true, "2606:4700::1111": true,
		"100.128.0.1": true, // past the tailnet range: a public address
		"10.0.0.1":    false, "192.168.1.2": false, "172.16.0.1": false, "127.0.0.1": false, "::1": false,
		"169.254.1.1": false, "fe80::1": false, "fd7a:115c:a1e0::1": false, "0.0.0.0": false, "224.0.0.1": false,
	} {
		if got := doorbellAddr(netip.MustParseAddr(addr)); got != want {
			t.Errorf("doorbellAddr(%s) = %v", addr, got)
		}
	}
	if publicAddr(netip.MustParseAddr("100.64.12.34")) {
		t.Error("a document is fetched from a tailnet address")
	}
	// The default doorbell client refuses a private address, by its address.
	_, err := doorbellHTTPClient().Get("https://127.0.0.1:1/hook")
	var refused *refusedAddr
	if !errors.As(err, &refused) || refused.ip.String() != "127.0.0.1" {
		t.Fatalf("a loopback ring: %v", err)
	}
}

// 工单 #228, #229: where a ring stopped, in words that say it is the relay's
// way there, never a bare "unreachable".
func TestRingFailure(t *testing.T) {
	const u = "https://agent-host.example.ts.net/aide/doorbell"
	for _, c := range []struct {
		err      error
		status   int
		step, at string
		words    []string
	}{
		{nil, 200, "", "", nil},
		{nil, 401, "http", "agent-host.example.ts.net", []string{"401", "key"}},
		{nil, 503, "http", "agent-host.example.ts.net", []string{"503"}},
		{fmt.Errorf("Post %q: dial tcp: %w", u, &refusedAddr{netip.MustParseAddr("10.0.0.5")}), 0, "address", "10.0.0.5",
			[]string{"relay", "10.0.0.5", "tailnet", "100.64.0.0/10"}},
		{fmt.Errorf("Post: %w", &net.DNSError{Err: "no such host", Name: "agent-host.example.ts.net", IsNotFound: true}), 0, "dns", "agent-host.example.ts.net",
			[]string{"relay", "agent-host.example.ts.net", "resolve"}},
		{fmt.Errorf("Post: dial tcp: %w", syscall.ECONNREFUSED), 0, "connect", "agent-host.example.ts.net", []string{"relay", "port"}},
		{fmt.Errorf("Post: %w", context.DeadlineExceeded), 0, "timeout", "agent-host.example.ts.net", []string{"relay", "no answer"}},
		{fmt.Errorf("Post: %w", errRedirect), 0, "redirect", "agent-host.example.ts.net", []string{"redirect"}},
	} {
		step, at, why := ringFailure(u, c.status, c.err)
		if step != c.step || at != c.at {
			t.Errorf("%v %d: step %q at %q", c.err, c.status, step, at)
		}
		for _, w := range c.words {
			if !strings.Contains(why, w) {
				t.Errorf("%v %d: %q lacks %q", c.err, c.status, why, w)
			}
		}
	}
	// A certificate the relay can't trust: said so, at its step.
	tlsSrv := httptest.NewTLSServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {}))
	defer tlsSrv.Close()
	_, err := http.Get(tlsSrv.URL)
	if step, _, why := ringFailure(tlsSrv.URL, 0, err); step != "tls" || !strings.Contains(why, "certificate") {
		t.Fatalf("a self-signed certificate: %q %q", step, why)
	}
}

// 工单 #228: the owner sees a key masked, with a fingerprint; never the key.
func TestAuthHint(t *testing.T) {
	const key = "Bearer sk-live-0123456789abcdef"
	h := authHint(key)
	if strings.Contains(h, "0123456789") || !strings.HasPrefix(h, "Bearer sk-l…cdef · sha256 ") || len(strings.TrimPrefix(h, "Bearer sk-l…cdef · sha256 ")) != 8 {
		t.Fatalf("hint: %q", h)
	}
	if authHint(key) != h || authHint(key+"x") == h {
		t.Fatal("the fingerprint is the key's")
	}
	if h := authHint("short"); strings.Contains(h, "short") || !strings.HasPrefix(h, "•••• · sha256 ") {
		t.Fatalf("a short key: %q", h)
	}
	if authHint("") != "" {
		t.Fatal("no key, no hint")
	}
}

// 工单 #228: what can't work is said as the request is made and opened, field
// by field, in words that say how to put it right.
func TestWakeProblems(t *testing.T) {
	codes := func(raw, auth string) string {
		var out []string
		for _, p := range wakeProblems(raw, auth, false) {
			out = append(out, p.Field+":"+p.Code)
		}
		return strings.Join(out, ",")
	}
	for raw, want := range map[string]string{
		"": "",
		"https://agent-host.example.ts.net/aide/doorbell": "",
		"https://100.64.12.34/aide/doorbell":              "",
		"http://agent-host.example.ts.net/aide/doorbell":  "url:not_https",
		"https://user:pw@example.com/hook":                "url:credentials_in_url",
		"https://192.168.1.5/hook":                        "url:private_address",
		"https://[::1]:8443/hook":                         "url:private_address",
		"agent-host.example.ts.net/aide":                  "url:invalid",
	} {
		if got := codes(raw, ""); got != want {
			t.Errorf("%q: %q, want %q", raw, got, want)
		}
	}
	if got := codes("", "Bearer a\nb"); got != "authorization:invalid" {
		t.Errorf("a key of two lines: %q", got)
	}
	if ps := wakeProblems("http://x.example/hook", "", false); len(ps) != 1 || !strings.Contains(ps[0].Message, "https://") {
		t.Fatalf("not https: %+v", ps)
	}
	if ps := wakeProblems("http://127.0.0.1:9/hook", "", true); len(ps) != 0 {
		t.Fatalf("tests ring this computer over http: %+v", ps)
	}
}

// 工单 #231: any request of a connection keeps it online, an MCP ping as
// well as a tool call, as the onboarding says (it said ping, and only tool
// calls counted: a client that pinged went offline).
func TestPingKeepsOnline(t *testing.T) {
	f := newFixture(t, nil)
	redirect := "http://127.0.0.1/callback"
	client := f.register(redirect)
	code := f.browser().consentCode(client, redirect)
	status, tok := f.token(url.Values{"grant_type": {"authorization_code"}, "code": {code}, "redirect_uri": {redirect}, "client_id": {client}, "code_verifier": {verifier}})
	if status != 200 {
		t.Fatalf("exchange: %d %v", status, tok)
	}
	access := tok["access_token"].(string)
	lastUsed := func() time.Time {
		conns, err := f.g.db.ListConnections(context.Background(), ConnectionFilter{States: []string{StateActive}})
		if err != nil || len(conns) != 1 {
			t.Fatalf("connections: %v %v", conns, err)
		}
		return conns[0].LastUsed
	}
	f.clock.add(30 * time.Minute)
	req, _ := http.NewRequest(http.MethodPost, f.srv.URL+"/mcp", strings.NewReader(`{"jsonrpc":"2.0","id":7,"method":"ping"}`))
	req.Header.Set("Authorization", "Bearer "+access)
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json, text/event-stream")
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	res.Body.Close()
	if res.StatusCode != 200 {
		t.Fatalf("ping: %d", res.StatusCode)
	}
	if got := lastUsed(); f.clock.now().Sub(got) > time.Millisecond {
		t.Fatalf("a ping left it last used at %v, now %v", got, f.clock.now())
	}
}
