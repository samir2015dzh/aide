package mcpgw

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"log/slog"
	"net/http"
	"strings"
	"sync"
	"testing"

	"connectrpc.com/connect"

	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
)

type lockedBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (l *lockedBuffer) Write(p []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.b.Write(p)
}

func (l *lockedBuffer) String() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.b.String()
}

func hookPost(t *testing.T, url string, header map[string]string, body []byte) (int, http.Header, map[string]any) {
	t.Helper()
	req, _ := http.NewRequest(http.MethodPost, url, bytes.NewReader(body))
	for k, v := range header {
		req.Header.Set(k, v)
	}
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	var out map[string]any
	json.NewDecoder(res.Body).Decode(&out)
	return res.StatusCode, res.Header, out
}

// 工单 #281 A: a hook's endpoint checks a request before anything else
// happens: an unknown hook, a wrong token or signature, a body too large or
// one that says nothing, and more than hookRate a minute, are each turned
// away with what is wrong; a token or secret is never logged. (Delivery to
// a machine is in e2e TestHooks281.)
func TestHookEndpoint(t *testing.T) {
	logs := &lockedBuffer{}
	f := newFixture(t, func(c *Config) { c.Logger = slog.New(slog.NewTextHandler(logs, nil)) })
	ctx := context.Background()
	owner := f.g.cfg.Relay.SingleOwner()
	token := "aidehk_" + strings.Repeat("t", 43)
	sum := sha256.Sum256([]byte(token))
	const id, ghID = "hk_01jf0000000000000000000000", "hk_01jf0000000000000000000001"
	res, err := f.g.RegisterHook(ctx, owner, "m_one", &relayv1.RegisterHookRequest{HookId: id, Kind: "generic", TokenSha256: sum[:], Name: "deploys"})
	if err != nil {
		t.Fatal(err)
	}
	if res.Url != f.srv.URL+"/hooks/"+id {
		t.Fatalf("the hook's URL: %s", res.Url)
	}
	secret := strings.Repeat("s", 40)
	if _, err := f.g.RegisterHook(ctx, owner, "m_one", &relayv1.RegisterHookRequest{HookId: ghID, Kind: "github", Secret: secret}); err != nil {
		t.Fatal(err)
	}

	// What RegisterHook refuses.
	for _, bad := range []*relayv1.RegisterHookRequest{
		{HookId: "hk_short", Kind: "generic", TokenSha256: sum[:]},
		{HookId: "hk_01jf0000000000000000000002", Kind: "generic", TokenSha256: sum[:], Secret: token},
		{HookId: "hk_01jf0000000000000000000002", Kind: "github", Secret: "short"},
		{HookId: "hk_01jf0000000000000000000002", Kind: "slack", Secret: secret},
	} {
		if _, err := f.g.RegisterHook(ctx, owner, "m_one", bad); connect.CodeOf(err) != connect.CodeInvalidArgument {
			t.Errorf("RegisterHook(%v): %v", bad, err)
		}
	}
	// Another machine's hook is not this one's to replace, remove or test.
	if _, err := f.g.RegisterHook(ctx, owner, "m_two", &relayv1.RegisterHookRequest{HookId: id, Kind: "generic", TokenSha256: make([]byte, 32)}); connect.CodeOf(err) != connect.CodeAlreadyExists {
		t.Fatalf("another machine's hook replaced: %v", err)
	}
	if err := f.g.RemoveHook(ctx, owner, "m_two", id); err != nil {
		t.Fatal(err)
	}
	if h, _ := f.g.hooks.GetHook(ctx, id); h == nil {
		t.Fatal("another machine removed the hook")
	}
	if _, err := f.g.TestHook(ctx, owner, "m_two", id); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("another machine tested the hook: %v", err)
	}

	url := f.srv.URL + "/hooks/" + id
	auth := map[string]string{"Authorization": "Bearer " + token, "Content-Type": "application/json"}
	for _, c := range []struct {
		what   string
		url    string
		header map[string]string
		body   string
		status int
	}{
		{"no such hook", f.srv.URL + "/hooks/hk_01jf0000000000000000000009", auth, `{"message":"x"}`, 404},
		{"not a hook's id", f.srv.URL + "/hooks/nope", auth, `{"message":"x"}`, 404},
		{"no token", url, map[string]string{"Content-Type": "application/json"}, `{"message":"x"}`, 401},
		{"a token in the URL", url + "?token=" + token, map[string]string{"Content-Type": "application/json"}, `{"message":"x"}`, 401},
		{"a wrong token", url, map[string]string{"Authorization": "Bearer aidehk_wrong"}, `{"message":"x"}`, 401},
		{"too large", url, auth, `{"message":"` + strings.Repeat("x", maxGenericBody) + `"}`, 413},
		{"not JSON", url, auth, `{"message":`, 400},
		{"nothing to say", url, auth, `{"title":"only a title"}`, 400},
		{"empty", url, map[string]string{"Authorization": "Bearer " + token, "Content-Type": "text/plain"}, "  ", 400},
		// Let in, but the machine never connected: no inbox to seal to.
		{"no machine", url, auth, `{"message":"hello"}`, 503},
	} {
		st, _, out := hookPost(t, c.url, c.header, []byte(c.body))
		if st != c.status {
			t.Errorf("%s: %d %v, want %d", c.what, st, out, c.status)
		}
	}

	// GitHub: the signature over the body, with the hook's secret.
	ghURL := f.srv.URL + "/hooks/" + ghID
	ping := []byte(`{"zen":"Design for failure.","repository":{"full_name":"acme/app"}}`)
	sign := func(key string, body []byte) string {
		m := hmac.New(sha256.New, []byte(key))
		m.Write(body)
		return "sha256=" + hex.EncodeToString(m.Sum(nil))
	}
	for _, c := range []struct {
		what   string
		header map[string]string
		status int
	}{
		{"no signature", map[string]string{"X-GitHub-Event": "ping"}, 401},
		{"signed with another secret", map[string]string{"X-GitHub-Event": "ping", "X-Hub-Signature-256": sign("other-secret-other-secret", ping)}, 401},
		{"no event", map[string]string{"X-Hub-Signature-256": sign(secret, ping)}, 400},
		{"signed", map[string]string{"X-GitHub-Event": "ping", "X-GitHub-Delivery": "d1", "X-Hub-Signature-256": sign(secret, ping)}, 503},
	} {
		if st, _, out := hookPost(t, ghURL, c.header, ping); st != c.status {
			t.Errorf("GitHub, %s: %d %v, want %d", c.what, st, out, c.status)
		}
	}

	// A receipt is asked with the hook's token.
	rq, _ := http.NewRequest(http.MethodGet, url+"/receipts/msg_01jf0000000000000000000000", nil)
	if r, err := http.DefaultClient.Do(rq); err != nil || r.StatusCode != 401 {
		t.Fatalf("a receipt without the token: %v %v", r, err)
	}
	rq.Header.Set("Authorization", "Bearer "+token)
	if r, err := http.DefaultClient.Do(rq); err != nil || r.StatusCode != 404 {
		t.Fatalf("no such receipt: %v %v", r, err)
	}

	// More than hookRate a minute: 429, Retry-After.
	limited := false
	for range hookRate + 5 {
		st, h, _ := hookPost(t, url, auth, []byte(`{"message":"again"}`))
		if st == http.StatusTooManyRequests {
			limited = h.Get("Retry-After") == "60"
			break
		}
	}
	if !limited {
		t.Fatal("no 429 with Retry-After past the hook's rate")
	}

	if s := logs.String(); strings.Contains(s, token) || strings.Contains(s, secret) {
		t.Fatal("a hook's token or secret in the logs")
	}
	// Removed: its URL answers 404.
	if err := f.g.RemoveHook(ctx, owner, "m_one", id); err != nil {
		t.Fatal(err)
	}
	if st, _, _ := hookPost(t, url, auth, []byte(`{"message":"x"}`)); st != 404 {
		t.Fatalf("a removed hook: %d", st)
	}
}

