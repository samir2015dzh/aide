package mcpgw

import (
	"context"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"net/url"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
)

func TestDoorbellAuditFixes(t *testing.T) {
	// NAT64 prefixes must be rejected by publicAddr and doorbellAddr.
	for _, addr := range []string{"64:ff9b::127.0.0.1", "64:ff9b::169.254.169.254", "64:ff9b:1::10.0.0.1"} {
		ip := netip.MustParseAddr(addr)
		if publicAddr(ip) || doorbellAddr(ip) {
			t.Fatalf("NAT64 address %s was allowed", addr)
		}
	}

	var gotAuth atomic.Value
	var statusCode atomic.Int32
	statusCode.Store(http.StatusOK)
	otherHook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotAuth.Store(r.Header.Get("Authorization"))
		w.WriteHeader(int(statusCode.Load()))
	}))
	defer otherHook.Close()

	f := newFixture(t, func(cfg *Config) {
		cfg.WebhookClient = otherHook.Client()
	})
	redirect := "http://127.0.0.1/callback"
	client := f.register(redirect)
	code := f.browser().consentCode(client, redirect)
	status, _ := f.token(url.Values{"grant_type": {"authorization_code"}, "code": {code}, "redirect_uri": {redirect}, "client_id": {client}, "code_verifier": {verifier}})
	if status != 200 {
		t.Fatalf("token exchange: %d", status)
	}
	ctx := context.Background()
	ownerID := f.g.cfg.Relay.SingleOwner()
	conns, err := f.g.db.ListConnections(ctx, ConnectionFilter{OwnerID: ownerID, States: []string{StateActive}})
	if err != nil || len(conns) != 1 {
		t.Fatalf("connections: %v %v", conns, err)
	}
	inbox := aideClientID(conns[0])

	// 1. WakeLink must persist non-URL validation problems so ListWakeRequests / OpenWakeLink expose them.
	badLink, err := f.g.WakeLink(ctx, ownerID, inbox, "", otherHook.URL, "Bearer a\nb", "not-valid-base64!")
	if err != nil {
		t.Fatal(err)
	}
	if len(badLink.Problems) < 2 {
		t.Fatalf("expected auth and signing_secret problems, got %+v", badLink.Problems)
	}
	reqs, err := f.g.ListWakeRequests(ctx, ownerID)
	if err != nil || len(reqs) != 1 {
		t.Fatalf("ListWakeRequests: %v %v", reqs, err)
	}
	if !hasProblem(reqs[0].Problems, "authorization") || !hasProblem(reqs[0].Problems, "signing_secret") {
		t.Fatalf("ListWakeRequests dropped problems: %+v", reqs[0].Problems)
	}

	// 2. Replacing the agent's URL during SetWake must NOT forward the agent's sealed Authorization or signing secret.
	origLink, err := f.g.WakeLink(ctx, ownerID, inbox, "My Bot", "http://127.0.0.1:1/agent-hook", "Bearer agent-secret-token", "whsec_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
	if err != nil {
		t.Fatal(err)
	}
	origCode := strings.TrimPrefix(origLink.Link, "aide://wake?code=")
	res, err := f.g.SetWake(ctx, ownerID, &relayv1.SetWakeRequest{Code: origCode, Url: otherHook.URL})
	if err != nil {
		t.Fatal(err)
	}
	if v, _ := gotAuth.Load().(string); v != "" {
		t.Fatalf("agent Authorization leaked to edited URL: %q", v)
	}
	if res.SigningSecret == "" {
		t.Fatal("expected a freshly generated signing secret when owner replaced URL")
	}

	// 3. CheckWake and ClearWake must normalize name ("My Bot" -> "my-bot").
	statusCode.Store(http.StatusServiceUnavailable)
	chk, err := f.g.CheckWake(ctx, ownerID, inbox, "My Bot")
	if err != nil {
		t.Fatal(err)
	}
	if chk.Wake.State != "failing" || chk.Wake.Failures != 1 {
		t.Fatalf("after 503 CheckWake: state=%q failures=%d", chk.Wake.State, chk.Wake.Failures)
	}
	st := f.g.doorbellStatus(ctx, conns[0], "my-bot")
	if st["doorbell"] != "failing" {
		t.Fatalf("doorbellStatus on failing = %v, want failing", st)
	}

	// 4. Transition failing -> broken (401) must clear Failures and preserve FailStep in SQLite.
	statusCode.Store(http.StatusUnauthorized)
	chk, err = f.g.CheckWake(ctx, ownerID, inbox, "My Bot")
	if err != nil {
		t.Fatal(err)
	}
	if chk.Wake.State != "broken" || chk.Wake.Failures != 0 || chk.Wake.Step != "http" {
		t.Fatalf("after 401 CheckWake: %+v", chk.Wake)
	}
	// Reload from SQLite to confirm FailStep survived PutDoorbell with Failures == 0.
	reloaded, err := f.g.doorbells.GetDoorbell(ctx, ownerID, inbox, "my-bot")
	if err != nil || reloaded == nil || reloaded.FailStep != "http" {
		t.Fatalf("reloaded FailStep = %v (err=%v)", reloaded, err)
	}

	// 5. Transition broken -> transient failure (503) must clear Broken and report state="failing".
	statusCode.Store(http.StatusServiceUnavailable)
	chk, err = f.g.CheckWake(ctx, ownerID, inbox, "My Bot")
	if err != nil {
		t.Fatal(err)
	}
	if chk.Wake.State != "failing" {
		t.Fatalf("broken -> 503 CheckWake state = %q, want failing", chk.Wake.State)
	}

	// 6. SetWake with keep=true on 503 saves as failing (not permanently broken) and preserves FailStep.
	if err := f.g.ClearWake(ctx, ownerID, inbox, "My Bot"); err != nil {
		t.Fatal(err)
	}
	kept, err := f.g.SetWake(ctx, ownerID, &relayv1.SetWakeRequest{ClientId: inbox, Name: "My Bot", Url: otherHook.URL, Keep: true})
	if err != nil {
		t.Fatal(err)
	}
	if kept.Wake == nil || kept.Wake.State != "failing" || kept.Wake.Step != "http" {
		t.Fatalf("keep=true on 503: %+v", kept.Wake)
	}

	// 7. SQLBackend.Sweep cleans expired wake links; OwnerGone removes live wake links.
	f.clock.add(wakeLinkTTL + time.Minute)
	if err := f.g.db.(*SQLBackend).Sweep(ctx, f.clock.now()); err != nil {
		t.Fatal(err)
	}
	if left, err := f.g.doorbells.ListWakeLinks(ctx, ownerID, time.Time{}); err != nil || len(left) != 0 {
		t.Fatalf("expired wake links not swept: %v %v", left, err)
	}
	if _, err := f.g.WakeLink(ctx, ownerID, inbox, "", otherHook.URL, "", ""); err != nil {
		t.Fatal(err)
	}
	f.g.OwnerGone(ctx, ownerID)
	if left, err := f.g.doorbells.ListWakeLinks(ctx, ownerID, time.Time{}); err != nil || len(left) != 0 {
		t.Fatalf("OwnerGone left wake links behind: %v %v", left, err)
	}
}
