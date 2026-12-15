package mcpgw

import (
	"context"
	"encoding/json"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/samir2015dzh/aide/pkg/relay"
)

// pushed is what an MCP client heard of its inbox.
type pushed struct {
	mu    sync.Mutex
	rings []map[string]any
	at    []time.Time
}

func (p *pushed) handler(_ context.Context, req *mcp.ResourceUpdatedNotificationRequest) {
	ring, _ := req.Params.Meta["aide/ring"].(map[string]any)
	p.mu.Lock()
	p.rings = append(p.rings, ring)
	p.at = append(p.at, time.Now())
	p.mu.Unlock()
}

func (p *pushed) count() int {
	p.mu.Lock()
	defer p.mu.Unlock()
	return len(p.rings)
}

func (p *pushed) last() (map[string]any, time.Time) {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.rings[len(p.rings)-1], p.at[len(p.at)-1]
}

// connectPush connects an app whose client hears of its inbox, at the
// protocol version given ("" for the SDK's latest).
func (f *fixture) connectPush(version string, p *pushed) (*mcp.ClientSession, *Connection) {
	f.t.Helper()
	redirect := "http://127.0.0.1/callback"
	client := f.register(redirect)
	code := f.browser().consentCode(client, redirect)
	st, tok := f.token(url.Values{"grant_type": {"authorization_code"}, "code": {code}, "redirect_uri": {redirect}, "client_id": {client}, "code_verifier": {verifier}})
	if st != http.StatusOK {
		f.t.Fatalf("token: %d %v", st, tok)
	}
	c := mcp.NewClient(&mcp.Implementation{Name: "pushed", Version: "1"}, &mcp.ClientOptions{ResourceUpdatedHandler: p.handler})
	s, err := c.Connect(context.Background(), &mcp.StreamableClientTransport{Endpoint: f.srv.URL + "/mcp",
		HTTPClient: &http.Client{Transport: bearerTransport{tok["access_token"].(string)}}}, &mcp.ClientSessionOptions{ProtocolVersion: version})
	if err != nil {
		f.t.Fatal(err)
	}
	f.t.Cleanup(func() { s.Close() })
	conns, _ := f.g.Connections(context.Background(), "a1")
	var conn *Connection
	for _, l := range conns {
		if cc, _ := f.g.db.GetConnection(context.Background(), l.ID); cc != nil && cc.Live() && (conn == nil || cc.CreatedAt.After(conn.CreatedAt)) {
			conn = cc
		}
	}
	if conn == nil {
		f.t.Fatal("no live connection")
	}
	return s, conn
}

func pushURIOf(t *testing.T, s *mcp.ClientSession) string {
	t.Helper()
	res, err := s.CallTool(context.Background(), &mcp.CallToolParams{Name: "aide_status"})
	if err != nil {
		t.Fatal(err)
	}
	var d struct {
		Messages struct {
			Push struct {
				URI        string `json:"uri"`
				Subscribed bool   `json:"subscribed"`
			} `json:"push"`
		} `json:"messages"`
	}
	if json.Unmarshal([]byte(res.Content[0].(*mcp.TextContent).Text), &d) != nil || d.Messages.Push.URI == "" {
		t.Fatalf("aide_status says no push address: %s", res.Content[0].(*mcp.TextContent).Text)
	}
	return d.Messages.Push.URI
}

func waitFor(t *testing.T, what string, d time.Duration, cond func() bool) {
	t.Helper()
	for deadline := time.Now().Add(d); !cond(); time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
	}
}

