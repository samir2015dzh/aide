// Command mcpdb is the Go gateway's side of aide-mcpgw's store tests: it
// makes mcp.db as the Go relay does (sqlitedb.Open with mcpgw.Schema, then
// mcpgw.New, which makes the gateway's other tables), fills it from a
// fixture, reads it back and runs a set of changes on it, through
// mcpgw.SQLBackend and a KeyFileVault. The Rust test does the same with
// its store, on databases either side made, and compares what each prints.
//
//	mcpdb fill <fixture> <dir>
//	mcpdb dump <fixture> <dir>
//	mcpdb ops <fixture> <dir>
//	mcpdb schema <dir>
package main

import (
	"context"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"time"

	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/internal/sqlitedb"
	"github.com/samir2015dzh/aide/pkg/mcpgw"
	"github.com/samir2015dzh/aide/pkg/relay"
)

type fixture struct {
	Base           int64  `json:"base"`
	Owner          string `json:"owner"`
	Clients        []fClient
	Authorizations []fAuthorization
	Connections    []fConnection
	Codes          []fCode
	Tokens         []fToken
	Inboxes        []fInbox
	Doorbells      []fDoorbell
	Rings          []fRing
	WakeLinks      []fWakeLink `json:"wake_links"`
	Hooks          []fHook
	Receipts       []fReceipt
}

type fClient struct {
	ID           string   `json:"id"`
	Source       string   `json:"source"`
	Name         string   `json:"name"`
	URI          string   `json:"uri"`
	RedirectURIs []string `json:"redirect_uris"`
	Verified     bool     `json:"verified"`
	CacheUntil   int64    `json:"cache_until"`
	CreatedAt    int64    `json:"created_at"`
	LastUsed     int64    `json:"last_used"`
}

type fAuthorization struct {
	IDHash        string `json:"id_hash"`
	ClientID      string `json:"client_id"`
	RedirectURI   string `json:"redirect_uri"`
	State         string `json:"state"`
	CodeChallenge string `json:"code_challenge"`
	Resource      string `json:"resource"`
	AccountID     string `json:"account_id"`
	ConnectionID  string `json:"connection_id"`
	CreatedAt     int64  `json:"created_at"`
	ExpiresAt     int64  `json:"expires_at"`
}

type fConnection struct {
	ID          string  `json:"id"`
	AccountID   string  `json:"account_id"`
	AccountHint string  `json:"account_hint"`
	OwnerID     string  `json:"owner_id"`
	ClientID    string  `json:"client_id"`
	ClientName  string  `json:"client_name"`
	State       string  `json:"state"`
	SealedKey   *string `json:"sealed_key"`
	GrantID     string  `json:"grant_id"`
	Grant       *string `json:"grant"`
	RootChain   *string `json:"root_chain"`
	ConsentUA   string  `json:"consent_ua"`
	CreatedAt   int64   `json:"created_at"`
	ApprovedAt  int64   `json:"approved_at"`
	LastUsed    int64   `json:"last_used"`
	EndedAt     int64   `json:"ended_at"`
	EndReason   string  `json:"end_reason"`
}

type fCode struct {
	Hash          string `json:"hash"`
	ConnectionID  string `json:"connection_id"`
	ClientID      string `json:"client_id"`
	RedirectURI   string `json:"redirect_uri"`
	CodeChallenge string `json:"code_challenge"`
	Resource      string `json:"resource"`
	ExpiresAt     int64  `json:"expires_at"`
	UsedAt        int64  `json:"used_at"`
}

type fToken struct {
	Hash         string `json:"hash"`
	Kind         string `json:"kind"`
	ConnectionID string `json:"connection_id"`
	ClientID     string `json:"client_id"`
	FamilyID     string `json:"family_id"`
	CreatedAt    int64  `json:"created_at"`
	ExpiresAt    int64  `json:"expires_at"`
	RotatedAt    int64  `json:"rotated_at"`
	RevokedAt    int64  `json:"revoked_at"`
}

