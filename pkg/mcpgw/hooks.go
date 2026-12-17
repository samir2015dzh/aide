package mcpgw

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"crypto/subtle"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/types/known/timestamppb"

	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/relay"
)

// Inbound webhooks (工单 #281 A, docs/mcp-gateway.md "Inbound webhooks"):
// a machine's hook into one of its chats. The gateway serves its endpoint,
// POST <relay>/hooks/<hook id>, checks a request (a generic hook's Bearer
// token, by its hash; a GitHub hook's X-Hub-Signature-256, with the secret
// it keeps sealed), drops one it saw already, and hands what it says to the
// relay, which seals it to the machine's inbox (relay.DeliverHookEvent). The
// machine puts it into the chat and wakes its agents. A token is never in a
// URL, and nothing here logs one or a request's headers.

// Hook is one machine's inbound webhook.
type Hook struct {
	ID, OwnerID, MachineID string
	// Kind is "generic" or "github".
	Kind, Name string
	// TokenHash is the SHA-256 of what a request shows as its Bearer token:
	// a generic hook's token, a GitHub hook's secret (for its receipts).
	TokenHash []byte
	// SealedSecret is a GitHub hook's secret, sealed (nil for generic).
	SealedSecret []byte
	CreatedAt    time.Time
	UpdatedAt    time.Time
}

// HookReceipt is a request a hook let in: its receipt, the message it
// became at the post office.
type HookReceipt struct {
	HookID, ReceiptID string
	// Key is what tells the same event delivered again: GitHub's
	// X-GitHub-Delivery, a generic request's Idempotency-Key ("" for none).
	Key        string
	ReceivedAt time.Time
	Source     string
	Event      string
	Summary    string
	Duplicates int
	Test       bool
}

// HookBackend keeps the hooks and their receipts. The SQLBackend does, in
// tables it makes itself; other backends keep them in memory.
type HookBackend interface {
	GetHook(ctx context.Context, id string) (*Hook, error)
	PutHook(ctx context.Context, h *Hook) error
	// DeleteHook deletes a hook and its receipts.
	DeleteHook(ctx context.Context, id string) error
	ListOwnerHooks(ctx context.Context, ownerID string) ([]*Hook, error)
	// FindHookReceipt finds the hook's receipt for key received after since.
	FindHookReceipt(ctx context.Context, hookID, key string, since time.Time) (*HookReceipt, error)
	GetHookReceipt(ctx context.Context, hookID, receiptID string) (*HookReceipt, error)
	AddHookReceipt(ctx context.Context, r *HookReceipt) error
	// CountHookDuplicate counts the same event delivered again.
	CountHookDuplicate(ctx context.Context, hookID, receiptID string) error
	// ListHookReceipts lists a hook's last receipts, newest first.
	ListHookReceipts(ctx context.Context, hookID string, limit int) ([]*HookReceipt, error)
	// PruneHookReceipts drops a hook's receipts received before before.
	PruneHookReceipts(ctx context.Context, hookID string, before time.Time) error
}

// Limits.
const (
	// hookDedupeWindow: the same event delivered again within it lands once
	// (GitHub redelivers by hand, days later at most).
	hookDedupeWindow = 7 * 24 * time.Hour
	// A hook takes at most hookRate requests a minute; more get 429.
	hookRate = 30
	// What a request may carry: a generic hook's JSON or text, a GitHub
	// event's payload.
	maxGenericBody = 64 << 10
	maxGitHubBody  = 2 << 20
	// What reaches the chat, at most.
	maxHookText = 4000
	// keptHookReceipts: what a hook lists, newest first.
	keptHookReceipts = 20
)

var hookIDPattern = regexp.MustCompile(`^hk_[0-9a-z]{26}$`)

// HookURL is where a hook's requests go.
func (g *Gateway) HookURL(id string) string {
	return g.resource.Scheme + "://" + g.resource.Host + "/hooks/" + id
}

func hookAAD(id string) []byte { return []byte("aide-hook:" + id) }

// ---------------------------------------------------------------------------
// relay.Hooks: the machine's calls.

var errNoSuchHook = connect.NewError(connect.CodeNotFound, errors.New("no such hook"))

func (g *Gateway) machineHook(ctx context.Context, ownerID, machineID, id string) (*Hook, error) {
	h, err := g.hooks.GetHook(ctx, id)
	if err != nil {
		return nil, err
	}
	if h == nil || h.OwnerID != ownerID || h.MachineID != machineID {
		return nil, errNoSuchHook
	}
	return h, nil
}