// What a generic request and GitHub's events read as in the chat.
func TestHookEventText(t *testing.T) {
	ev, err := genericEvent("application/json; charset=utf-8", "", []byte(`{"title":"Deploy","message":"line 1\nline 2","event":"deploy.done","url":"https://ci.example/1"}`))
	if err != nil || ev.event != "deploy.done" || ev.text != "**Deploy**\n\nline 1\nline 2\n\nhttps://ci.example/1" {
		t.Fatalf("generic JSON: %+v %v", ev, err)
	}
	if ev, err := genericEvent("text/plain", "alert", []byte(" disk full \n")); err != nil || ev.text != "disk full" || ev.event != "alert" {
		t.Fatalf("generic text: %+v %v", ev, err)
	}
	if _, err := genericEvent("application/json", "", []byte(`{"message":"x","url":"javascript:alert(1)"}`)); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct{ event, body, want string }{
		{"ping", `{"zen":"Speak like a human.","hook":{"type":"Repository","id":9,"events":["push"]},"repository":{"full_name":"a/b"}}`, "GitHub webhook connected (ping). Speak like a human.\nHook 9, events: push"},
		{"push", `{"ref":"refs/heads/main","compare":"https://github.com/a/b/compare/x...y","pusher":{"name":"ann"},"commits":[{"id":"abcdef1234","message":"Fix it\n\nbody"}],"repository":{"full_name":"a/b"}}`, "ann pushed 1 commit(s) to main\n- abcdef1 Fix it\nhttps://github.com/a/b/compare/x...y"},
		{"pull_request", `{"action":"closed","pull_request":{"number":3,"merged":true,"title":"T","html_url":"https://github.com/a/b/pull/3"},"sender":{"login":"bo"}}`, "PR #3 merged by bo: T\nhttps://github.com/a/b/pull/3"},
		{"issue_comment", `{"action":"created","issue":{"number":4,"title":"Bug"},"comment":{"body":"me too","html_url":"https://github.com/a/b/issues/4#c"},"sender":{"login":"cy"}}`, "cy commented on #4: Bug\n> me too\nhttps://github.com/a/b/issues/4#c"},
		{"workflow_run", `{"action":"completed","workflow_run":{"name":"CI","conclusion":"failure","head_branch":"main","display_title":"Fix it","html_url":"https://github.com/a/b/actions/runs/1"}}`, "Workflow CI failure on main: Fix it\nhttps://github.com/a/b/actions/runs/1"},
		{"star", `{"action":"created","sender":{"login":"di"}}`, "GitHub event star.created by di"},
	} {
		ev, err := githubEvent(c.event, []byte(c.body))
		if err != nil || !strings.HasSuffix(ev.text, c.want) || !strings.HasPrefix(ev.text, "**GitHub · "+c.event) {
			t.Errorf("%s: %q %v\nwant it to end %q", c.event, ev.text, err, c.want)
		}
	}
}
