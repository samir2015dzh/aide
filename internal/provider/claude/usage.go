package claude

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/url"
	"os"
	"regexp"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Claude plan usage (docs/claude-usage.md). aided reads the account's OAuth
// token on the machine (tokencache.go), asks Anthropic's usage endpoint how
// full each rate-limit window is, and — when auto-renew is on — refreshes
// the token in place before it expires. The scheduler paces work by the
// result; the token itself never leaves the machine.

// Default endpoints (undocumented and liable to change; overridable for
// tests and in case they move).
const (
	defaultUsageURL = "https://api.anthropic.com/api/oauth/usage"
	defaultTokenURL = "https://console.anthropic.com/v1/oauth/token"
	oauthBetaHeader = "oauth-2025-04-20"
)

// renewLeeway refreshes a token this long before it would expire.
const renewLeeway = 10 * time.Minute

// Window is one rate-limit window's reading: the same as an agent's check
// says it (provider.UsageWindow, 工单 #143), so both are one reading.
type Window = provider.UsageWindow

// Usage is a reading of the account's plan usage.
type Usage struct {
	Windows   []Window
	FetchedAt time.Time
	// Unavailable is empty on success, else why there is no reading:
	// "signed_out", "no_token", "api_error", "parse_error", "unsupported".
	// parse_error: the endpoint answered, but not with a JSON object.
	Unavailable string
	// Renew is the last auto-renew outcome: "", "renewed", "renew_failed".
	Renew string
	// Detail is the one-line diagnosis behind api_error / parse_error (and a
	// failed renew): the HTTP status and a summary of the answer, or the
	// transport error with its host. Never a token, header or URL path.
	Detail string
	// Source is where a reading came from: "claude_code_cache" (CacheUsage,
	// 工单 #104), "claude_code" (CLIUsage), "claude_code_check" (asked at
	// Claude Code's check, get_usage, 工单 #143) or "api" (UsageReader); set
	// by whoever chose between them.
	Source string
	// Plan is the plan, when the source says it ("max"; get_usage does).
	Plan string
}

// UsageReader reads plan usage. The zero value works (real endpoints, real
// token sources, no auto-renew); set the fields to override a seam.
type UsageReader struct {
	// AutoRenew refreshes an expiring token and writes it back.
	AutoRenew bool
	// HTTP is the client for both endpoints (nil: a 15s-timeout default).
	HTTP *http.Client
	// UsageURL, TokenURL override the endpoints ("": the defaults).
	UsageURL, TokenURL string
	// Now overrides the clock (nil: time.Now).
	Now func() time.Time
	// Home, AppData, LocalAppData override discovery ("": from the OS).
	Home, AppData, LocalAppData string
	// keyFn overrides the OSCrypt key lookup (nil: the real one). Tests set
	// it to supply a known key.
	keyFn oscryptKeyFunc
	// Log is where renew outcomes go (never a token); nil: slog default.
	Log *slog.Logger

	// unsaved is a renewed token its source did not take (withUnsaved).
	unsavedMu sync.Mutex
	unsaved   *unsavedToken
}

// unsavedToken is a renewed token whose write-back failed, and the refresh
// token spent on it, which its source still holds.
type unsavedToken struct {
	tok   oauthToken
	spent string
}

func (r *UsageReader) now() time.Time {
	if r.Now != nil {
		return r.Now()
	}
	return time.Now()
}

func (r *UsageReader) httpClient() *http.Client {
	if r.HTTP != nil {
		return r.HTTP
	}
	return &http.Client{Timeout: 15 * time.Second}
}

func (r *UsageReader) log() *slog.Logger {
	if r.Log != nil {
		return r.Log
	}
	return slog.Default()
}

func (r *UsageReader) home() string {
	if r.Home != "" {
		return r.Home
	}
	h, _ := os.UserHomeDir()
	return h
}

func (r *UsageReader) appData() string {
	if r.AppData != "" {
		return r.AppData
	}
	return os.Getenv("APPDATA")
}

func (r *UsageReader) localAppData() string {
	if r.LocalAppData != "" {
		return r.LocalAppData
	}
	return os.Getenv("LOCALAPPDATA")
}