// An agent that keeps its MCP connection open subscribes to its own inbox
// and hears of a message within moments of it landing (工单 #281 B): the
// ring's body, never what the message says. What already waits is told as
// the subscription opens; another agent's inbox is refused; and a burst is
// one push, told how many wait.
func TestInboxPush(t *testing.T) {
	f := newFixture(t, nil)
	ctx := context.Background()
	p := &pushed{}
	s, conn := f.connectPush("", p)
	uri := pushURIOf(t, s)
	inbox := aideClientID(conn)
	if uri != "aide://inbox/"+inbox {
		t.Fatalf("push address %q, want the agent's own inbox", uri)
	}
	owner := conn.OwnerID
	put := func(id string, ring *string) time.Time {
		t.Helper()
		if err := f.g.cfg.Relay.Store().PutMessage(owner, relay.Message{ID: id, Inbox: inbox, Sealed: []byte("sealed"), ReceivedAt: time.Now(),
			ExpiresAt: time.Now().Add(time.Hour), Ring: ring}); err != nil {
			t.Fatal(err)
		}
		at := time.Now()
		f.g.onMessage(owner, inbox, ring) // the post office's message hook
		return at
	}

	// Another's inbox: refused.
	s.Subscribe(ctx, &mcp.SubscribeParams{URI: "aide://inbox/c_someoneelse"}) // a listen: its refusal comes on the stream
	time.Sleep(300 * time.Millisecond)
	if f.g.Subscribed(owner, "c_someoneelse") || f.g.Subscribed(owner, inbox) {
		t.Fatal("subscribing to another agent's inbox must be refused")
	}
	// A message waits before it subscribes: told as it opens.
	put("msg_01", nil)
	if err := s.Subscribe(ctx, &mcp.SubscribeParams{URI: uri}); err != nil {
		t.Fatal(err)
	}
	waitFor(t, "what waited, told on subscribing", 5*time.Second, func() bool { return p.count() == 1 })
	ring, _ := p.last()
	if ring["type"] != "aide.message" || ring["waiting"] != float64(1) || !strings.Contains(ring["text"].(string), "message_list") {
		t.Fatalf("the push must be the ring's body: %v", ring)
	}
	if d := pushURIOf(t, s); d != uri {
		t.Fatal(d)
	}

	// A new message: pushed within moments (after the 2 s gap since the
	// last push, at most).
	time.Sleep(pushGap)
	sent := put("msg_02", nil)
	waitFor(t, "a push for a new message", 5*time.Second, func() bool { return p.count() == 2 })
	ring, at := p.last()
	if lat := at.Sub(sent); lat > time.Second {
		t.Fatalf("pushed %v after the message landed, want well under a second", lat)
	} else {
		t.Logf("pushed %v after the message landed", lat)
	}
	if ring["waiting"] != float64(2) {
		t.Fatalf("two wait: %v", ring)
	}

	// A burst: one push, after the gap, telling how many.
	put("msg_03", nil)
	put("msg_04", nil)
	put("msg_05", nil)
	waitFor(t, "the burst's push", 5*time.Second, func() bool { return p.count() >= 3 })
	time.Sleep(pushGap + 500*time.Millisecond)
	if n := p.count(); n != 3 {
		t.Fatalf("a burst of three pushed %d times, want once", n-2)
	}
	if ring, _ = p.last(); ring["waiting"] != float64(5) {
		t.Fatalf("five wait: %v", ring)
	}

	// Taken meanwhile and still more than told: the loop tells only what is
	// new. Nothing new: nothing pushed by the loop.
	f.g.pushAgainDue()
	time.Sleep(pushGap + 200*time.Millisecond)
	if n := p.count(); n != 3 {
		t.Fatalf("the loop pushed with nothing new: %d", n)
	}
	// A message another node took in (no hook here): the loop tells it.
	f.g.cfg.Relay.Store().PutMessage(owner, relay.Message{ID: "msg_06", Inbox: inbox, Sealed: []byte("sealed"), ReceivedAt: time.Now(), ExpiresAt: time.Now().Add(time.Hour)})
	f.g.pushAgainDue()
	waitFor(t, "the loop's push", 5*time.Second, func() bool { return p.count() == 4 })
	// Still waiting 15 minutes on: told again, as rings are.
	f.clock.add(16 * time.Minute)
	f.g.pushAgainDue()
	waitFor(t, "the push again after 15 minutes", 5*time.Second, func() bool { return p.count() == 5 })

	// Reading the inbox says how many wait, and nothing of what.
	res, err := s.ReadResource(ctx, &mcp.ReadResourceParams{URI: uri})
	if err != nil || len(res.Contents) != 1 || !strings.Contains(res.Contents[0].Text, `"waiting":6`) {
		t.Fatalf("reading the inbox: %+v %v", res, err)
	}
	if _, err := s.ReadResource(ctx, &mcp.ReadResourceParams{URI: "aide://inbox/c_someoneelse"}); err == nil {
		t.Fatal("reading another's inbox must be refused")
	}

	// Unsubscribed: no more pushes, and aide_status says so.
	if err := s.Unsubscribe(ctx, &mcp.UnsubscribeParams{URI: uri}); err != nil {
		t.Fatal(err)
	}
	waitFor(t, "the subscription to end", 5*time.Second, func() bool { return !f.g.Subscribed(owner, inbox) })
	put("msg_07", nil)
	time.Sleep(pushGap + 500*time.Millisecond)
	if n := p.count(); n != 5 {
		t.Fatalf("pushed after unsubscribing: %d", n)
	}
}

