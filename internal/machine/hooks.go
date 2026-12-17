package machine

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// Inbound webhooks (工单 #281 A): a hook puts external events into one of
// the rooms this machine hosts, and wakes its members, as the owner's word
// does but read as external data. The machine keeps which room each hook is
// for; the relay serves its endpoint, <relay>/hooks/<hook id>, with what
// checks a request (a token's hash, a GitHub secret), and seals what it lets
// in to this machine's inbox (takeHookEvent). The token or secret is shown
// to the owner once, when made or renewed, and kept nowhere here.

// hookRecord is one hook, as the machine keeps it.
type hookRecord struct {
	ID        string    `json:"id"`
	RoomID    string    `json:"room_id"`
	Name      string    `json:"name"`
	Kind      string    `json:"kind"`
	URL       string    `json:"url"`
	CreatedAt time.Time `json:"created_at"`
	SecretAt  time.Time `json:"secret_at"`
	Hint      string    `json:"hint"`
}

type hookBook struct {
	mu    sync.Mutex
	path  string
	hooks map[string]*hookRecord
	// making: hooks being made, counted as made until they are or are not
	// (工单 #297 #26).
	making int
	// waits: tests the owner asked for, by receipt, told the room's message
	// id once it is in.
	waits map[string]chan string
}

const maxHooks = 50

func (n *Machine) hookBook() *hookBook {
	n.hooksOnce.Do(func() {
		b := &hookBook{path: filepath.Join(n.cfg.DataDir, "hooks.json"), hooks: map[string]*hookRecord{}, waits: map[string]chan string{}}
		if raw, err := os.ReadFile(b.path); err == nil {
			var list []*hookRecord
			if err := json.Unmarshal(raw, &list); err != nil {
				n.log.Warn("hooks", "err", err)
			}
			for _, h := range list {
				b.hooks[h.ID] = h
			}
		}
		n.hooksBook = b
	})
	return n.hooksBook
}

// save writes the hooks down (b.mu held).
func (b *hookBook) save() error {
	list := make([]*hookRecord, 0, len(b.hooks))
	for _, h := range b.hooks {
		list = append(list, h)
	}
	slices.SortFunc(list, func(x, y *hookRecord) int { return x.CreatedAt.Compare(y.CreatedAt) })
	raw, err := json.MarshalIndent(list, "", "  ")
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(b.path), 0o700); err != nil {
		return err
	}
	tmp := b.path + ".tmp"
	if err := os.WriteFile(tmp, raw, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, b.path)
}

func (n *Machine) hookService() (relayv1connect.HookServiceClient, error) {
	n.mu.Lock()
	conn := n.conn
	n.mu.Unlock()
	if conn == nil {
		return nil, reason.New(connect.CodeUnavailable, "machine_offline", "this machine isn't connected to the relay now: hooks are made and checked through it")
	}
	return hookServiceOf(conn)
}

func hookServiceOf(conn *transport.RelayConn) (relayv1connect.HookServiceClient, error) {
	hc, err := conn.Control()
	if err != nil {
		return nil, err
	}
	return relayv1connect.NewHookServiceClient(hc, "http://relay", transport.ClientNoCompression), nil
}

// relayHookErr says what the relay's answer means for the owner.
func relayHookErr(err error) error {
	if connect.CodeOf(err) == connect.CodeUnimplemented {
		return reason.New(connect.CodeFailedPrecondition, "hooks_unsupported", "this relay takes no webhooks: it runs without the MCP gateway (aide-relay --mcp)")
	}
	return err
}

func (h *hookRecord) view() *machinev1.Hook {
	return &machinev1.Hook{HookId: h.ID, RoomId: h.RoomID, Name: h.Name, Kind: h.Kind, Url: h.URL, CreatedAt: timestamppb.New(h.CreatedAt), SecretAt: timestamppb.New(h.SecretAt), SecretHint: h.Hint}
}

// newHookSecret is a hook's token (generic) or secret (GitHub): 256 random
// bits.
func newHookSecret(kind string) string {
	b := make([]byte, 32)
	rand.Read(b)
	if kind == "github" {
		return hex.EncodeToString(b)
	}
	return "aidehk_" + base64.RawURLEncoding.EncodeToString(b)
}

func hint(secret string) string {
	if len(secret) < 4 {
		return "…"
	}
	return "…" + secret[len(secret)-4:]
}