type fInbox struct {
	ConnectionID string `json:"connection_id"`
	Key          string `json:"key"`
	Registered   string `json:"registered"`
	UpdatedAt    int64  `json:"updated_at"`
}

type fDoorbell struct {
	Inbox      string  `json:"inbox"`
	Name       string  `json:"name"`
	URL        string  `json:"url"`
	Auth       *string `json:"auth"`
	Secret     string  `json:"secret"`
	Broken     string  `json:"broken"`
	LastRingAt int64   `json:"last_ring_at"`
	LastStatus int     `json:"last_status"`
	UpdatedAt  int64   `json:"updated_at"`
	Failing    string  `json:"failing"`
	FailStep   string  `json:"fail_step"`
	Failures   int     `json:"failures"`
}

type fRing struct {
	Inbox  string `json:"inbox"`
	Name   string `json:"name"`
	At     int64  `json:"at"`
	Check  bool   `json:"check"`
	As     string `json:"as_name"`
	Status int    `json:"status"`
}

type fProblem struct {
	Field   string `json:"field"`
	Code    string `json:"code"`
	Message string `json:"message"`
}

type fWakeLink struct {
	CodeHash  string     `json:"code_hash"`
	Inbox     string     `json:"inbox"`
	Name      string     `json:"name"`
	ExpiresAt int64      `json:"expires_at"`
	URL       string     `json:"url"`
	AuthHint  string     `json:"auth_hint"`
	Auth      *string    `json:"auth"`
	Secret    *string    `json:"secret"`
	Problems  []fProblem `json:"problems"`
}

type fHook struct {
	ID        string  `json:"id"`
	MachineID string  `json:"machine_id"`
	Kind      string  `json:"kind"`
	Name      string  `json:"name"`
	TokenHash string  `json:"token_hash"`
	Secret    *string `json:"secret"`
	CreatedAt int64   `json:"created_at"`
	UpdatedAt int64   `json:"updated_at"`
}

type fReceipt struct {
	HookID     string `json:"hook_id"`
	ReceiptID  string `json:"receipt_id"`
	Key        string `json:"key"`
	ReceivedAt int64  `json:"received_at"`
	Source     string `json:"source"`
	Event      string `json:"event"`
	Summary    string `json:"summary"`
	Duplicates int    `json:"duplicates"`
	Test       bool   `json:"test"`
}

var ctx = context.Background()

func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "mcpdb:", err)
		os.Exit(1)
	}
}

func t(ms int64) time.Time {
	if ms == 0 {
		return time.Time{}
	}
	return time.UnixMilli(ms)
}

func ms(t time.Time) int64 {
	if t.IsZero() {
		return 0
	}
	return t.UnixMilli()
}

func unhex(s string) []byte {
	b, err := hex.DecodeString(s)
	must(err)
	return b
}

func unhexp(s *string) []byte {
	if s == nil {
		return nil
	}
	return unhex(*s)
}

func hexOf(b []byte) any {
	if b == nil {
		return nil
	}
	return hex.EncodeToString(b)
}

func aad(what, id string) []byte { return []byte("aide-mcpdb\x00" + what + "\x00" + id) }

type world struct {
	fx    fixture
	b     *mcpgw.SQLBackend
	vault mcpgw.Vault
}

func (w *world) seal(s *string, what, id string) []byte {
	if s == nil {
		return nil
	}
	out, err := w.vault.Seal([]byte(*s), aad(what, id))
	must(err)
	return out
}

func (w *world) open(b []byte, what, id string) any {
	if b == nil {
		return nil
	}
	p, err := w.vault.Open(b, aad(what, id))
	if err != nil {
		return map[string]any{"error": err.Error()}
	}
	return map[string]any{"opened": string(p)}
}