func (g *Gateway) RegisterHook(ctx context.Context, ownerID, machineID string, req *relayv1.RegisterHookRequest) (*relayv1.RegisterHookResponse, error) {
	if !hookIDPattern.MatchString(req.HookId) {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("a hook's id is hk_ and a ULID"))
	}
	old, err := g.hooks.GetHook(ctx, req.HookId)
	if err != nil {
		return nil, err
	}
	if old != nil && (old.OwnerID != ownerID || old.MachineID != machineID) {
		return nil, connect.NewError(connect.CodeAlreadyExists, errors.New("another machine's hook has this id"))
	}
	now := g.cfg.Now()
	h := &Hook{ID: req.HookId, OwnerID: ownerID, MachineID: machineID, Kind: req.Kind, Name: clip(strings.TrimSpace(req.Name), 80), CreatedAt: now, UpdatedAt: now}
	if old != nil {
		h.CreatedAt = old.CreatedAt
	}
	switch req.Kind {
	case "generic":
		if len(req.TokenSha256) != sha256.Size || req.Secret != "" {
			return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("a generic hook gives its token's SHA-256, never the token"))
		}
		h.TokenHash = req.TokenSha256
	case "github":
		if n := len(req.Secret); n < 16 || n > 256 {
			return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("a GitHub hook's secret is 16 to 256 characters"))
		}
		sum := sha256.Sum256([]byte(req.Secret))
		h.TokenHash = sum[:]
		if h.SealedSecret, err = g.cfg.Vault.Seal([]byte(req.Secret), hookAAD(h.ID)); err != nil {
			return nil, err
		}
	default:
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New(`a hook is "generic" or "github"`))
	}
	if err := g.hooks.PutHook(ctx, h); err != nil {
		return nil, err
	}
	g.log.Info("mcp: hook registered", "owner", ownerID, "machine", machineID, "hook", h.ID, "kind", h.Kind)
	return &relayv1.RegisterHookResponse{Url: g.HookURL(h.ID)}, nil
}

func (g *Gateway) RemoveHook(ctx context.Context, ownerID, machineID, id string) error {
	h, err := g.machineHook(ctx, ownerID, machineID, id)
	if errors.Is(err, errNoSuchHook) {
		return nil
	}
	if err != nil {
		return err
	}
	return g.hooks.DeleteHook(ctx, h.ID)
}

func (g *Gateway) TestHook(ctx context.Context, ownerID, machineID, id string) (*relayv1.HookDelivery, error) {
	h, err := g.machineHook(ctx, ownerID, machineID, id)
	if err != nil {
		return nil, err
	}
	ev := hookEvent{source: h.Kind, event: "test", test: true,
		text: "**Webhook test** · " + cmpOr(h.Name, h.ID) + "\n\n测试投递：这个 webhook 已接通，外部请求会这样落进聊天。Aide sent this test the way a request comes: the hook works."}
	r, _, err := g.takeHookEvent(ctx, h, "", ev)
	if err != nil {
		return nil, err
	}
	return g.deliveryViews(ownerID, []*HookReceipt{r})[0], nil
}

func (g *Gateway) ListHookDeliveries(ctx context.Context, ownerID, machineID, id string, limit int) ([]*relayv1.HookDelivery, error) {
	h, err := g.machineHook(ctx, ownerID, machineID, id)
	if err != nil {
		return nil, err
	}
	if limit <= 0 || limit > keptHookReceipts {
		limit = keptHookReceipts
	}
	rs, err := g.hooks.ListHookReceipts(ctx, h.ID, limit)
	if err != nil {
		return nil, err
	}
	return g.deliveryViews(ownerID, rs), nil
}

// deliveryViews are receipts with what became of their messages.
func (g *Gateway) deliveryViews(ownerID string, rs []*HookReceipt) []*relayv1.HookDelivery {
	ids := make([]string, 0, len(rs))
	for _, r := range rs {
		ids = append(ids, r.ReceiptID)
	}
	states, _ := g.cfg.Relay.HookMessageStates(ownerID, ids)
	out := make([]*relayv1.HookDelivery, 0, len(rs))
	for _, r := range rs {
		out = append(out, &relayv1.HookDelivery{ReceiptId: r.ReceiptID, ReceivedAt: timestamppb.New(r.ReceivedAt), State: receiptState(states[r.ReceiptID]),
			Source: r.Source, Event: r.Event, Duplicates: uint32(r.Duplicates), Test: r.Test, Summary: r.Summary})
	}
	return out
}

// receiptState: waiting (at the post office), taken (the machine has it),
// handled (in the chat), refused, expired.
func receiptState(st relay.MessageState) string {
	switch st.State {
	case "":
		return "expired"
	case "handed", "held":
		return "taken"
	}
	return st.State
}

// ---------------------------------------------------------------------------
// The endpoint.

type hookEvent struct {
	source, event, text string
	test                bool
}

// hookLocks serialises one hook's requests on this node: the same event
// delivered twice at once lands once.
type hookLocks struct {
	mu    sync.Mutex
	locks map[string]*sync.Mutex
	rate  map[string][]time.Time
}

