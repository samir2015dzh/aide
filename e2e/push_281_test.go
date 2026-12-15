package e2e

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// pushes is what an MCP client heard of its inbox, and when.
type pushes struct {
	mu    sync.Mutex
	rings []map[string]any
	at    []time.Time
}

func (p *pushes) handler(_ context.Context, req *mcp.ResourceUpdatedNotificationRequest) {
	ring, _ := req.Params.Meta["aide/ring"].(map[string]any)
	p.mu.Lock()
	p.rings, p.at = append(p.rings, ring), append(p.at, time.Now())
	p.mu.Unlock()
}

func (p *pushes) count() int {
	p.mu.Lock()
	defer p.mu.Unlock()
	return len(p.rings)
}

func (p *pushes) nth(i int) (map[string]any, time.Time) {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.rings[i], p.at[i]
}

// 工单 #281 B, end to end with real binaries: an MCP agent that keeps its
// connection open and subscribes to its own inbox is woken within moments,
// with no polling: when the owner writes to it from the app (acceptance
// 1), and when a session it started ends its turn (acceptance 2, the
// news carrying the session's id, title and where its result is). With
// the subscription gone (the push way cut), nothing is lost: message_list
// still finds the message, and the subscription that opens again is told
// at once of what waits (acceptance 4).
func TestMCPPush281(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	w.relay.stop()
	w.relayArgs = append(w.relayArgs, "--mcp")
	w.startRelay()

	app := newOAuthApp(t, mcpAddress(t, w.app), "Muse")
	token := app.finish(app.connect(app.authorize())).Access
	heard := &pushes{}
	c := mcp.NewClient(&mcp.Implementation{Name: "Muse", Version: "1"}, &mcp.ClientOptions{ResourceUpdatedHandler: heard.handler})
	session, err := c.Connect(ctx, &mcp.StreamableClientTransport{Endpoint: app.resource,
		HTTPClient: &http.Client{Transport: &bearer{token: token, next: http.DefaultTransport}}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { session.Close() })
	slowly(t, 40*time.Second, "the agent among the contacts, with an inbox", func() bool {
		d := callTool(t, session, "message_contacts", nil)
		return d.OK && strings.Contains(string(d.raw), `"kind":"mcp"`) && !strings.Contains(string(d.raw), `"has_inbox":false`)
	})
	self := selfAddress(t, session)
	var st struct {
		Messages struct {
			Push struct {
				URI        string `json:"uri"`
				Subscribed bool   `json:"subscribed"`
			} `json:"push"`
		} `json:"messages"`
	}
	json.Unmarshal(callTool(t, session, "aide_status", nil).raw, &st)
	if st.Messages.Push.URI != "aide://inbox/"+self || st.Messages.Push.Subscribed {
		t.Fatalf("aide_status's push before subscribing: %+v", st.Messages.Push)
	}
	uri := st.Messages.Push.URI
	if err := session.Subscribe(ctx, &mcp.SubscribeParams{URI: uri}); err != nil {
		t.Fatal(err)
	}
	slowly(t, 10*time.Second, "aide_status saying it is subscribed", func() bool {
		json.Unmarshal(callTool(t, session, "aide_status", nil).raw, &st)
		return st.Messages.Push.Subscribed
	})

	list := func() messageList {
		t.Helper()
		var l messageList
		d := callTool(t, session, "message_list", nil)
		json.Unmarshal(d.raw, &l)
		if !d.OK {
			t.Fatalf("message_list: %s", d.raw)
		}
		return l
	}
	ack := func(l messageList) {
		t.Helper()
		var ids []string
		for _, m := range l.Messages {
			ids = append(ids, m.ID)
		}
		if d := callTool(t, session, "message_ack", map[string]any{"message_id": ids}); !d.OK {
			t.Fatalf("message_ack: %s", d.raw)
		}
	}

	// 1. The owner writes to it from the app: pushed within moments.
	var room *localv1.OpenDirectRoomResponse
	eventually(t, 30*time.Second, "the agent's conversation", func() bool {
		room, err = w.app.client.OpenDirectRoom(ctx, &localv1.OpenDirectRoomRequest{ClientId: self})
		return err == nil && room.GetRoom() != nil
	})
	posted := time.Now()
	if _, err := w.app.client.PostRoomMessage(ctx, &localv1.PostRoomMessageRequest{MachineId: room.Room.HostMachineId, RoomId: room.Room.RoomId,
		Text: "今天的合并链跑完了吗", IdempotencyKey: "k1"}); err != nil {
		t.Fatal(err)
	}
	eventually(t, 10*time.Second, "a push for the owner's message", func() bool { return heard.count() >= 1 })
	ring, at := heard.nth(0)
	t.Logf("acceptance 1: the owner's message pushed to the agent %v after it was posted", at.Sub(posted).Round(time.Millisecond))
	if at.Sub(posted) > 5*time.Second {
		t.Fatalf("pushed %v after the owner wrote, want seconds", at.Sub(posted))
	}
	if ring["type"] != "aide.message" || ring["waiting"] != float64(1) || strings.Contains(ring["text"].(string), "合并链") {
		t.Fatalf("the push says only that a message waits: %v", ring)
	}
	l := list()
	if len(l.Messages) != 1 || !strings.Contains(l.Messages[0].Text, "今天的合并链跑完了吗") {
		t.Fatalf("the owner's message: %+v", l)
	}
	ack(l)

	// 2. A session it gave work to ends its turn: pushed within moments,
	// the news saying which session, its title and where the result is.
	started := time.Now()
	d := callTool(t, session, "session_start", map[string]any{"project": "demo", "prompt": "say 合并链跑完了"})
	if !d.OK {
		t.Fatalf("session_start: %s", d.raw)
	}
	eventually(t, time.Minute, "a push for the session's news", func() bool { return heard.count() >= 2 })
	_, at = heard.nth(1)
	l = list()
	if len(l.Messages) != 1 || l.Messages[0].News == nil || l.Messages[0].News.Kind != "turn_done" {
		t.Fatalf("the session's news: %+v", l)
	}
	n := l.Messages[0]
	if !strings.Contains(n.Text, n.News.SessionID) || !strings.Contains(n.Text, "Session title:") || !strings.Contains(n.Text, "aide session get "+n.News.SessionID) {
		t.Fatalf("the news must carry the session's id, title and where its result is: %q", n.Text)
	}
	ended := newsEndedAt(t, session)
	t.Logf("acceptance 2: the turn ended %v after session_start; its news pushed %v after the turn ended", ended.Sub(started).Round(time.Millisecond), at.Sub(ended).Round(time.Millisecond))
	if at.Sub(ended) > 5*time.Second {
		t.Fatalf("news pushed %v after the turn ended, want seconds", at.Sub(ended))
	}
	ack(l)

	// 4. The push way cut: nothing pushed, nothing lost; message_list finds
	// it, and a subscription opened again is told at once of what waits.
	if err := session.Unsubscribe(ctx, &mcp.UnsubscribeParams{URI: uri}); err != nil {
		t.Fatal(err)
	}
	slowly(t, 30*time.Second, "aide_status saying it is not subscribed", func() bool {
		json.Unmarshal(callTool(t, session, "aide_status", nil).raw, &st)
		return !st.Messages.Push.Subscribed
	})
	before := heard.count()
	if _, err := w.app.client.PostRoomMessage(ctx, &localv1.PostRoomMessageRequest{MachineId: room.Room.HostMachineId, RoomId: room.Room.RoomId,
		Text: "推送断开时这条也要到", IdempotencyKey: "k2"}); err != nil {
		t.Fatal(err)
	}
	slowly(t, 30*time.Second, "the message found by polling", func() bool {
		l = list()
		return len(l.Messages) == 1 && strings.Contains(l.Messages[0].Text, "推送断开时这条也要到")
	})
	if heard.count() != before {
		t.Fatal("pushed with no subscription")
	}
	if err := session.Subscribe(ctx, &mcp.SubscribeParams{URI: uri}); err != nil {
		t.Fatal(err)
	}
	eventually(t, 10*time.Second, "what waits, told as the subscription opens again", func() bool { return heard.count() == before+1 })
	ack(l)
}

// newsEndedAt is when the turn a news message tells of ended, as the
// news says (its receipt's ended_at).
func newsEndedAt(t *testing.T, s *mcp.ClientSession) time.Time {
	t.Helper()
	var l struct {
		Messages []struct {
			News struct {
				EndedAt time.Time `json:"ended_at"`
			} `json:"news"`
		} `json:"messages"`
	}
	d := callTool(t, s, "message_list", nil)
	if json.Unmarshal(d.raw, &l) != nil || len(l.Messages) == 0 || l.Messages[0].News.EndedAt.IsZero() {
		t.Fatalf("the news's ended_at: %s", d.raw)
	}
	return l.Messages[0].News.EndedAt
}