func load(fixturePath, dir string) *world {
	raw, err := os.ReadFile(fixturePath)
	must(err)
	w := &world{}
	must(json.Unmarshal(raw, &w.fx))
	db, err := sqlitedb.Open(filepath.Join(dir, "mcp.db"), []string{mcpgw.Schema(false)})
	must(err)
	w.b = &mcpgw.SQLBackend{DB: db}
	w.vault, err = mcpgw.KeyFileVault(filepath.Join(dir, "mcp-vault.key"), true)
	must(err)
	return w
}

// create makes mcp.db as the relay does: its migration, then the tables
// the gateway makes when it starts.
func create(dir string) {
	quiet := slog.New(slog.NewTextHandler(io.Discard, nil))
	srv, err := relay.New(relay.Config{DataDir: filepath.Join(dir, "relay"), Logger: quiet})
	must(err)
	db, err := sqlitedb.Open(filepath.Join(dir, "mcp.db"), []string{mcpgw.Schema(false)})
	must(err)
	vault, err := mcpgw.KeyFileVault(filepath.Join(dir, "mcp-vault.key"), true)
	must(err)
	gw, err := mcpgw.New(mcpgw.Config{Issuer: "http://127.0.0.1:1", ResourceURL: "http://127.0.0.1:1/mcp/k", Relay: srv,
		Backend: &mcpgw.SQLBackend{DB: db}, Vault: vault, Accounts: mcpgw.SingleOwner{Relay: srv}, Logger: quiet})
	must(err)
	gw.Close()
	db.Close()
}

func (w *world) doorbell(d fDoorbell) *mcpgw.Doorbell {
	secret := d.Secret
	return &mcpgw.Doorbell{OwnerID: w.fx.Owner, Inbox: d.Inbox, Name: d.Name, URL: d.URL,
		SealedAuth: w.seal(d.Auth, "auth", d.Inbox+"/"+d.Name), SealedSecret: w.seal(&secret, "secret", d.Inbox+"/"+d.Name),
		Broken: d.Broken, LastRingAt: t(d.LastRingAt), LastStatus: d.LastStatus, UpdatedAt: t(d.UpdatedAt),
		Failing: d.Failing, FailStep: d.FailStep, Failures: d.Failures}
}

