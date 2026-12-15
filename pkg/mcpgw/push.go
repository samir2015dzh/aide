package mcpgw

import (
	"context"
	"encoding/json"
	"fmt"
	"net/url"
	"strings"
	"sync"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/samir2015dzh/aide/pkg/identity"
)

// Pushing a ring over the agent's own MCP connection (工单 #281 B): an
// agent that keeps its MCP connection open subscribes to its inbox, a
// resource, and is told the moment a message lands there, as a doorbell's
// ring tells a webhook. It is the doorbell's second way to ring, not a
// system of its own: the same trigger (the post office's message hook,
// onMessage), the same body (ringBody: who, how many, how to read, never
// what they say), and the same promise that nothing is lost when a push
// is: messages wait in the inbox until acknowledged, a subscription that
// opens is told at once of what already waits, and the loop tells again
// what still waits after 15 minutes and an hour, as rings do. Polling
// message_list stays the floor under it.
//
// The subscription is MCP's own: subscriptions/listen with
// resourceSubscriptions (2026-07-28 and later, SEP-2575: one long-lived
// request whose answer streams the notifications, so a stateless gateway
// can serve it), notifications/resources/updated carrying the ring in its
// _meta. Each agent subscribes to its own inbox's address,
// aide://inbox/<client id> (aide://inbox/<client id>?as=<name> for a name
// under it); aide_status says which. Another agent's inbox is refused.

const inboxURIScheme = "aide://inbox/"

// pushProtocol is the MCP version whose subscriptions a stateless gateway
// can serve (SEP-2575).
const pushProtocol = "2026-07-28"

// inboxURI is the resource of an agent's inbox, or of a name under it.
func inboxURI(clientID, name string) string {
	u := inboxURIScheme + clientID
	if name != "" {
		u += "?as=" + url.QueryEscape(name)
	}
	return u
}

// parseInboxURI is the agent and name an inbox's resource names.
func parseInboxURI(uri string) (clientID, name string, err error) {
	rest, ok := strings.CutPrefix(uri, inboxURIScheme)
	if !ok {
		return "", "", fmt.Errorf("not an inbox: %q", uri)
	}
	clientID, query, _ := strings.Cut(rest, "?")
	if !strings.HasPrefix(clientID, "c_") || strings.ContainsAny(clientID, "/#") {
		return "", "", fmt.Errorf("not an inbox: %q", uri)
	}
	if query != "" {
		q, err := url.ParseQuery(query)
		if err != nil {
			return "", "", fmt.Errorf("not an inbox: %q", uri)
		}
		if name, err = wakeName(q.Get("as")); err != nil {
			return "", "", err
		}
	}
	return clientID, name, nil
}

// pushes is what this node knows of the inboxes subscribed on it.
type pushes struct {
	mu   sync.Mutex
	subs map[string]*pushSub // by owner and inbox URI
}

type pushSub struct {
	owner, inbox, name, uri string
	open                    int       // subscriptions open on this node
	told                    int       // waiting when last told (0: tell again on any)
	last                    time.Time // last push, by the gateway's clock
	lastReal                time.Time // and by this process's, for pushGap
	again                   int       // pushes since the last new message
	pending                 bool      // a push waits for pushGap
	opened                  time.Time
}

// pushGap: pushes to one inbox are at least this far apart, so a burst of
// messages is one push, told how many wait.
const pushGap = 2 * time.Second

func pushKey(owner, uri string) string { return owner + "\x00" + uri }

// subscribeInbox is the gateway's SubscribeHandler: an agent subscribes to
// its own inbox only.
func (g *Gateway) subscribeInbox(ctx context.Context, req *mcp.SubscribeRequest) error {
	// Before 2026-07-28 a subscription lives in a session, and this gateway
	// keeps none (each request is its own): it would hear nothing. Said so,
	// with the way that works.
	if ip := req.Session.InitializeParams(); ip == nil || ip.ProtocolVersion < pushProtocol {
		return fmt.Errorf("subscribing to your inbox needs MCP %s or later (subscriptions/listen); with an older client, wait on message_list (wait=true) or set up a doorbell with message_wake", pushProtocol)
	}
	c, err := g.connectionOfExtra(ctx, req.Extra)
	if err != nil {
		return err
	}
	client, name, err := parseInboxURI(req.Params.URI)
	if err != nil {
		return err
	}
	if client != aideClientID(c) {
		return fmt.Errorf("an agent subscribes to its own inbox only: %s", inboxURI(aideClientID(c), name))
	}
	p := &g.push
	key := pushKey(c.OwnerID, req.Params.URI)
	p.mu.Lock()
	if p.subs == nil {
		p.subs = map[string]*pushSub{}
	}
	s := p.subs[key]
	if s == nil {
		s = &pushSub{owner: c.OwnerID, inbox: client, name: name, uri: req.Params.URI}
		p.subs[key] = s
	}
	s.open++
	s.opened = g.cfg.Now()
	s.told, s.again = 0, 0 // a new subscription is told what already waits
	p.mu.Unlock()
	g.log.Info("mcp: an inbox subscribed", "owner", c.OwnerID, "inbox", client, "name", name)
	// After the subscription is acknowledged (the SDK records it once this
	// returns): what already waits is told then.
	g.pushSoon(key, pushGap/4)
	return nil
}

