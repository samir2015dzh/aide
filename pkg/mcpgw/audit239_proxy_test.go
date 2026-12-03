package mcpgw

import (
	"fmt"
	"net/http"
	"net/netip"
	"strings"
	"testing"
)

// 工单 #239 G-L06: behind a trusted reverse proxy, per-address limits count
// the caller the proxy names in X-Forwarded-For, not the proxy; any other
// peer's X-Forwarded-For is not believed.
func TestGL06TrustedProxyCountsTheCaller(t *testing.T) {
	register := func(f *fixture, forwarded string) int {
		req, _ := http.NewRequest(http.MethodPost, f.srv.URL+"/oauth/register", strings.NewReader(`{"client_name":"T","redirect_uris":["http://127.0.0.1/cb"]}`))
		req.Header.Set("Content-Type", "application/json")
		if forwarded != "" {
			req.Header.Set("X-Forwarded-For", forwarded)
		}
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		res.Body.Close()
		return res.StatusCode
	}
	trusting := newFixture(t, func(c *Config) {
		c.TrustedProxies = []netip.Prefix{netip.MustParsePrefix("127.0.0.0/8"), netip.MustParsePrefix("::1/128")}
	})
	for i := range 12 {
		if s := register(trusting, fmt.Sprintf("203.0.113.%d", i)); s != http.StatusCreated {
			t.Fatalf("caller %d behind the proxy: %d", i, s)
		}
	}
	// What a caller wrote in the header itself counts for nothing: the
	// proxy's own entry, the last, does.
	for i := range 10 {
		if s := register(trusting, fmt.Sprintf("198.51.100.%d, 192.0.2.1", i)); s != http.StatusCreated {
			t.Fatalf("registration %d of one caller: %d", i, s)
		}
	}
	if s := register(trusting, "198.51.100.99, 192.0.2.1"); s != http.StatusTooManyRequests {
		t.Fatalf("one caller's 11th registration, under names it made up: %d", s)
	}
	// Not trusted (the default): the header is the caller's word.
	plain := newFixture(t, nil)
	for i := range 10 {
		if s := register(plain, fmt.Sprintf("203.0.113.%d", i)); s != http.StatusCreated {
			t.Fatalf("registration %d: %d", i, s)
		}
	}
	if s := register(plain, "203.0.113.200"); s != http.StatusTooManyRequests {
		t.Fatalf("an untrusted X-Forwarded-For was believed: %d", s)
	}
}