func (l *hookLocks) lock(id string) func() {
	l.mu.Lock()
	if l.locks == nil {
		l.locks = map[string]*sync.Mutex{}
	}
	m := l.locks[id]
	if m == nil {
		m = &sync.Mutex{}
		l.locks[id] = m
	}
	l.mu.Unlock()
	m.Lock()
	return m.Unlock
}

// allowHook counts a request of a hook: false once hookRate fell in a minute.
func (g *Gateway) allowHook(id string) bool {
	if g.cfg.Shared != nil {
		if ok, err := g.cfg.Shared.Allow("mcp-hooks", id, hookRate, time.Minute); err == nil {
			return ok
		}
	}
	l := &g.hookLocks
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.rate == nil {
		l.rate = map[string][]time.Time{}
	}
	now := time.Now()
	recent := slices.DeleteFunc(l.rate[id], func(t time.Time) bool { return now.Sub(t) >= time.Minute })
	if len(recent) >= hookRate {
		l.rate[id] = recent
		return false
	}
	l.rate[id] = append(recent, now)
	return true
}

func hookError(w http.ResponseWriter, status int, code, msg string) {
	writeJSON(w, status, map[string]any{"error": code, "error_description": msg})
}

// bearerMatches reports whether r's Bearer token is the hook's.
func bearerMatches(r *http.Request, h *Hook) bool {
	v := r.Header.Get("Authorization")
	tok, ok := strings.CutPrefix(v, "Bearer ")
	if !ok || tok == "" {
		return false
	}
	sum := sha256.Sum256([]byte(strings.TrimSpace(tok)))
	return subtle.ConstantTimeCompare(sum[:], h.TokenHash) == 1
}

func (g *Gateway) requestHook(w http.ResponseWriter, r *http.Request) *Hook {
	id := r.PathValue("id")
	if !hookIDPattern.MatchString(id) {
		hookError(w, http.StatusNotFound, "not_found", "no such hook")
		return nil
	}
	h, err := g.hooks.GetHook(r.Context(), id)
	if err != nil {
		hookError(w, http.StatusServiceUnavailable, "unavailable", "try again in a moment")
		return nil
	}
	if h == nil {
		hookError(w, http.StatusNotFound, "not_found", "no such hook: it was deleted, or the URL is wrong")
		return nil
	}
	return h
}

// handleHook takes an external event: POST /hooks/{id}.
func (g *Gateway) handleHook(w http.ResponseWriter, r *http.Request) {
	h := g.requestHook(w, r)
	if h == nil {
		return
	}
	limit := int64(maxGenericBody)
	if h.Kind == "github" {
		limit = maxGitHubBody
	}
	if h.Kind == "generic" && !bearerMatches(r, h) {
		w.Header().Set("WWW-Authenticate", `Bearer realm="aide-hook"`)
		hookError(w, http.StatusUnauthorized, "unauthorized", "send the hook's token as Authorization: Bearer <token>")
		return
	}
	body, err := io.ReadAll(io.LimitReader(r.Body, limit+1))
	if err != nil {
		hookError(w, http.StatusBadRequest, "bad_request", "the body didn't arrive whole")
		return
	}
	if int64(len(body)) > limit {
		hookError(w, http.StatusRequestEntityTooLarge, "too_large", fmt.Sprintf("at most %d KiB", limit>>10))
		return
	}
	var ev hookEvent
	var key string
	switch h.Kind {
	case "github":
		if !g.githubSigned(h, r.Header.Get("X-Hub-Signature-256"), body) {
			hookError(w, http.StatusUnauthorized, "bad_signature", "X-Hub-Signature-256 doesn't match the hook's secret")
			return
		}
		key = clip(r.Header.Get("X-GitHub-Delivery"), 100)
		if ev, err = githubEvent(r.Header.Get("X-GitHub-Event"), body); err != nil {
			hookError(w, http.StatusBadRequest, "bad_request", err.Error())
			return
		}
	default:
		key = clip(r.Header.Get("Idempotency-Key"), 200)
		if ev, err = genericEvent(r.Header.Get("Content-Type"), r.Header.Get("X-Event-Type"), body); err != nil {
			hookError(w, http.StatusBadRequest, "bad_request", err.Error())
			return
		}
	}
	// A body or header not in UTF-8 (GBK, say) can't be delivered as it
	// is: what doesn't read becomes U+FFFD (工单 #297).
	ev.text, ev.event = strings.ToValidUTF8(ev.text, "\uFFFD"), strings.ToValidUTF8(ev.event, "\uFFFD")
	if !g.allowHook(h.ID) {
		w.Header().Set("Retry-After", "60")
		hookError(w, http.StatusTooManyRequests, "rate_limited", fmt.Sprintf("at most %d events a minute per hook", hookRate))
		return
	}
	rec, dup, err := g.takeHookEvent(r.Context(), h, key, ev)
	if err != nil {
		status, code := http.StatusServiceUnavailable, "unavailable"
		switch connect.CodeOf(err) {
		case connect.CodeResourceExhausted:
			status, code = http.StatusInsufficientStorage, "inbox_full"
			w.Header().Set("Retry-After", "300")
		case connect.CodeFailedPrecondition:
			code = "machine_not_ready"
		case connect.CodeInvalidArgument: // the event itself: no retry helps
			status, code = http.StatusBadRequest, "bad_request"
		}
		g.log.Warn("mcp: a hook event not delivered", "hook", h.ID, "event", ev.event, "err", err)
		hookError(w, status, code, "not delivered: "+connectMessage(err))
		return
	}
	state := g.deliveryViews(h.OwnerID, []*HookReceipt{rec})[0].State
	status := http.StatusAccepted
	if dup {
		status = http.StatusOK
	}
	writeJSON(w, status, map[string]any{"receipt": rec.ReceiptID, "status": state, "duplicate": dup,
		"status_url": g.HookURL(h.ID) + "/receipts/" + rec.ReceiptID})
}