func (g *Gateway) unsubscribeInbox(ctx context.Context, req *mcp.UnsubscribeRequest) error {
	// The listen that held it has ended: its context is done, its token
	// still says whose it was.
	c, err := g.connectionOfExtra(context.WithoutCancel(ctx), req.Extra)
	if err != nil {
		return nil // its connection ended: nothing to keep
	}
	p := &g.push
	key := pushKey(c.OwnerID, req.Params.URI)
	p.mu.Lock()
	if s := p.subs[key]; s != nil {
		if s.open--; s.open <= 0 {
			delete(p.subs, key)
		}
	}
	p.mu.Unlock()
	return nil
}

// connectionOfExtra is the connection of a request's token.
func (g *Gateway) connectionOfExtra(ctx context.Context, extra *mcp.RequestExtra) (*Connection, error) {
	var id string
	ti := auth.TokenInfoFromContext(ctx) // a subscription a listen opened carries no Extra
	if extra != nil && extra.TokenInfo != nil {
		ti = extra.TokenInfo
	}
	if ti != nil {
		id, _ = ti.Extra["connection"].(string)
	}
	if id == "" {
		return nil, fmt.Errorf("no connection for this token")
	}
	c, err := g.db.GetConnection(ctx, id)
	if err != nil {
		return nil, err
	}
	if c == nil || !c.Live() {
		return nil, fmt.Errorf("no connection for this token")
	}
	return c, nil
}

// pushFor pushes to the subscriptions a message to inbox and name wakes:
// the name's own, and the agent's own, which hears of every message (as
// its doorbell rings for every name without one).
func (g *Gateway) pushFor(ownerID, inbox, name string) {
	keys := []string{pushKey(ownerID, inboxURI(inbox, ""))}
	if name != "" {
		keys = append(keys, pushKey(ownerID, inboxURI(inbox, name)))
	}
	p := &g.push
	p.mu.Lock()
	var due []string
	for _, k := range keys {
		if s := p.subs[k]; s != nil {
			s.again = 0
			due = append(due, k)
		}
	}
	p.mu.Unlock()
	for _, k := range due {
		g.pushSoon(k, 0)
	}
}

// pushSoon pushes to a subscription after wait, and not within pushGap of
// its last push.
func (g *Gateway) pushSoon(key string, wait time.Duration) {
	p := &g.push
	p.mu.Lock()
	s := p.subs[key]
	if s == nil || s.pending {
		p.mu.Unlock()
		return
	}
	if gap := pushGap - time.Since(s.lastReal); gap > wait {
		wait = gap
	}
	s.pending = true
	p.mu.Unlock()
	time.AfterFunc(wait, func() { g.pushNow(key) })
}

// pushNow tells a subscription how many messages wait for it, if any do.
func (g *Gateway) pushNow(key string) {
	p := &g.push
	p.mu.Lock()
	s := p.subs[key]
	if s == nil {
		p.mu.Unlock()
		return
	}
	s.pending = false
	owner, inbox, name, uri := s.owner, s.inbox, s.name, s.uri
	p.mu.Unlock()
	waiting, as := g.pushWaiting(owner, inbox, name)
	p.mu.Lock()
	if s = p.subs[key]; s != nil {
		if waiting == 0 {
			s.told = 0
		} else {
			s.told, s.last, s.lastReal = waiting, g.cfg.Now(), time.Now()
		}
	}
	p.mu.Unlock()
	if waiting == 0 || s == nil {
		return
	}
	body := ringBody{Type: "aide.message", As: as, Waiting: waiting, Text: ringText(as)}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	params := &mcp.ResourceUpdatedNotificationParams{URI: uri, Meta: mcp.Meta{"aide/ring": body}}
	if err := g.mcpServer.ResourceUpdated(ctx, params); err != nil {
		g.log.Warn("mcp: pushing to an inbox", "owner", owner, "inbox", inbox, "err", err)
		return
	}
	g.log.Info("mcp: pushed a ring", "owner", owner, "inbox", inbox, "name", name, "waiting", waiting)
}