func (w *world) fill() {
	fx := w.fx
	for _, c := range fx.Clients {
		must(w.b.PutClient(ctx, &mcpgw.Client{ID: c.ID, Source: c.Source, Name: c.Name, URI: c.URI, RedirectURIs: c.RedirectURIs,
			Verified: c.Verified, CacheUntil: t(c.CacheUntil), CreatedAt: t(c.CreatedAt), LastUsed: t(c.LastUsed)}))
	}
	for _, a := range fx.Authorizations {
		must(w.b.PutAuthorization(ctx, &mcpgw.Authorization{IDHash: unhex(a.IDHash), ClientID: a.ClientID, RedirectURI: a.RedirectURI,
			State: a.State, CodeChallenge: a.CodeChallenge, Resource: a.Resource, AccountID: a.AccountID, ConnectionID: a.ConnectionID,
			CreatedAt: t(a.CreatedAt), ExpiresAt: t(a.ExpiresAt)}))
	}
	for _, c := range fx.Connections {
		must(w.b.PutConnection(ctx, &mcpgw.Connection{ID: c.ID, AccountID: c.AccountID, AccountHint: c.AccountHint, OwnerID: c.OwnerID,
			ClientID: c.ClientID, ClientName: c.ClientName, State: c.State, SealedKey: w.seal(c.SealedKey, "key", c.ID), GrantID: c.GrantID,
			Grant: unhexp(c.Grant), RootChain: unhexp(c.RootChain), ConsentUA: c.ConsentUA, CreatedAt: t(c.CreatedAt),
			ApprovedAt: t(c.ApprovedAt), LastUsed: t(c.LastUsed), EndedAt: t(c.EndedAt), EndReason: c.EndReason}))
	}
	for _, c := range fx.Codes {
		must(w.b.PutCode(ctx, &mcpgw.Code{Hash: unhex(c.Hash), ConnectionID: c.ConnectionID, ClientID: c.ClientID, RedirectURI: c.RedirectURI,
			CodeChallenge: c.CodeChallenge, Resource: c.Resource, ExpiresAt: t(c.ExpiresAt), UsedAt: t(c.UsedAt)}))
	}
	for _, k := range fx.Tokens {
		must(w.b.PutToken(ctx, &mcpgw.Token{Hash: unhex(k.Hash), Kind: k.Kind, ConnectionID: k.ConnectionID, ClientID: k.ClientID,
			FamilyID: k.FamilyID, CreatedAt: t(k.CreatedAt), ExpiresAt: t(k.ExpiresAt), RotatedAt: t(k.RotatedAt), RevokedAt: t(k.RevokedAt)}))
	}
	for _, i := range fx.Inboxes {
		key := i.Key
		must(w.b.PutInbox(ctx, &mcpgw.Inbox{ConnectionID: i.ConnectionID, SealedKey: w.seal(&key, "inbox", i.ConnectionID),
			Registered: i.Registered, UpdatedAt: t(i.UpdatedAt)}))
	}
	for _, d := range fx.Doorbells {
		must(w.b.PutDoorbell(ctx, w.doorbell(d)))
	}
	for _, r := range fx.Rings {
		must(w.b.AddRing(ctx, &mcpgw.Doorbell{OwnerID: fx.Owner, Inbox: r.Inbox, Name: r.Name}, mcpgw.WakeRing{At: t(r.At), Check: r.Check, As: r.As, Status: r.Status}))
	}
	for _, l := range fx.WakeLinks {
		var ps []*relayv1.WakeProblem
		for _, p := range l.Problems {
			ps = append(ps, &relayv1.WakeProblem{Field: p.Field, Code: p.Code, Message: p.Message})
		}
		must(w.b.PutWakeLink(ctx, &mcpgw.WakeLink{CodeHash: l.CodeHash, OwnerID: fx.Owner, Inbox: l.Inbox, Name: l.Name, ExpiresAt: t(l.ExpiresAt),
			URL: l.URL, AuthHint: l.AuthHint, SealedAuth: w.seal(l.Auth, "wake-auth", l.CodeHash), SealedSecret: w.seal(l.Secret, "wake-secret", l.CodeHash),
			Problems: ps}))
	}
	for _, h := range fx.Hooks {
		must(w.b.PutHook(ctx, &mcpgw.Hook{ID: h.ID, OwnerID: fx.Owner, MachineID: h.MachineID, Kind: h.Kind, Name: h.Name,
			TokenHash: unhex(h.TokenHash), SealedSecret: w.seal(h.Secret, "hook", h.ID), CreatedAt: t(h.CreatedAt), UpdatedAt: t(h.UpdatedAt)}))
	}
	for _, r := range fx.Receipts {
		must(w.b.AddHookReceipt(ctx, receipt(r)))
	}
}

func receipt(r fReceipt) *mcpgw.HookReceipt {
	return &mcpgw.HookReceipt{HookID: r.HookID, ReceiptID: r.ReceiptID, Key: r.Key, ReceivedAt: t(r.ReceivedAt), Source: r.Source,
		Event: r.Event, Summary: r.Summary, Duplicates: r.Duplicates, Test: r.Test}
}

// ---------------------------------------------------------------------------
// What a dump prints: times in milliseconds, bytes in hex, a sealed value
// opened.

func (w *world) client(c *mcpgw.Client) any {
	if c == nil {
		return nil
	}
	uris := c.RedirectURIs
	if uris == nil {
		uris = []string{}
	}
	return map[string]any{"id": c.ID, "source": c.Source, "name": c.Name, "uri": c.URI, "redirect_uris": uris, "verified": c.Verified,
		"cache_until": ms(c.CacheUntil), "created_at": ms(c.CreatedAt), "last_used": ms(c.LastUsed)}
}