// Read performs one fetch. It never blocks on more than the HTTP client's
// timeout and never returns a token in any field.
func (r *UsageReader) Read(ctx context.Context) Usage {
	now := r.now()
	tok, reason := findToken(r.home(), r.appData(), r.localAppData(), r.keyFn)
	if reason != "" {
		return Usage{Unavailable: reason, FetchedAt: now}
	}
	tok = r.withUnsaved(tok)
	var renew, renewDetail string
	if r.AutoRenew && r.needsRenew(tok) {
		newTok, err := r.renew(ctx, tok)
		if err != nil && newTok.access != "" {
			// Renewed, but its source did not take it: kept (withUnsaved).
			tok, renew, renewDetail = newTok, "renewed", "renew: "+redactErr(err)
			r.log().Warn("Claude usage: renewed the access token but could not save it; it is kept, and saved at a later reading",
				"err", redactErr(err))
		} else if err != nil {
			renew, renewDetail = "renew_failed", "renew: "+redactErr(err)
			r.log().Warn("Claude usage: could not renew the access token; the owner may need to sign in to Claude Desktop again",
				"err", redactErr(err))
			if !tok.expiresAt.IsZero() && !tok.expiresAt.After(now) {
				// Already expired and we could not renew: nothing to read.
				return Usage{Unavailable: "signed_out", FetchedAt: now, Renew: renew, Detail: renewDetail}
			}
			// Not yet expired: try the current token anyway.
		} else {
			tok, renew = newTok, "renewed"
		}
	}
	windows, err := r.fetchUsage(ctx, tok.access)
	if err != nil {
		detail := joinDetail(redactErr(err), renewDetail)
		if errors.Is(err, errUsageParse) {
			r.log().Warn("Claude usage: the usage endpoint's answer could not be parsed", "detail", detail)
			return Usage{Unavailable: "parse_error", FetchedAt: now, Renew: renew, Detail: detail}
		}
		r.log().Warn("Claude usage: the usage endpoint failed", "detail", detail)
		return Usage{Unavailable: "api_error", FetchedAt: now, Renew: renew, Detail: detail}
	}
	return Usage{Windows: windows, FetchedAt: now, Renew: renew, Detail: renewDetail}
}

func (r *UsageReader) needsRenew(t oauthToken) bool {
	if t.refresh == "" || t.expiresAt.IsZero() {
		return false
	}
	return !t.expiresAt.After(r.now().Add(renewLeeway))
}

// ---- usage endpoint -----------------------------------------------------

func (r *UsageReader) usageURL() string {
	if r.UsageURL != "" {
		return r.UsageURL
	}
	// A stand-in endpoint for tests and diagnosis (docs/claude-usage.md).
	if u := os.Getenv("AIDE_CLAUDE_USAGE_URL"); u != "" {
		return u
	}
	return defaultUsageURL
}

// windowJSON is one window in the endpoint's response; a window the account
// has none of comes as JSON null and is skipped.
type windowJSON struct {
	Utilization float64   `json:"utilization"`
	ResetsAt    time.Time `json:"resets_at"`
}

// errUsageParse: the usage endpoint answered 200, but not with a JSON
// object; told apart from the endpoint failing (parse_error, not api_error).
var errUsageParse = errors.New("usage endpoint: the answer is not a JSON object")

// windowsFromBody reads the windows out of the endpoint's answer, leniently:
// the endpoint adds keys over time (limits, weekly_scoped_shares and
// member_dashboard_available came as arrays and a bool, and decoding every
// key as a window failed the whole reading). A key is a window when its
// value is an object with a numeric utilization; any other key is skipped,
// and a resets_at that is missing, null or not a time leaves the time
// unknown rather than the window out. Only an answer that is no JSON object
// at all is an error.
func windowsFromBody(body []byte) ([]Window, error) {
	var top map[string]json.RawMessage
	if err := json.Unmarshal(body, &top); err != nil || top == nil {
		return nil, fmt.Errorf("%w: %s", errUsageParse, bodySummary(body))
	}
	raw := map[string]*windowJSON{}
	for k, v := range top {
		var w struct {
			Utilization *float64        `json:"utilization"`
			ResetsAt    json.RawMessage `json:"resets_at"`
		}
		if json.Unmarshal(v, &w) != nil || w.Utilization == nil {
			continue // null, an array, a bool, or an object that is no window
		}
		win := &windowJSON{Utilization: *w.Utilization}
		var at time.Time
		if json.Unmarshal(w.ResetsAt, &at) == nil {
			win.ResetsAt = at
		}
		raw[k] = win
	}
	return windowsFromResponse(raw), nil
}