func connectMessage(err error) string {
	var ce *connect.Error
	if errors.As(err, &ce) {
		return ce.Message()
	}
	return "try again later"
}

// takeHookEvent delivers ev to the hook's machine, unless the hook saw the
// same event (key) within the window: then it is counted, and its first
// receipt answered (dup).
func (g *Gateway) takeHookEvent(ctx context.Context, h *Hook, key string, ev hookEvent) (*HookReceipt, bool, error) {
	unlock := g.hookLocks.lock(h.ID)
	defer unlock()
	if g.cfg.Shared != nil {
		if u, err := g.cfg.Shared.Lock(ctx, "mcp-hook:"+h.ID, 30*time.Second); err == nil {
			defer u()
		}
	}
	now := g.cfg.Now()
	if key != "" {
		old, err := g.hooks.FindHookReceipt(ctx, h.ID, key, now.Add(-hookDedupeWindow))
		if err != nil {
			return nil, false, err
		}
		if old != nil {
			if err := g.hooks.CountHookDuplicate(ctx, h.ID, old.ReceiptID); err != nil {
				return nil, false, err
			}
			old.Duplicates++
			g.log.Info("mcp: a hook event again, counted once", "hook", h.ID, "receipt", old.ReceiptID, "event", ev.event)
			return old, true, nil
		}
	}
	text := clipText(strings.TrimSpace(ev.text), maxHookText)
	rec := &HookReceipt{HookID: h.ID, ReceiptID: "msg_" + strings.ToLower(ulid.Make().String()), Key: key, ReceivedAt: now,
		Source: ev.source, Event: clip(ev.event, 60), Summary: clip(firstLine(text), 160), Test: ev.test}
	he := &inboxv1.HookEvent{HookId: h.ID, ReceiptId: rec.ReceiptID, Source: rec.Source, Event: rec.Event, Text: text, ReceivedAt: timestamppb.New(now), Test: ev.test}
	if err := g.cfg.Relay.DeliverHookEvent(h.OwnerID, h.MachineID, rec.ReceiptID, he); err != nil {
		return nil, false, err
	}
	if err := g.hooks.AddHookReceipt(ctx, rec); err != nil {
		g.log.Warn("mcp: keeping a hook's receipt", "hook", h.ID, "err", err)
	}
	if err := g.hooks.PruneHookReceipts(ctx, h.ID, now.Add(-hookDedupeWindow)); err != nil {
		g.log.Warn("mcp: pruning a hook's receipts", "hook", h.ID, "err", err)
	}
	g.log.Info("mcp: a hook event delivered", "hook", h.ID, "receipt", rec.ReceiptID, "source", rec.Source, "event", rec.Event, "test", ev.test)
	return rec, false, nil
}

// handleHookReceipt says what became of a request: GET
// /hooks/{id}/receipts/{receipt}, with the hook's token (a GitHub hook's
// secret) as its Bearer token.
func (g *Gateway) handleHookReceipt(w http.ResponseWriter, r *http.Request) {
	h := g.requestHook(w, r)
	if h == nil {
		return
	}
	if !bearerMatches(r, h) {
		w.Header().Set("WWW-Authenticate", `Bearer realm="aide-hook"`)
		hookError(w, http.StatusUnauthorized, "unauthorized", "send the hook's token (a GitHub hook's secret) as Authorization: Bearer <token>")
		return
	}
	rec, err := g.hooks.GetHookReceipt(r.Context(), h.ID, r.PathValue("receipt"))
	if err != nil {
		hookError(w, http.StatusServiceUnavailable, "unavailable", "try again in a moment")
		return
	}
	if rec == nil {
		hookError(w, http.StatusNotFound, "not_found", "no such receipt (receipts are kept 7 days)")
		return
	}
	d := g.deliveryViews(h.OwnerID, []*HookReceipt{rec})[0]
	writeJSON(w, http.StatusOK, map[string]any{"receipt": d.ReceiptId, "status": d.State, "received_at": rec.ReceivedAt.UTC().Format(time.RFC3339),
		"event": d.Event, "duplicates": d.Duplicates, "test": d.Test})
}