func (w *world) connection(c *mcpgw.Connection) any {
	if c == nil {
		return nil
	}
	return map[string]any{"id": c.ID, "account_id": c.AccountID, "account_hint": c.AccountHint, "owner_id": c.OwnerID,
		"client_id": c.ClientID, "client_name": c.ClientName, "state": c.State, "live": c.Live(), "sealed_key": w.open(c.SealedKey, "key", c.ID),
		"grant_id": c.GrantID, "grant": hexOf(c.Grant), "root_chain": hexOf(c.RootChain), "consent_ua": c.ConsentUA,
		"created_at": ms(c.CreatedAt), "approved_at": ms(c.ApprovedAt), "last_used": ms(c.LastUsed), "ended_at": ms(c.EndedAt), "end_reason": c.EndReason}
}

func (w *world) connections(cs []*mcpgw.Connection) []any {
	out := []any{}
	for _, c := range cs {
		out = append(out, w.connection(c))
	}
	return out
}

func code(c *mcpgw.Code) any {
	if c == nil {
		return nil
	}
	return map[string]any{"hash": hexOf(c.Hash), "connection_id": c.ConnectionID, "client_id": c.ClientID, "redirect_uri": c.RedirectURI,
		"code_challenge": c.CodeChallenge, "resource": c.Resource, "expires_at": ms(c.ExpiresAt), "used_at": ms(c.UsedAt)}
}

func token(k *mcpgw.Token) any {
	if k == nil {
		return nil
	}
	return map[string]any{"hash": hexOf(k.Hash), "kind": k.Kind, "connection_id": k.ConnectionID, "client_id": k.ClientID,
		"family_id": k.FamilyID, "created_at": ms(k.CreatedAt), "expires_at": ms(k.ExpiresAt), "rotated_at": ms(k.RotatedAt), "revoked_at": ms(k.RevokedAt)}
}

func (w *world) doorbellView(d *mcpgw.Doorbell) any {
	if d == nil {
		return nil
	}
	id := d.Inbox + "/" + d.Name
	return map[string]any{"owner_id": d.OwnerID, "inbox": d.Inbox, "name": d.Name, "url": d.URL, "auth": w.open(d.SealedAuth, "auth", id),
		"secret": w.open(d.SealedSecret, "secret", id), "broken": d.Broken, "last_ring_at": ms(d.LastRingAt), "last_status": d.LastStatus,
		"updated_at": ms(d.UpdatedAt), "failing": d.Failing, "fail_step": d.FailStep, "failures": d.Failures}
}

func (w *world) doorbells(ds []*mcpgw.Doorbell) []any {
	out := []any{}
	for _, d := range ds {
		out = append(out, w.doorbellView(d))
	}
	return out
}

func (w *world) wakeLink(l *mcpgw.WakeLink) any {
	if l == nil {
		return nil
	}
	ps := []any{}
	for _, p := range l.Problems {
		ps = append(ps, map[string]any{"field": p.Field, "code": p.Code, "message": p.Message})
	}
	return map[string]any{"code_hash": l.CodeHash, "owner_id": l.OwnerID, "inbox": l.Inbox, "name": l.Name, "expires_at": ms(l.ExpiresAt),
		"url": l.URL, "auth_hint": l.AuthHint, "auth": w.open(l.SealedAuth, "wake-auth", l.CodeHash),
		"secret": w.open(l.SealedSecret, "wake-secret", l.CodeHash), "problems": ps}
}

func (w *world) wakeLinks(ls []*mcpgw.WakeLink) []any {
	out := []any{}
	for _, l := range ls {
		out = append(out, w.wakeLink(l))
	}
	return out
}

func (w *world) hook(h *mcpgw.Hook) any {
	if h == nil {
		return nil
	}
	return map[string]any{"id": h.ID, "owner_id": h.OwnerID, "machine_id": h.MachineID, "kind": h.Kind, "name": h.Name,
		"token_hash": hexOf(h.TokenHash), "secret": w.open(h.SealedSecret, "hook", h.ID), "created_at": ms(h.CreatedAt), "updated_at": ms(h.UpdatedAt)}
}