// pushWaiting is how many messages wait for a subscription, and the name
// to read them with: a name's own; for the agent's own, every message (the
// name when they are all for one).
func (g *Gateway) pushWaiting(owner, inbox, name string) (int, string) {
	byName := g.cfg.Relay.RingsWaiting(owner, inbox)
	if name != "" {
		return byName[name], name
	}
	waiting, only := 0, ""
	names := 0
	for n, cnt := range byName {
		if cnt <= 0 {
			continue
		}
		waiting += cnt
		names++
		only = n
	}
	if names == 1 && only != "" {
		if norm, err := identity.NormalizeName(only); err == nil {
			return waiting, norm
		}
	}
	return waiting, ""
}

// pushAgainDue is the loop's look at the subscriptions on this node: one
// whose inbox has more waiting than it was told (a message another node
// took in, or a push that failed) is told now; one whose messages still
// wait is told again after 15 minutes, then an hour, as rings are.
func (g *Gateway) pushAgainDue() {
	p := &g.push
	p.mu.Lock()
	type look struct {
		key, owner, inbox, name string
		told, again             int
		last                    time.Time
	}
	var looks []look
	for k, s := range p.subs {
		if !s.pending {
			looks = append(looks, look{k, s.owner, s.inbox, s.name, s.told, s.again, s.last})
		}
	}
	p.mu.Unlock()
	now := g.cfg.Now()
	for _, l := range looks {
		waiting, _ := g.pushWaiting(l.owner, l.inbox, l.name)
		switch {
		case waiting == 0:
			p.mu.Lock()
			if s := p.subs[l.key]; s != nil {
				s.told, s.again = 0, 0
			}
			p.mu.Unlock()
		case waiting > l.told:
			g.pushSoon(l.key, 0)
		case l.again < len(ringAgain) && now.Sub(l.last) >= ringAgain[l.again]:
			p.mu.Lock()
			if s := p.subs[l.key]; s != nil {
				s.again++
			}
			p.mu.Unlock()
			g.pushSoon(l.key, 0)
		}
	}
}

// pushStatus is what aide_status says of a connection's push: where to
// subscribe, and whether it is subscribed on this node.
func (g *Gateway) pushStatus(c *Connection, name string) map[string]any {
	uri := inboxURI(aideClientID(c), name)
	out := map[string]any{"uri": uri, "subscribed": false}
	p := &g.push
	p.mu.Lock()
	if s := p.subs[pushKey(c.OwnerID, uri)]; s != nil {
		out["subscribed"] = true
		if !s.last.IsZero() {
			out["last_push"] = s.last.UTC().Format(time.RFC3339)
		}
	}
	p.mu.Unlock()
	return out
}

// Subscribed reports whether an agent has its inbox subscribed on this
// node (the owner's screens say it is woken by push).
func (g *Gateway) Subscribed(ownerID, inbox string) bool {
	p := &g.push
	p.mu.Lock()
	defer p.mu.Unlock()
	for _, s := range p.subs {
		if s.owner == ownerID && s.inbox == inbox {
			return true
		}
	}
	return false
}

// readInbox serves an inbox's resource: what its ring would say now.
func (g *Gateway) readInbox(ctx context.Context, req *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
	c, err := g.connectionOfExtra(ctx, req.Extra)
	if err != nil {
		return nil, err
	}
	client, name, err := parseInboxURI(req.Params.URI)
	if err != nil || client != aideClientID(c) {
		return nil, mcp.ResourceNotFoundError(req.Params.URI)
	}
	waiting, as := g.pushWaiting(c.OwnerID, client, name)
	text := "No messages wait for you in Aide."
	if waiting > 0 {
		text = ringText(as)
	}
	b, _ := json.Marshal(ringBody{Type: "aide.inbox", As: as, Waiting: waiting, Text: text})
	return &mcp.ReadResourceResult{Contents: []*mcp.ResourceContents{{URI: req.Params.URI, MIMEType: "application/json", Text: string(b)}}}, nil
}

const inboxResourceDescription = "Your Aide inbox: subscribe to it (subscriptions/listen with resourceSubscriptions, or resources/subscribe) to be told within seconds when messages arrive, as notifications/resources/updated whose _meta \"aide/ring\" says how many wait and how to read them; then call message_list and acknowledge each with message_ack. Use your own inbox's address, which aide_status gives as messages.push.uri (aide://inbox/<your client id>, with ?as=<name> for a bot's own name). Reading it says how many wait."