// registerHook tells the relay a hook's checks: its token's hash, or its
// GitHub secret.
func (n *Machine) registerHook(ctx context.Context, h *hookRecord, secret string) (string, error) {
	hs, err := n.hookService()
	if err != nil {
		return "", err
	}
	req := &relayv1.RegisterHookRequest{HookId: h.ID, Kind: h.Kind, Name: h.Name}
	if h.Kind == "github" {
		req.Secret = secret
	} else {
		sum := sha256.Sum256([]byte(secret))
		req.TokenSha256 = sum[:]
	}
	res, err := hs.RegisterHook(ctx, req)
	if err != nil {
		return "", relayHookErr(err)
	}
	return res.Url, nil
}

// unregisterHook has the relay forget a hook, as far as it can.
func (n *Machine) unregisterHook(ctx context.Context, id string) {
	if hs, err := n.hookService(); err == nil {
		if _, err := hs.RemoveHook(ctx, &relayv1.RemoveHookRequest{HookId: id}); err != nil {
			n.log.Warn("hook: the relay didn't remove it", "hook", id, "err", err)
		}
	}
}

func (n *Machine) CreateHook(ctx context.Context, req *machinev1.CreateHookRequest) (*machinev1.HookSecret, error) {
	kind := strings.TrimSpace(req.Kind)
	if kind == "" {
		kind = "generic"
	}
	if kind != "generic" && kind != "github" {
		return nil, reason.New(connect.CodeInvalidArgument, "hook_kind", `a hook is "generic" or "github"`)
	}
	name := clip(oneLineText(req.Name), 60)
	rb := n.roomBook()
	rb.mu.Lock()
	st, err := rb.get(req.RoomId)
	if err == nil && st.room.Shadow {
		err = reason.New(connect.CodeFailedPrecondition, "room_read_only", "agent-to-agent shadow conversation is read-only")
	}
	roomName := ""
	if st != nil {
		roomName = st.room.Name
	}
	rb.mu.Unlock()
	if err != nil {
		return nil, err
	}
	if name == "" {
		name = map[string]string{"generic": "Webhook", "github": "GitHub"}[kind]
	}
	b := n.hookBook()
	b.mu.Lock()
	full := len(b.hooks)+b.making >= maxHooks
	if !full {
		b.making++
	}
	b.mu.Unlock()
	if full {
		return nil, reason.New(connect.CodeResourceExhausted, "hooks_full", fmt.Sprintf("at most %d hooks on a machine", maxHooks))
	}
	now := time.Now()
	secret := newHookSecret(kind)
	h := &hookRecord{ID: newID("hk_"), RoomID: req.RoomId, Name: name, Kind: kind, CreatedAt: now, SecretAt: now, Hint: hint(secret)}
	url, err := n.registerHook(ctx, h, secret)
	registered := err == nil
	b.mu.Lock()
	b.making--
	if registered {
		h.URL = url
		b.hooks[h.ID] = h
		if err = b.save(); err != nil {
			delete(b.hooks, h.ID)
		}
	}
	b.mu.Unlock()
	if err != nil {
		if registered { // the relay has it, this machine not: none of it stays
			n.unregisterHook(ctx, h.ID)
		}
		return nil, err
	}
	n.audit.Log(AuditRecord{Kind: "hook.create", Subject: "owner", Session: h.RoomID, Decision: "allow", Detail: "hook=" + h.ID + " kind=" + kind + " room=" + roomName})
	return &machinev1.HookSecret{Hook: h.view(), Secret: secret}, nil
}

func (n *Machine) hookRecord(id string) (*hookRecord, error) {
	b := n.hookBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	h := b.hooks[id]
	if h == nil {
		return nil, reason.New(connect.CodeNotFound, "hook_not_found", fmt.Sprintf("no hook %s here", id))
	}
	c := *h
	return &c, nil
}

func (n *Machine) RenewHookSecret(ctx context.Context, id string) (*machinev1.HookSecret, error) {
	h, err := n.hookRecord(id)
	if err != nil {
		return nil, err
	}
	secret := newHookSecret(h.Kind)
	url, err := n.registerHook(ctx, h, secret)
	if err != nil {
		return nil, err
	}
	b := n.hookBook()
	b.mu.Lock()
	cur := b.hooks[id]
	if cur != nil {
		cur.URL, cur.SecretAt, cur.Hint = url, time.Now(), hint(secret)
		h = cur
		err = b.save()
	}
	b.mu.Unlock()
	if cur == nil { // deleted meanwhile: the relay doesn't keep it again
		n.unregisterHook(ctx, id)
		return nil, reason.New(connect.CodeNotFound, "hook_not_found", fmt.Sprintf("no hook %s here", id))
	}
	if err != nil {
		return nil, err
	}
	n.audit.Log(AuditRecord{Kind: "hook.renew", Subject: "owner", Session: h.RoomID, Decision: "allow", Detail: "hook=" + id})
	return &machinev1.HookSecret{Hook: h.view(), Secret: secret}, nil
}