func (g *Gateway) githubSigned(h *Hook, sig string, body []byte) bool {
	hexSig, ok := strings.CutPrefix(sig, "sha256=")
	if !ok || len(h.SealedSecret) == 0 {
		return false
	}
	got, err := hex.DecodeString(hexSig)
	if err != nil {
		return false
	}
	secret, err := g.cfg.Vault.Open(h.SealedSecret, hookAAD(h.ID))
	if err != nil {
		g.log.Warn("mcp: a hook's secret doesn't open", "hook", h.ID)
		return false
	}
	mac := hmac.New(sha256.New, secret)
	mac.Write(body)
	return hmac.Equal(got, mac.Sum(nil))
}

// genericEvent reads a generic hook's request: JSON with "message" (or
// "text"), and "title", "event" and "url" if it likes; or plain text.
func genericEvent(contentType, eventType string, body []byte) (hookEvent, error) {
	ev := hookEvent{source: "generic", event: clip(strings.TrimSpace(eventType), 60)}
	mt, _, _ := mime.ParseMediaType(contentType)
	trimmed := strings.TrimSpace(string(body))
	if mt == "application/json" || strings.HasSuffix(mt, "+json") || (mt == "" && strings.HasPrefix(trimmed, "{")) {
		var in struct {
			Message, Text, Title, Event, URL string
		}
		if err := json.Unmarshal(body, &in); err != nil {
			return ev, errors.New(`the body is JSON like {"message": "…"}`)
		}
		msg := cmpOr(strings.TrimSpace(in.Message), strings.TrimSpace(in.Text))
		if msg == "" {
			return ev, errors.New(`nothing to say: give "message" (or "text")`)
		}
		if in.Event != "" {
			ev.event = clip(strings.TrimSpace(in.Event), 60)
		}
		var b strings.Builder
		if t := strings.TrimSpace(in.Title); t != "" {
			fmt.Fprintf(&b, "**%s**\n\n", clip(t, 200))
		}
		b.WriteString(msg)
		if u := strings.TrimSpace(in.URL); strings.HasPrefix(u, "https://") || strings.HasPrefix(u, "http://") {
			fmt.Fprintf(&b, "\n\n%s", clip(u, 500))
		}
		ev.text = b.String()
		return ev, nil
	}
	if trimmed == "" {
		return ev, errors.New(`nothing to say: send JSON like {"message": "…"}, or text`)
	}
	ev.text = trimmed
	return ev, nil
}

// firstLine is a text's first line, without its Markdown emphasis.
func firstLine(s string) string {
	s, _, _ = strings.Cut(strings.TrimLeft(s, "# \n"), "\n")
	return strings.TrimSpace(strings.ReplaceAll(s, "**", ""))
}

// ---------------------------------------------------------------------------
// GitHub's events, in a few lines each.

type ghObj map[string]any

func (o ghObj) obj(k string) ghObj {
	if v, ok := o[k].(map[string]any); ok {
		return v
	}
	return ghObj{}
}

func (o ghObj) str(k string) string {
	switch v := o[k].(type) {
	case string:
		return v
	case float64:
		return strconv.FormatFloat(v, 'f', -1, 64)
	case bool:
		return strconv.FormatBool(v)
	}
	return ""
}

func (o ghObj) list(k string) []ghObj {
	vs, _ := o[k].([]any)
	var out []ghObj
	for _, v := range vs {
		if m, ok := v.(map[string]any); ok {
			out = append(out, m)
		}
	}
	return out
}