func (r *UsageReader) fetchUsage(ctx context.Context, access string) ([]Window, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, r.usageURL(), nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("Authorization", "Bearer "+access)
	req.Header.Set("anthropic-beta", oauthBetaHeader)
	req.Header.Set("Accept", "application/json")
	resp, err := r.httpClient().Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return nil, err
	}
	if resp.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("usage endpoint: HTTP %d: %s", resp.StatusCode, bodySummary(body))
	}
	ws, err := windowsFromBody(body)
	if err != nil {
		return nil, fmt.Errorf("HTTP 200 (%s): %w", resp.Header.Get("Content-Type"), err)
	}
	return ws, nil
}

// windowsFromResponse turns the response map into windows, skipping nulls,
// with five_hour and seven_day first and the rest in name order (so the UI
// and CLI are stable).
func windowsFromResponse(raw map[string]*windowJSON) []Window {
	order := func(k string) int {
		switch k {
		case "five_hour":
			return 0
		case "seven_day":
			return 1
		default:
			return 2
		}
	}
	keys := make([]string, 0, len(raw))
	for k, v := range raw {
		if v != nil {
			keys = append(keys, k)
		}
	}
	sort.Slice(keys, func(i, j int) bool {
		if order(keys[i]) != order(keys[j]) {
			return order(keys[i]) < order(keys[j])
		}
		return keys[i] < keys[j]
	})
	var out []Window
	for _, k := range keys {
		out = append(out, Window{Key: k, Utilization: raw[k].Utilization, ResetsAt: raw[k].ResetsAt})
	}
	return out
}

// ---- token refresh ------------------------------------------------------

func (r *UsageReader) tokenURL() string {
	if r.TokenURL != "" {
		return r.TokenURL
	}
	return defaultTokenURL
}

// renew exchanges the refresh token for a new access token and writes the
// new tokens back to their source, confirming the write. When the write
// fails it returns the new token with the error, and keeps it
// (withUnsaved): the token endpoint may have voided the refresh token it
// spent, the one the source still holds (工单 #239 P-04).
func (r *UsageReader) renew(ctx context.Context, t oauthToken) (oauthToken, error) {
	reqBody, _ := json.Marshal(map[string]string{
		"grant_type":    "refresh_token",
		"refresh_token": t.refresh,
		"client_id":     t.clientID,
	})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, r.tokenURL(), bytes.NewReader(reqBody))
	if err != nil {
		return oauthToken{}, err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json")
	resp, err := r.httpClient().Do(req)
	if err != nil {
		return oauthToken{}, err
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return oauthToken{}, err
	}
	if resp.StatusCode != http.StatusOK {
		return oauthToken{}, fmt.Errorf("token endpoint: HTTP %d: %s", resp.StatusCode, errorSummary(body))
	}
	var tr struct {
		AccessToken  string `json:"access_token"`
		RefreshToken string `json:"refresh_token"`
		ExpiresIn    int64  `json:"expires_in"`
	}
	if err := json.Unmarshal(body, &tr); err != nil || tr.AccessToken == "" {
		return oauthToken{}, fmt.Errorf("token endpoint: no access_token")
	}
	newRefresh := tr.RefreshToken
	if newRefresh == "" {
		newRefresh = t.refresh
	}
	expiresAt := t.expiresAt
	if tr.ExpiresIn > 0 {
		expiresAt = r.now().Add(time.Duration(tr.ExpiresIn) * time.Second)
	}
	spent := t.refresh
	t.access, t.refresh, t.expiresAt = tr.AccessToken, newRefresh, expiresAt
	if t.src != nil {
		if err := t.src.write(t.access, t.refresh, t.expiresAt); err != nil {
			r.keepUnsaved(t, spent)
			return t, fmt.Errorf("write-back: %w", err)
		}
	}
	return t, nil
}