func (n *Machine) DeleteHook(ctx context.Context, id string) error {
	h, err := n.hookRecord(id)
	if err != nil {
		return err
	}
	// Here first: what the relay still lets in is refused (takeHookEvent).
	b := n.hookBook()
	b.mu.Lock()
	delete(b.hooks, id)
	err = b.save()
	b.mu.Unlock()
	if err != nil {
		return err
	}
	n.unregisterHook(ctx, id)
	n.audit.Log(AuditRecord{Kind: "hook.delete", Subject: "owner", Session: h.RoomID, Decision: "allow", Detail: "hook=" + id})
	return nil
}

// ListHooks lists a room's hooks (every hook for ""), with their last
// deliveries as the relay has them.
func (n *Machine) ListHooks(ctx context.Context, roomID string) (*machinev1.ListHooksResponse, error) {
	b := n.hookBook()
	b.mu.Lock()
	var hooks []*hookRecord
	for _, h := range b.hooks {
		if roomID == "" || h.RoomID == roomID {
			c := *h
			hooks = append(hooks, &c)
		}
	}
	b.mu.Unlock()
	slices.SortFunc(hooks, func(x, y *hookRecord) int { return x.CreatedAt.Compare(y.CreatedAt) })
	res := &machinev1.ListHooksResponse{}
	hs, herr := n.hookService()
	for _, h := range hooks {
		v := h.view()
		switch {
		case herr != nil:
			v.Problem = herr.Error()
		default:
			ds, err := hs.ListHookDeliveries(ctx, &relayv1.ListHookDeliveriesRequest{HookId: h.ID, Limit: 10})
			if err != nil {
				v.Problem = relayHookErr(err).Error()
				break
			}
			for _, d := range ds.Deliveries {
				v.Deliveries = append(v.Deliveries, deliveryView(d))
			}
		}
		res.Hooks = append(res.Hooks, v)
	}
	return res, nil
}

func deliveryView(d *relayv1.HookDelivery) *machinev1.HookDeliveryView {
	return &machinev1.HookDeliveryView{ReceiptId: d.ReceiptId, ReceivedAt: d.ReceivedAt, State: d.State, Source: d.Source, Event: d.Event, Duplicates: d.Duplicates, Test: d.Test, Summary: d.Summary}
}

// hookTestWait is how long TestHook waits for its event to reach the room.
var hookTestWait = 20 * time.Second

// TestHook sends a test event the way a request goes, through the relay
// and the post office, and waits for it in the room.
func (n *Machine) TestHook(ctx context.Context, id string) (*machinev1.TestHookResult, error) {
	if _, err := n.hookRecord(id); err != nil {
		return nil, err
	}
	hs, err := n.hookService()
	if err != nil {
		return &machinev1.TestHookResult{Problem: err.Error()}, nil
	}
	b := n.hookBook()
	// The wait is set before the event can come: the receipt is known only
	// once the relay answers, so it is matched by hook until then.
	ch := make(chan string, 1)
	key := "test:" + id
	b.mu.Lock()
	b.waits[key] = ch
	b.mu.Unlock()
	defer func() {
		b.mu.Lock()
		if b.waits[key] == ch {
			delete(b.waits, key)
		}
		b.mu.Unlock()
	}()
	start := time.Now()
	res, err := hs.TestHook(ctx, &relayv1.TestHookRequest{HookId: id})
	if err != nil {
		return &machinev1.TestHookResult{Problem: "the relay didn't take the test: " + relayHookErr(err).Error()}, nil
	}
	out := &machinev1.TestHookResult{ReceiptId: res.GetDelivery().GetReceiptId()}
	if at := res.GetDelivery().GetReceivedAt(); at != nil {
		start = at.AsTime()
	}
	select {
	case msgID := <-ch:
		out.Ok, out.MessageId = msgID != "", msgID
		out.LatencyMs = uint32(max(time.Since(start), 0) / time.Millisecond)
		if msgID == "" {
			out.Problem = "the event came, but its room is gone"
		}
	case <-time.After(hookTestWait):
		out.Problem = fmt.Sprintf("the relay took the test (receipt %s), but it hasn't reached the room in %s", out.ReceiptId, hookTestWait)
	case <-ctx.Done():
		out.Problem = "stopped waiting"
	}
	return out, nil
}