func receiptView(r *mcpgw.HookReceipt) any {
	if r == nil {
		return nil
	}
	return map[string]any{"hook_id": r.HookID, "receipt_id": r.ReceiptID, "key": r.Key, "received_at": ms(r.ReceivedAt), "source": r.Source,
		"event": r.Event, "summary": r.Summary, "duplicates": r.Duplicates, "test": r.Test}
}

func receipts(rs []*mcpgw.HookReceipt) []any {
	out := []any{}
	for _, r := range rs {
		out = append(out, receiptView(r))
	}
	return out
}

func get[T any](v T, err error) T {
	must(err)
	return v
}

func (w *world) dump() map[string]any {
	fx, o := w.fx, w.fx.Owner
	out := map[string]any{}
	var l []any
	for _, c := range fx.Clients {
		l = append(l, w.client(get(w.b.GetClient(ctx, c.ID))))
	}
	out["clients"] = l
	l = nil
	for _, a := range fx.Authorizations {
		x := get(w.b.GetAuthorization(ctx, unhex(a.IDHash)))
		if x == nil {
			l = append(l, nil)
			continue
		}
		l = append(l, map[string]any{"id_hash": hexOf(x.IDHash), "client_id": x.ClientID, "redirect_uri": x.RedirectURI, "state": x.State,
			"code_challenge": x.CodeChallenge, "resource": x.Resource, "account_id": x.AccountID, "connection_id": x.ConnectionID,
			"created_at": ms(x.CreatedAt), "expires_at": ms(x.ExpiresAt)})
	}
	out["authorizations"] = l
	l = nil
	for _, c := range fx.Connections {
		l = append(l, w.connection(get(w.b.GetConnection(ctx, c.ID))))
	}
	out["connection_get"] = l
	out["connections_all"] = w.connections(get(w.b.ListConnections(ctx, mcpgw.ConnectionFilter{})))
	out["connections_owner_live"] = w.connections(get(w.b.ListConnections(ctx, mcpgw.ConnectionFilter{OwnerID: o, States: []string{mcpgw.StateActive}})))
	out["connections_account_ended"] = w.connections(get(w.b.ListConnections(ctx, mcpgw.ConnectionFilter{AccountID: "owner", States: []string{mcpgw.StateRevoked, mcpgw.StateExpired}})))
	l = nil
	for _, k := range fx.Tokens {
		l = append(l, token(get(w.b.GetToken(ctx, unhex(k.Hash)))))
	}
	out["tokens"] = l
	l = nil
	for _, i := range fx.Inboxes {
		x := get(w.b.GetInbox(ctx, i.ConnectionID))
		if x == nil {
			l = append(l, nil)
			continue
		}
		l = append(l, map[string]any{"connection_id": x.ConnectionID, "key": w.open(x.SealedKey, "inbox", x.ConnectionID),
			"registered": x.Registered, "updated_at": ms(x.UpdatedAt)})
	}
	out["inboxes"] = l
	out["doorbells_owner"] = w.doorbells(get(w.b.ListDoorbells(ctx, o, "")))
	out["doorbells_cl_1"] = w.doorbells(get(w.b.ListDoorbells(ctx, o, "cl_1")))
	l = nil
	rings := map[string]any{}
	for _, d := range fx.Doorbells {
		l = append(l, w.doorbellView(get(w.b.GetDoorbell(ctx, o, d.Inbox, d.Name))))
		rs := []any{}
		for _, r := range get(w.b.ListRings(ctx, o, d.Inbox, d.Name)) {
			rs = append(rs, map[string]any{"at": ms(r.At), "check": r.Check, "as_name": r.As, "status": r.Status})
		}
		rings[d.Inbox+"/"+d.Name] = rs
	}
	out["doorbell_get"] = l
	out["rings"] = rings
	out["wake_links_all"] = w.wakeLinks(get(w.b.ListWakeLinks(ctx, o, time.Time{})))
	out["wake_links_live"] = w.wakeLinks(get(w.b.ListWakeLinks(ctx, o, t(fx.Base))))
	l = nil
	for _, x := range fx.WakeLinks {
		l = append(l, w.wakeLink(get(w.b.GetWakeLink(ctx, x.CodeHash))))
	}
	out["wake_link_get"] = l
	hs := []any{}
	for _, h := range get(w.b.ListOwnerHooks(ctx, o)) {
		hs = append(hs, w.hook(h))
	}
	out["hooks_owner"] = hs
	l = nil
	rcpts := map[string]any{}
	for _, h := range fx.Hooks {
		l = append(l, w.hook(get(w.b.GetHook(ctx, h.ID))))
		rcpts[h.ID] = receipts(get(w.b.ListHookReceipts(ctx, h.ID, 100)))
	}
	out["hook_get"] = l
	out["receipts"] = rcpts
	out["receipts_hk_1_last"] = receipts(get(w.b.ListHookReceipts(ctx, "hk_1", 1)))
	out["find_receipt"] = receiptView(get(w.b.FindHookReceipt(ctx, "hk_1", "d-1", t(fx.Base-1000))))
	out["find_receipt_late"] = receiptView(get(w.b.FindHookReceipt(ctx, "hk_1", "d-1", t(fx.Base))))
	out["get_receipt"] = receiptView(get(w.b.GetHookReceipt(ctx, "hk_1", "r_2")))
	out["get_receipt_none"] = receiptView(get(w.b.GetHookReceipt(ctx, "hk_2", "r_1")))
	return out
}