// keepUnsaved keeps t, renewed with spent, whose write-back failed.
func (r *UsageReader) keepUnsaved(t oauthToken, spent string) {
	r.unsavedMu.Lock()
	defer r.unsavedMu.Unlock()
	if u := r.unsaved; u != nil && u.tok.refresh == spent {
		spent = u.spent // t renewed one not saved either: the source holds the one before
	}
	r.unsaved = &unsavedToken{tok: t, spent: spent}
}

// withUnsaved is tok, or, while tok's source still holds the refresh token
// spent on it, the renewed token kept by keepUnsaved, its write-back tried
// again.
func (r *UsageReader) withUnsaved(tok oauthToken) oauthToken {
	r.unsavedMu.Lock()
	defer r.unsavedMu.Unlock()
	u := r.unsaved
	if u == nil {
		return tok
	}
	if tok.refresh != u.spent { // the source moved on (renewed elsewhere, signed in again)
		r.unsaved = nil
		return tok
	}
	held := u.tok
	held.src = tok.src
	if held.src == nil || held.src.write(held.access, held.refresh, held.expiresAt) == nil {
		r.unsaved = nil
	}
	return held
}

// redactErr keeps a logged error from carrying anything but an error's
// shape. Our own errors never embed the token (it travels only in the
// Authorization header, never in a URL), but a transport error wraps the
// request URL, so this strips a *url.Error down to its op, the host, and
// the underlying cause — never the path or any query.
func redactErr(err error) string {
	if err == nil {
		return ""
	}
	var ue *url.Error
	if errors.As(err, &ue) {
		host := ue.URL
		if u, perr := url.Parse(ue.URL); perr == nil && u.Host != "" {
			host = u.Host
		}
		return fmt.Sprintf("%s %s: %v", ue.Op, host, ue.Err)
	}
	return err.Error()
}

// bodySummary is a short, safe look at an answer for the diagnosis: the
// error type and message when it is Anthropic's error JSON, else the first
// bytes of the body with anything token-like masked.
func bodySummary(body []byte) string {
	if s := errorSummary(body); s != "" {
		return s
	}
	return clip(body)
}

// errorSummary reads Anthropic's error shape — {"type":"error","error":
// {"type":..., "message":...}} — or the OAuth one ({"error":...,
// "error_description":...}); "" when the body is neither. Only the token
// endpoint's errors use this alone: its successful answer carries tokens,
// so its raw body is never shown.
func errorSummary(body []byte) string {
	var e struct {
		Error json.RawMessage `json:"error"`
		Desc  string          `json:"error_description"`
	}
	if json.Unmarshal(body, &e) != nil || len(e.Error) == 0 {
		return ""
	}
	var inner struct {
		Type    string `json:"type"`
		Message string `json:"message"`
	}
	var code string
	if json.Unmarshal(e.Error, &inner) == nil && (inner.Type != "" || inner.Message != "") {
		return string(clip([]byte(joinDetailColon(inner.Type, inner.Message))))
	}
	if json.Unmarshal(e.Error, &code) == nil && code != "" {
		return string(clip([]byte(joinDetailColon(code, e.Desc))))
	}
	return ""
}

// summaryMax is how much of an answer the diagnosis keeps.
const summaryMax = 200

// tokenLike masks anything that could be a credential if an answer ever
// echoed one: Anthropic's key/token prefixes and any long unbroken run of
// token characters.
var tokenLike = regexp.MustCompile(`sk-ant-[A-Za-z0-9_\-]+|[A-Za-z0-9_\-\.+/=]{40,}`)

// clip collapses whitespace, drops control characters, masks token-like
// runs and cuts to summaryMax.
func clip(body []byte) string {
	if len(bytes.TrimSpace(body)) == 0 {
		return "(empty body)"
	}
	s := strings.Join(strings.Fields(strings.ToValidUTF8(string(body), "?")), " ")
	s = strings.Map(func(r rune) rune {
		if r < 0x20 || r == 0x7f {
			return -1
		}
		return r
	}, s)
	s = tokenLike.ReplaceAllString(s, "[redacted]")
	if r := []rune(s); len(r) > summaryMax {
		s = string(r[:summaryMax]) + "…"
	}
	return s
}

func joinDetailColon(a, b string) string {
	if a == "" || b == "" {
		return a + b
	}
	return a + ": " + b
}

func joinDetail(a, b string) string {
	if a == "" || b == "" {
		return a + b
	}
	return a + "; " + b
}
