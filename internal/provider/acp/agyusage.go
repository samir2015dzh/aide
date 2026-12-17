package acp

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"golang.org/x/mod/semver"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Antigravity's plan usage (工单 #185): asked of its ACP server's own
// /usage command, which the server answers itself — no model turn, nothing
// spent — from its sign-in's quota summary. Aide sends nothing to Google and
// reads none of its credentials. Asked when its check is on purpose and it
// is signed in (provider.AsksUsage), on a process of its own, like the
// model catalog; /usage needs a session, so one is opened in an empty
// folder and, once the process is gone, its files are taken out of the
// server's own folder again: that session id's, nothing else (a check
// leaves no session in its records, discoverModels' rule).

// usageWait bounds the whole ask: the server starts its harness for the
// session.
const usageWait = 45 * time.Second

// firstWithUsage: the first version of Antigravity's ACP server known to
// answer /usage itself (its _version.py, read 2026-11-30).
const firstWithUsage = "v1.5.2"

// offersWait: how long after its session starts it may take to name its
// commands (it does at once, after its answer).
var offersWait = 5 * time.Second

func (p *Provider) antigravityUsage(ctx context.Context, version, bin string, pre, env []string) *provider.PlanUsage {
	u := &provider.PlanUsage{At: time.Now()}
	// A server older than the first known with /usage (its version as the
	// check's handshake said) is not asked at all: nothing started.
	if v := "v" + strings.TrimPrefix(version, "v"); !semver.IsValid(v) || semver.Compare(v, firstWithUsage) < 0 {
		u.Unavailable, u.Detail = provider.UsageNone, "antigravity /usage: its server ("+cmp.Or(version, "no version")+") is older than "+firstWithUsage+", which has /usage"
		return u
	}
	failed := func(why string) *provider.PlanUsage {
		u.Unavailable, u.Detail = provider.UsageFailed, "antigravity /usage: "+why
		return u
	}
	ctx, cancel := context.WithTimeout(ctx, usageWait)
	defer cancel()
	dir, err := os.MkdirTemp("", "aide-acp-usage-")
	if err != nil {
		return failed(err.Error())
	}
	defer os.RemoveAll(dir)
	proc, err := provider.StartProc(ctx, bin, p.args(bin, pre), dir, env)
	if err != nil {
		return failed("not started")
	}
	sessionID := ""
	defer func() {
		proc.Stop(3 * time.Second)
		forgetACPSession(env, sessionID)
	}()
	s := &session{name: p.Name(), proc: proc, ctx: ctx, events: make(chan provider.Event, 256), pending: map[int64]func(rpcResult){},
		known: map[string]*toolCall{}, calls: map[string]provider.Decision{}, finished: map[string]bool{},
		gate: func(context.Context, provider.ToolAction) provider.Decision {
			return provider.Decision{Reason: "plan usage only"}
		}}
	// What it says, as drafts while "prompting" (held lines are none here).
	var said strings.Builder
	var saidMu sync.Mutex
	var lastChunk time.Time
	var eventsClosed bool
	go func() {
		record := func(e provider.Event) {
			if e.Kind == provider.EventAgentDraft || e.Kind == provider.EventAgentMessage {
				saidMu.Lock()
				said.WriteString(e.Text)
				lastChunk = time.Now()
				saidMu.Unlock()
			}
		}
		for {
			select {
			case e, ok := <-s.events:
				if !ok {
					saidMu.Lock()
					eventsClosed = true
					saidMu.Unlock()
					return
				}
				record(e)
			case <-proc.Done():
				for e := range s.events {
					record(e)
				}
				saidMu.Lock()
				eventsClosed = true
				saidMu.Unlock()
				return
			}
		}
	}()
	// Whether it offers /usage: an older server, which has none, would take
	// it for a prompt and answer it with the model. Asked only once it said.
	offers := make(chan bool, 1)
	s.onUpdate = func(params json.RawMessage) {
		var u struct {
			Update struct {
				SessionUpdate     string `json:"sessionUpdate"`
				AvailableCommands []struct {
					Name string `json:"name"`
				} `json:"availableCommands"`
			} `json:"update"`
		}
		if json.Unmarshal(params, &u) != nil || u.Update.SessionUpdate != "available_commands_update" {
			return
		}
		has := slices.ContainsFunc(u.Update.AvailableCommands, func(c struct {
			Name string `json:"name"`
		}) bool {
			return c.Name == "usage"
		})
		select {
		case offers <- has:
		default:
		}
	}
	go s.read()
	if _, err := s.call(ctx, "initialize", initializeParamsFor(protocolVersion, p.clientName())); err != nil {
		return failed(rpcWhy(err))
	}
	res, err := s.call(ctx, "session/new", map[string]any{"cwd": filepath.Clean(dir), "mcpServers": []any{}})
	if err != nil {
		return failed(rpcWhy(err))
	}
	var created struct {
		SessionID string `json:"sessionId"`
		Meta      struct {
			Antigravity struct {
				Tier struct {
					Name string `json:"name"`
					ID   string `json:"id"`
				} `json:"tier"`
			} `json:"antigravity"`
		} `json:"_meta"`
	}
	if json.Unmarshal(res, &created) != nil || created.SessionID == "" {
		return failed("no session")
	}
	sessionID = created.SessionID
	s.mu.Lock()
	s.sessionID = sessionID
	s.mu.Unlock()
	u.Plan = created.Meta.Antigravity.Tier.Name
	if u.Plan == "" {
		u.Plan = created.Meta.Antigravity.Tier.ID
	}
	select {
	case has := <-offers:
		if !has {
			u.Unavailable, u.Detail = provider.UsageNone, "antigravity /usage: this version of its server has no /usage"
			return u
		}
	case <-time.After(offersWait):
		u.Unavailable, u.Detail = provider.UsageNone, "antigravity /usage: its server named no commands (an older version, without /usage)"
		return u
	case <-ctx.Done():
		return failed("timed out")
	}
	s.prompting.Store(true)
	if _, err := s.call(ctx, "session/prompt", map[string]any{"sessionId": sessionID,
		"prompt": []any{map[string]any{"type": "text", "text": "/usage"}}}); err != nil {
		return failed(rpcWhy(err))
	}
	// Its updates come before its answer; drain in-flight chunks and wait
	// briefly for multi-chunk output to go quiet so we never truncate after
	// the first newline of the quota section.
	deadline := time.Now().Add(time.Second)
	for {
		saidMu.Lock()
		text := said.String()
		quiet := !lastChunk.IsZero() && time.Since(lastChunk) >= 100*time.Millisecond
		closed := eventsClosed
		saidMu.Unlock()
		hasQuota := strings.Contains(text, "### Quota Limits")
		if (hasQuota && quiet && len(s.events) == 0) || (closed && len(s.events) == 0) || time.Now().After(deadline) {
			windows, why, none := parseAgyUsage(text)
			u.Windows = windows
			switch {
			case none:
				u.Unavailable, u.Detail = provider.UsageNone, "antigravity /usage: "+why
			case len(windows) == 0:
				return failed(why)
			}
			return u
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// ReadAccount says of Antigravity's account whose folder is home ("" its
// normal one) what its check says of the active one's (工单 #294): signed
// in as its settings name a way to (antigravityAuthState), never whom (its
// server names no account), and, usage and signed in, its own /usage asked
// with that folder. The other ACP agents take no account.
func (p *Provider) ReadAccount(ctx context.Context, home, version string, usage bool) provider.AccountReading {
	var r provider.AccountReading
	bin, pre, extra := p.command()
	if p.HomeVar() == "" || !provider.Exists(bin) {
		return r
	}
	env := provider.ProbeEnv(p.PathEnv)
	if home != "" {
		env = append(env, p.HomeVar()+"="+home)
	}
	env = append(env, extra...)
	switch antigravityAuthState(env) {
	case antigravityAuthConfigured:
		r.In, r.Told = true, true
	case antigravityAuthUnconfigured:
		r.Told = true
	}
	if usage && r.In {
		r.Usage = p.antigravityUsage(ctx, version, bin, pre, env)
	}
	return r
}

// rpcWhy says a failed call in a few words, never the server's own text
// (it may carry credentials).
func rpcWhy(err error) string {
	var rpc *rpcError
	switch {
	case errors.Is(err, context.DeadlineExceeded):
		return "timed out"
	case errors.As(err, &rpc) && rpc.Code == codeAuthRequired:
		return "not signed in"
	case errors.As(err, &rpc):
		return fmt.Sprintf("refused (code %d)", rpc.Code)
	}
	return "no answer"
}

// sessionIDRE: Antigravity's server names a session by a UUID; nothing else
// is taken for one to remove.
var sessionIDRE = regexp.MustCompile(`^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$`)

// forgetACPSession takes the files of the session the usage ask opened out
// of the server's own folder (<GEMINI_HOME>/antigravity-acp): its
// conversation (and SQLite's -wal/-shm), the .meta beside it, and the
// harness's brain/<id>. Never the app's folder, never another session's.
func forgetACPSession(env []string, id string) {
	if !sessionIDRE.MatchString(id) {
		return
	}
	home := ""
	for _, e := range env {
		if v, ok := strings.CutPrefix(e, "GEMINI_HOME="); ok && v != "" {
			home = v
		}
	}
	if home == "" {
		h, err := os.UserHomeDir()
		if err != nil || h == "" {
			return
		}
		home = filepath.Join(h, ".gemini")
	}
	acp := filepath.Join(home, "antigravity-acp")
	conv := filepath.Join(acp, "conversations", id)
	for _, p := range []string{conv + ".db", conv + ".db-wal", conv + ".db-shm", conv + ".db-journal", conv + ".meta"} {
		os.Remove(p)
	}
	os.RemoveAll(filepath.Join(acp, "brain", id))
}

// The lines of its answer read (its usage.py): a group, then its limits:
//
//	### Quota Limits
//	- **Gemini Models**
//	  - **Weekly Limit Remaining:** 91% remaining (resets Oct 02, 2026, 08:22 UTC)
var (
	agyGroupRE  = regexp.MustCompile(`^- \*\*(.+)\*\*\s*$`)
	agyBucketRE = regexp.MustCompile(`^\s+- \*\*(.+?):\*\* (\d+)% remaining(?: \(resets (.+)\))?\s*$`)
)

// parseAgyUsage reads the quota part of /usage's answer: each limit given
// as a share left, as a window (how full, when it resets, its group); why
// none came; none: it answered that there are no limits to show (another
// way to sign in, no limits for the plan).
func parseAgyUsage(text string) (windows []provider.UsageWindow, why string, none bool) {
	i := strings.Index(text, "### Quota Limits")
	if i < 0 {
		return nil, "no quota section in its answer", false
	}
	group := ""
	for _, line := range strings.Split(text[i:], "\n")[1:] {
		line = strings.TrimRight(line, "\r")
		switch {
		case strings.HasPrefix(line, "- Unable to retrieve quota status"):
			return nil, "it could not read its quota", false
		case strings.HasPrefix(line, "- Not applicable"):
			return nil, "not signed in with a Google account plan", true
		case strings.HasPrefix(line, "- No quota limits reported"):
			return nil, "no quota limits reported", true
		case strings.HasPrefix(line, "- data not available yet"):
			return nil, "its quota is not known yet", false
		}
		if m := agyGroupRE.FindStringSubmatch(line); m != nil {
			group = strings.TrimSpace(m[1])
			continue
		}
		m := agyBucketRE.FindStringSubmatch(line)
		if m == nil {
			continue
		}
		left, _ := strconv.Atoi(m[2])
		w := provider.UsageWindow{Key: agyWindowKey(m[1]), Utilization: float64(100 - min(max(left, 0), 100)), Label: group}
		if m[3] != "" {
			if t, err := time.Parse("Jan 02, 2006, 15:04 MST", m[3]); err == nil {
				w.ResetsAt = t
			}
		}
		windows = append(windows, w)
	}
	if len(windows) == 0 {
		return nil, "no limit with a share left in its answer", false
	}
	return windows, "", false
}

// agyWindowKey names a limit as the Claude usage endpoint names its windows
// (planusage.go): a week seven_day, five hours five_hour, a day
// window_1440m; another by its own name.
func agyWindowKey(name string) string {
	n := strings.ToLower(name)
	switch {
	case strings.Contains(n, "week"):
		return "seven_day"
	case strings.Contains(n, "5-hour") || strings.Contains(n, "5 hour") || strings.Contains(n, "five"):
		return "five_hour"
	case strings.Contains(n, "daily") || strings.Contains(n, "day"):
		return "window_1440m"
	}
	return "agy_" + strings.Join(strings.FieldsFunc(n, func(r rune) bool { return !('a' <= r && r <= 'z' || '0' <= r && r <= '9') }), "_")
}