// ops makes the same changes the Rust test makes, and prints what each
// said, then the dump.
func (w *world) ops() map[string]any {
	fx, o, B := w.fx, w.fx.Owner, w.fx.Base
	out := map[string]any{}
	useCode := func(h string, at int64) any {
		c, first, err := w.b.UseCode(ctx, unhex(h), t(at))
		must(err)
		return map[string]any{"code": code(c), "first": first}
	}
	out["use_1"] = useCode("c0de", B)
	out["use_2"] = useCode("c0de", B+5)
	out["use_old"] = useCode("01d0", B)
	out["use_none"] = useCode("ffff", B)
	out["rotate_1"] = get(w.b.RotateToken(ctx, unhex("bb01"), t(B)))
	out["rotate_2"] = get(w.b.RotateToken(ctx, unhex("bb01"), t(B+1)))
	must(w.b.RevokeTokens(ctx, "", "f2", t(B+2)))
	must(w.b.RevokeTokens(ctx, "c1", "", t(B+3)))
	must(w.b.RevokeTokens(ctx, "c1", "", t(B+4)))
	for i := int64(1); i <= 7; i++ {
		must(w.b.AddRing(ctx, &mcpgw.Doorbell{OwnerID: o, Inbox: "cl_1"}, mcpgw.WakeRing{At: t(B + i), Check: i%2 == 0, As: "ops", Status: 200 + int(i)}))
	}
	must(w.b.AddRing(ctx, &mcpgw.Doorbell{OwnerID: o, Inbox: "cl_1"}, mcpgw.WakeRing{At: t(B + 7), Status: 1}))
	d1 := get(w.b.GetDoorbell(ctx, o, "cl_1", "ops"))
	stale := *d1
	stale.Broken, stale.Failures, stale.UpdatedAt = "stale", 0, t(B)
	must(w.b.UpdateDoorbellHealth(ctx, &stale, t(B-999)))
	fresh := *d1
	fresh.Broken, fresh.Failing, fresh.FailStep, fresh.Failures, fresh.LastRingAt, fresh.LastStatus, fresh.UpdatedAt = "stopped", "", "", 0, t(B), 403, t(B+1)
	must(w.b.UpdateDoorbellHealth(ctx, &fresh, t(B-20)))
	d0 := w.doorbell(fx.Doorbells[0])
	d0.Failing, d0.FailStep, d0.Failures, d0.UpdatedAt = "429", "post", 1, t(B+2)
	must(w.b.PutDoorbell(ctx, d0))
	must(w.b.DeleteDoorbell(ctx, o, "cl_2", ""))
	must(w.b.AddHookReceipt(ctx, receipt(fReceipt{HookID: "hk_1", ReceiptID: "r_9", Key: "d-9", ReceivedAt: B + 1, Source: "github", Event: "issues", Summary: "opened"})))
	must(w.b.CountHookDuplicate(ctx, "hk_1", "r_1"))
	must(w.b.CountHookDuplicate(ctx, "hk_1", "r_1"))
	must(w.b.PruneHookReceipts(ctx, "hk_1", t(B-60)))
	c0 := fx.Clients[0]
	must(w.b.PutClient(ctx, &mcpgw.Client{ID: c0.ID, Source: "cimd", Name: "Claude 2", URI: c0.URI, RedirectURIs: []string{"https://claude.ai/new"},
		CacheUntil: t(B + 2000), CreatedAt: t(1), LastUsed: t(B)}))
	a0 := fx.Authorizations[0]
	must(w.b.PutAuthorization(ctx, &mcpgw.Authorization{IDHash: unhex(a0.IDHash), ClientID: "ignored", AccountID: "owner", ConnectionID: "c1",
		CreatedAt: t(1), ExpiresAt: t(B + 900000)}))
	c3 := get(w.b.GetConnection(ctx, "c3"))
	c3.ClientName, c3.LastUsed, c3.AccountID = "Renamed", t(B), "not-changed"
	must(w.b.PutConnection(ctx, c3))
	in := get(w.b.GetInbox(ctx, "c1"))
	in.Registered, in.UpdatedAt = "", t(B)
	must(w.b.PutInbox(ctx, in))
	must(w.b.DeleteWakeLink(ctx, "w1"))
	must(w.b.Sweep(ctx, t(B)))
	must(w.b.DeleteHook(ctx, "hk_2"))
	must(w.b.DeleteInbox(ctx, "nothing"))
	out["dump"] = w.dump()
	return out
}