func githubEvent(event string, body []byte) (hookEvent, error) {
	event = strings.TrimSpace(event)
	if event == "" {
		return hookEvent{}, errors.New("no X-GitHub-Event: this hook takes GitHub's webhooks")
	}
	var p ghObj
	if err := json.Unmarshal(body, &p); err != nil {
		return hookEvent{}, errors.New("GitHub's payload is JSON (content type application/json)")
	}
	repo := p.obj("repository").str("full_name")
	sender := p.obj("sender").str("login")
	action := p.str("action")
	ev := hookEvent{source: "github", event: event}
	if action != "" {
		ev.event = event + "." + action
	}
	head := "**GitHub · " + ev.event + "**"
	if repo != "" {
		head += " · " + repo
	}
	var b strings.Builder
	b.WriteString(head + "\n\n")
	link := ""
	switch event {
	case "ping":
		fmt.Fprintf(&b, "GitHub webhook connected (ping). %s", p.str("zen"))
		if h := p.obj("hook"); h.str("type") != "" {
			fmt.Fprintf(&b, "\nHook %s, events: %s", h.str("id"), strings.Join(stringsOf(h["events"]), ", "))
		}
	case "push":
		commits := p.list("commits")
		ref := strings.TrimPrefix(strings.TrimPrefix(p.str("ref"), "refs/heads/"), "refs/tags/")
		fmt.Fprintf(&b, "%s pushed %d commit(s) to %s", cmpOr(p.obj("pusher").str("name"), sender), len(commits), ref)
		if p.str("forced") == "true" {
			b.WriteString(" (forced)")
		}
		for i, c := range commits {
			if i == 5 {
				fmt.Fprintf(&b, "\n- … %d more", len(commits)-5)
				break
			}
			fmt.Fprintf(&b, "\n- %s %s", c.str("id")[:min(7, len(c.str("id")))], clip(firstLine(c.str("message")), 100))
		}
		link = p.str("compare")
	case "pull_request", "pull_request_review", "pull_request_review_comment":
		pr := p.obj("pull_request")
		verb := action
		if action == "closed" && pr.str("merged") == "true" {
			verb = "merged"
		}
		switch event {
		case "pull_request":
			fmt.Fprintf(&b, "PR #%s %s by %s: %s", pr.str("number"), verb, sender, clip(pr.str("title"), 200))
			link = pr.str("html_url")
		case "pull_request_review":
			r := p.obj("review")
			fmt.Fprintf(&b, "%s reviewed PR #%s (%s): %s", sender, pr.str("number"), r.str("state"), clip(pr.str("title"), 200))
			if t := strings.TrimSpace(r.str("body")); t != "" {
				fmt.Fprintf(&b, "\n> %s", clip(t, 300))
			}
			link = r.str("html_url")
		default:
			c := p.obj("comment")
			fmt.Fprintf(&b, "%s commented on PR #%s: %s\n> %s", sender, pr.str("number"), clip(pr.str("title"), 200), clip(strings.TrimSpace(c.str("body")), 300))
			link = c.str("html_url")
		}
	case "issues":
		is := p.obj("issue")
		fmt.Fprintf(&b, "Issue #%s %s by %s: %s", is.str("number"), action, sender, clip(is.str("title"), 200))
		link = is.str("html_url")
	case "issue_comment":
		is, c := p.obj("issue"), p.obj("comment")
		fmt.Fprintf(&b, "%s commented on #%s: %s\n> %s", sender, is.str("number"), clip(is.str("title"), 200), clip(strings.TrimSpace(c.str("body")), 300))
		link = c.str("html_url")
	case "workflow_run":
		wr := p.obj("workflow_run")
		fmt.Fprintf(&b, "Workflow %s %s on %s: %s", wr.str("name"), cmpOr(wr.str("conclusion"), wr.str("status")), wr.str("head_branch"), clip(firstLine(wr.str("display_title")), 120))
		link = wr.str("html_url")
	case "check_run", "check_suite":
		c := p.obj(event)
		fmt.Fprintf(&b, "%s %s: %s", cmpOr(c.str("name"), event), action, cmpOr(c.str("conclusion"), c.str("status")))
		link = c.str("html_url")
	case "release":
		r := p.obj("release")
		fmt.Fprintf(&b, "Release %s %s by %s: %s", r.str("tag_name"), action, sender, clip(r.str("name"), 200))
		link = r.str("html_url")
	default:
		fmt.Fprintf(&b, "GitHub event %s", ev.event)
		if sender != "" {
			fmt.Fprintf(&b, " by %s", sender)
		}
	}
	if link != "" {
		fmt.Fprintf(&b, "\n%s", link)
	}
	ev.text = b.String()
	return ev, nil
}

func stringsOf(v any) []string {
	vs, _ := v.([]any)
	var out []string
	for _, x := range vs {
		if s, ok := x.(string); ok {
			out = append(out, s)
		}
	}
	return out
}

func cmpOr(a, b string) string {
	if a != "" {
		return a
	}
	return b
}

// clipText clips s to n characters, keeping its lines (clip joins them).
func clipText(s string, n int) string {
	if r := []rune(s); len(r) > n {
		return string(r[:n]) + "…"
	}
	return s
}

// ---------------------------------------------------------------------------
// Keeping them.

const hookSchema = `CREATE TABLE IF NOT EXISTS mcp_hooks (
  hook_id TEXT PRIMARY KEY,
  owner_id TEXT NOT NULL,
  machine_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  token_hash BYTES NOT NULL,
  sealed_secret BYTES,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL
)`