// A name under an agent subscribes to its own messages: a message to it is
// pushed to it and to the agent's own subscription; one to another name
// only to the agent's own.
func TestInboxPushNames(t *testing.T) {
	f := newFixture(t, nil)
	ctx := context.Background()
	own := &pushed{}
	s1, conn := f.connectPush("", own)
	inbox := aideClientID(conn)
	if err := s1.Subscribe(ctx, &mcp.SubscribeParams{URI: inboxURI(inbox, "")}); err != nil {
		t.Fatal(err)
	}
	// A bot of the same connection, under its name.
	if err := s1.Subscribe(ctx, &mcp.SubscribeParams{URI: inboxURI(inbox, "tech-demos")}); err != nil {
		t.Fatal(err)
	}
	waitFor(t, "both subscribed", 5*time.Second, func() bool {
		return f.g.pushStatus(conn, "tech-demos")["subscribed"] == true && f.g.pushStatus(conn, "")["subscribed"] == true
	})
	name := "tech-demos"
	f.g.cfg.Relay.Store().PutMessage(conn.OwnerID, relay.Message{ID: "msg_1", Inbox: inbox, Sealed: []byte("x"), ReceivedAt: time.Now(), ExpiresAt: time.Now().Add(time.Hour), Ring: &name})
	f.g.onMessage(conn.OwnerID, inbox, &name)
	waitFor(t, "pushes to the name and to the agent", 5*time.Second, func() bool { return own.count() == 2 })
	var sawName bool
	own.mu.Lock()
	for _, r := range own.rings {
		if r["as"] == "tech-demos" && r["waiting"] == float64(1) {
			sawName = true
		}
	}
	own.mu.Unlock()
	if !sawName {
		t.Fatalf("the name's push must name it: %v", own.rings)
	}
	if _, _, err := parseInboxURI("aide://inbox/c_x?as=" + strings.Repeat("x", 80)); err == nil {
		t.Fatal("a name over 40 characters is no name")
	}
}

// An older client's subscription would live in a session this gateway
// doesn't keep: refused, saying what works.
func TestInboxPushOlderClient(t *testing.T) {
	f := newFixture(t, nil)
	p := &pushed{}
	s, conn := f.connectPush("2025-11-25", p)
	err := s.Subscribe(context.Background(), &mcp.SubscribeParams{URI: inboxURI(aideClientID(conn), "")})
	if err == nil || !strings.Contains(err.Error(), "2026-07-28") || f.g.Subscribed(conn.OwnerID, aideClientID(conn)) {
		t.Fatalf("an older client's subscription: %v", err)
	}
}