// takeHookEvent puts what a hook of this machine took into its room; it
// says what became of it, or "" to try again later.
func (n *Machine) takeHookEvent(ctx context.Context, sm *relayv1.SealedMessage, ev *inboxv1.HookEvent) string {
	if ev.ReceiptId != sm.MessageId {
		n.log.Warn("a hook event whose receipt doesn't match its envelope", "message", sm.MessageId)
		return "refused"
	}
	// Anyone who can seal to this inbox can seal a HookEvent: only one the
	// relay says its hook put in the post office is taken (工单 #297). A
	// relay from before senders were handed out says none.
	if sm.Sender != "hook:"+ev.HookId {
		n.log.Warn("a hook event the relay didn't put in the post office for its hook", "message", sm.MessageId, "hook", ev.HookId, "sender", sm.Sender)
		return "refused"
	}
	b := n.hookBook()
	b.mu.Lock()
	h := b.hooks[ev.HookId]
	var hc hookRecord
	if h != nil {
		hc = *h
	}
	b.mu.Unlock()
	tell := func(msgID string) {
		if !ev.Test {
			return
		}
		b.mu.Lock()
		ch := b.waits["test:"+ev.HookId]
		b.mu.Unlock()
		if ch != nil {
			select {
			case ch <- msgID:
			default:
			}
		}
	}
	if h == nil {
		n.log.Info("a hook event for no hook here (deleted?)", "hook", ev.HookId, "message", sm.MessageId)
		return "refused"
	}
	text := strings.TrimSpace(ev.Text)
	if text == "" {
		return "refused"
	}
	post := &hookPost{name: hc.Name, ev: &machinev1.RoomHookEvent{HookId: hc.ID, HookName: hc.Name, Source: ev.Source, Event: ev.Event, ReceiptId: ev.ReceiptId, Test: ev.Test}}
	msg, err := n.postRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: hc.RoomID, Text: text, IdempotencyKey: "hook:" + ev.ReceiptId}, post)
	if err != nil {
		switch connect.CodeOf(err) {
		case connect.CodeNotFound, connect.CodeInvalidArgument, connect.CodeFailedPrecondition:
			n.log.Info("a hook event not put in its room", "hook", hc.ID, "room", hc.RoomID, "err", err)
			tell("")
			return "refused"
		}
		return "" // for now: it waits at the post office
	}
	n.audit.Log(AuditRecord{Kind: "hook.event", Subject: "hook:" + hc.ID, Session: hc.RoomID, Decision: "allow", Detail: "receipt=" + ev.ReceiptId + " event=" + ev.Event})
	tell(msg.MessageId)
	return "handled"
}

// dropRoomHooks deletes a deleted room's hooks, here and at the relay.
func (n *Machine) dropRoomHooks(roomID string) {
	b := n.hookBook()
	b.mu.Lock()
	var ids []string
	for id, h := range b.hooks {
		if h.RoomID == roomID {
			ids = append(ids, id)
		}
	}
	b.mu.Unlock()
	for _, id := range ids {
		ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		if err := n.DeleteHook(ctx, id); err != nil {
			n.log.Warn("hook of a deleted room", "hook", id, "err", err)
		}
		cancel()
	}
}

// The admin service's hooks, the owner's only.

func (s *adminService) ListHooks(ctx context.Context, req *machinev1.ListHooksRequest) (*machinev1.ListHooksResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.ListHooks(ctx, req.RoomId)
}

func (s *adminService) CreateHook(ctx context.Context, req *machinev1.CreateHookRequest) (*machinev1.HookSecret, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.CreateHook(ctx, req)
}

func (s *adminService) RenewHookSecret(ctx context.Context, req *machinev1.HookRef) (*machinev1.HookSecret, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.RenewHookSecret(ctx, req.HookId)
}

func (s *adminService) DeleteHook(ctx context.Context, req *machinev1.HookRef) (*machinev1.DeleteHookResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return &machinev1.DeleteHookResponse{}, s.n.DeleteHook(ctx, req.HookId)
}

func (s *adminService) TestHook(ctx context.Context, req *machinev1.HookRef) (*machinev1.TestHookResult, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.TestHook(ctx, req.HookId)
}

// The owner's own daemon's calls (local.go).

func (l *Local) ListHooks(ctx context.Context, roomID string) (*machinev1.ListHooksResponse, error) {
	return l.n.ListHooks(ctx, roomID)
}

func (l *Local) CreateHook(ctx context.Context, req *machinev1.CreateHookRequest) (*machinev1.HookSecret, error) {
	return l.n.CreateHook(ctx, req)
}

func (l *Local) RenewHookSecret(ctx context.Context, id string) (*machinev1.HookSecret, error) {
	return l.n.RenewHookSecret(ctx, id)
}

func (l *Local) DeleteHook(ctx context.Context, id string) error { return l.n.DeleteHook(ctx, id) }

func (l *Local) TestHook(ctx context.Context, id string) (*machinev1.TestHookResult, error) {
	return l.n.TestHook(ctx, id)
}