const hookReceiptSchema = `CREATE TABLE IF NOT EXISTS mcp_hook_receipts (
  hook_id TEXT NOT NULL,
  receipt_id TEXT NOT NULL,
  dedupe_key TEXT NOT NULL,
  received_at BIGINT NOT NULL,
  source TEXT NOT NULL,
  event TEXT NOT NULL,
  summary TEXT NOT NULL,
  duplicates INTEGER NOT NULL,
  test BOOLEAN NOT NULL,
  PRIMARY KEY (hook_id, receipt_id)
)`

func (b *SQLBackend) GetHook(ctx context.Context, id string) (*Hook, error) {
	h := &Hook{}
	var created, updated int64
	err := b.DB.QueryRowContext(ctx, b.q(`SELECT hook_id, owner_id, machine_id, kind, name, token_hash, sealed_secret, created_at, updated_at FROM mcp_hooks WHERE hook_id=?`), id).
		Scan(&h.ID, &h.OwnerID, &h.MachineID, &h.Kind, &h.Name, &h.TokenHash, &h.SealedSecret, &created, &updated)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	h.CreatedAt, h.UpdatedAt = fromMS(created), fromMS(updated)
	return h, nil
}

func (b *SQLBackend) PutHook(ctx context.Context, h *Hook) error {
	_, err := b.DB.ExecContext(ctx, b.q(`INSERT INTO mcp_hooks(hook_id, owner_id, machine_id, kind, name, token_hash, sealed_secret, created_at, updated_at)
VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(hook_id) DO UPDATE SET kind=excluded.kind, name=excluded.name, token_hash=excluded.token_hash, sealed_secret=excluded.sealed_secret, updated_at=excluded.updated_at`),
		h.ID, h.OwnerID, h.MachineID, h.Kind, h.Name, h.TokenHash, h.SealedSecret, ms(h.CreatedAt), ms(h.UpdatedAt))
	return err
}

func (b *SQLBackend) DeleteHook(ctx context.Context, id string) error {
	if _, err := b.DB.ExecContext(ctx, b.q(`DELETE FROM mcp_hook_receipts WHERE hook_id=?`), id); err != nil {
		return err
	}
	_, err := b.DB.ExecContext(ctx, b.q(`DELETE FROM mcp_hooks WHERE hook_id=?`), id)
	return err
}

func (b *SQLBackend) ListOwnerHooks(ctx context.Context, ownerID string) ([]*Hook, error) {
	rows, err := b.DB.QueryContext(ctx, b.q(`SELECT hook_id FROM mcp_hooks WHERE owner_id=?`), ownerID)
	if err != nil {
		return nil, err
	}
	var ids []string
	for rows.Next() {
		var id string
		if err := rows.Scan(&id); err != nil {
			rows.Close()
			return nil, err
		}
		ids = append(ids, id)
	}
	rows.Close()
	var out []*Hook
	for _, id := range ids {
		if h, err := b.GetHook(ctx, id); err != nil {
			return nil, err
		} else if h != nil {
			out = append(out, h)
		}
	}
	return out, rows.Err()
}

const hookReceiptCols = `hook_id, receipt_id, dedupe_key, received_at, source, event, summary, duplicates, test`

func scanHookReceipts(rows *sql.Rows) ([]*HookReceipt, error) {
	defer rows.Close()
	var out []*HookReceipt
	for rows.Next() {
		r := &HookReceipt{}
		var at int64
		if err := rows.Scan(&r.HookID, &r.ReceiptID, &r.Key, &at, &r.Source, &r.Event, &r.Summary, &r.Duplicates, &r.Test); err != nil {
			return nil, err
		}
		r.ReceivedAt = fromMS(at)
		out = append(out, r)
	}
	return out, rows.Err()
}

func (b *SQLBackend) FindHookReceipt(ctx context.Context, hookID, key string, since time.Time) (*HookReceipt, error) {
	rows, err := b.DB.QueryContext(ctx, b.q(`SELECT `+hookReceiptCols+` FROM mcp_hook_receipts WHERE hook_id=? AND dedupe_key=? AND received_at>=? ORDER BY received_at LIMIT 1`), hookID, key, ms(since))
	if err != nil {
		return nil, err
	}
	rs, err := scanHookReceipts(rows)
	if err != nil || len(rs) == 0 {
		return nil, err
	}
	return rs[0], nil
}

func (b *SQLBackend) GetHookReceipt(ctx context.Context, hookID, receiptID string) (*HookReceipt, error) {
	rows, err := b.DB.QueryContext(ctx, b.q(`SELECT `+hookReceiptCols+` FROM mcp_hook_receipts WHERE hook_id=? AND receipt_id=?`), hookID, receiptID)
	if err != nil {
		return nil, err
	}
	rs, err := scanHookReceipts(rows)
	if err != nil || len(rs) == 0 {
		return nil, err
	}
	return rs[0], nil
}