func schema(dir string) map[string]any {
	db, err := sql.Open("sqlite", "file:"+filepath.Join(dir, "mcp.db")+"?mode=ro")
	must(err)
	defer db.Close()
	var v int
	must(db.QueryRow("PRAGMA user_version").Scan(&v))
	rows, err := db.Query("SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master ORDER BY name")
	must(err)
	defer rows.Close()
	objs := []any{}
	for rows.Next() {
		var typ, name, tbl, s string
		must(rows.Scan(&typ, &name, &tbl, &s))
		objs = append(objs, map[string]any{"type": typ, "name": name, "tbl_name": tbl, "sql": s})
	}
	must(rows.Err())
	return map[string]any{"user_version": v, "objects": objs}
}

func show(v any) {
	e := json.NewEncoder(os.Stdout)
	e.SetIndent("", " ")
	must(e.Encode(v))
}

func main() {
	if len(os.Args) < 3 {
		fmt.Fprintln(os.Stderr, "usage: mcpdb fill|dump|ops <fixture> <dir>; mcpdb schema <dir>")
		os.Exit(2)
	}
	switch os.Args[1] {
	case "fill":
		create(os.Args[3])
		load(os.Args[2], os.Args[3]).fill()
	case "dump":
		show(load(os.Args[2], os.Args[3]).dump())
	case "ops":
		show(load(os.Args[2], os.Args[3]).ops())
	case "schema":
		show(schema(os.Args[2]))
	default:
		fmt.Fprintln(os.Stderr, "mcpdb: no command", os.Args[1])
		os.Exit(2)
	}
}