func (b *SQLBackend) AddHookReceipt(ctx context.Context, r *HookReceipt) error {
	_, err := b.DB.ExecContext(ctx, b.q(`INSERT INTO mcp_hook_receipts(`+hookReceiptCols+`) VALUES(?,?,?,?,?,?,?,?,?)`),
		r.HookID, r.ReceiptID, r.Key, ms(r.ReceivedAt), r.Source, r.Event, r.Summary, r.Duplicates, r.Test)
	return err
}

func (b *SQLBackend) CountHookDuplicate(ctx context.Context, hookID, receiptID string) error {
	_, err := b.DB.ExecContext(ctx, b.q(`UPDATE mcp_hook_receipts SET duplicates=duplicates+1 WHERE hook_id=? AND receipt_id=?`), hookID, receiptID)
	return err
}

func (b *SQLBackend) ListHookReceipts(ctx context.Context, hookID string, limit int) ([]*HookReceipt, error) {
	rows, err := b.DB.QueryContext(ctx, b.q(`SELECT `+hookReceiptCols+` FROM mcp_hook_receipts WHERE hook_id=? ORDER BY received_at DESC, receipt_id DESC LIMIT ?`), hookID, limit)
	if err != nil {
		return nil, err
	}
	return scanHookReceipts(rows)
}

func (b *SQLBackend) PruneHookReceipts(ctx context.Context, hookID string, before time.Time) error {
	_, err := b.DB.ExecContext(ctx, b.q(`DELETE FROM mcp_hook_receipts WHERE hook_id=? AND received_at<?`), hookID, ms(before))
	return err
}

// memoryHooks is the HookBackend of a Backend without one.
type memoryHooks struct {
	mu       sync.Mutex
	hooks    map[string]*Hook
	receipts map[string][]*HookReceipt // hook id → oldest first
}

func (m *memoryHooks) GetHook(_ context.Context, id string) (*Hook, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if h := m.hooks[id]; h != nil {
		c := *h
		return &c, nil
	}
	return nil, nil
}

func (m *memoryHooks) PutHook(_ context.Context, h *Hook) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.hooks == nil {
		m.hooks = map[string]*Hook{}
	}
	c := *h
	if old := m.hooks[h.ID]; old != nil {
		c.CreatedAt = old.CreatedAt
	}
	m.hooks[h.ID] = &c
	return nil
}

func (m *memoryHooks) DeleteHook(_ context.Context, id string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	delete(m.hooks, id)
	delete(m.receipts, id)
	return nil
}

func (m *memoryHooks) ListOwnerHooks(_ context.Context, ownerID string) ([]*Hook, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	var out []*Hook
	for _, h := range m.hooks {
		if h.OwnerID == ownerID {
			c := *h
			out = append(out, &c)
		}
	}
	return out, nil
}

func (m *memoryHooks) FindHookReceipt(_ context.Context, hookID, key string, since time.Time) (*HookReceipt, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, r := range m.receipts[hookID] {
		if r.Key == key && !r.ReceivedAt.Before(since) {
			c := *r
			return &c, nil
		}
	}
	return nil, nil
}

func (m *memoryHooks) GetHookReceipt(_ context.Context, hookID, receiptID string) (*HookReceipt, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, r := range m.receipts[hookID] {
		if r.ReceiptID == receiptID {
			c := *r
			return &c, nil
		}
	}
	return nil, nil
}

func (m *memoryHooks) AddHookReceipt(_ context.Context, r *HookReceipt) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.receipts == nil {
		m.receipts = map[string][]*HookReceipt{}
	}
	c := *r
	m.receipts[r.HookID] = append(m.receipts[r.HookID], &c)
	return nil
}

func (m *memoryHooks) CountHookDuplicate(_ context.Context, hookID, receiptID string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, r := range m.receipts[hookID] {
		if r.ReceiptID == receiptID {
			r.Duplicates++
		}
	}
	return nil
}

func (m *memoryHooks) ListHookReceipts(_ context.Context, hookID string, limit int) ([]*HookReceipt, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	rs := m.receipts[hookID]
	var out []*HookReceipt
	for i := len(rs) - 1; i >= 0 && len(out) < limit; i-- {
		c := *rs[i]
		out = append(out, &c)
	}
	return out, nil
}

func (m *memoryHooks) PruneHookReceipts(_ context.Context, hookID string, before time.Time) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.receipts[hookID] = slices.DeleteFunc(m.receipts[hookID], func(r *HookReceipt) bool { return r.ReceivedAt.Before(before) })
	return nil
}
