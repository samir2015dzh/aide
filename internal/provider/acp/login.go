package acp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Login runs only the ACP authentication handshake, without creating a session
// or prompting the model. The server's login instructions go to the terminal;
// credentials remain with the agent. Normal sessions never initiate this flow.
// env is added to its environment last: the folder of the account it signs
// in to, when not the one in use (工单 #191); the server writes its
// sign-in there itself.
func (p *Provider) Login(ctx context.Context, method string, output io.Writer, env ...string) error {
	return p.login(ctx, method, false, output, env)
}

// ErrNoLogout: the agent's server offers no ACP logout, so Aide cannot sign
// it out to sign it in afresh (工单 #238).
var ErrNoLogout = errors.New("its ACP server offers no sign-out (ACP logout): update it, or sign it out by hand, then sign in again")

// Relogin is Login after signing the agent out with ACP's logout (工单 #238:
// switching the account it runs with), which takes its server's own
// credentials away; then, signed in, the models the account offers are read
// from a session opened in an empty folder on the same process (never
// prompted), whose records are taken out of the server's folder again once
// it stopped, as its /usage's are (agyusage.go).
func (p *Provider) Relogin(ctx context.Context, method string, output io.Writer, env ...string) error {
	return p.login(ctx, method, true, output, env)
}

func (p *Provider) login(ctx context.Context, method string, relogin bool, output io.Writer, extra []string) error {
	bin, pre, env := p.command()
	env = append(env, extra...)
	if bin == "" {
		return errors.New(p.Command + " not found; install it from Aide's Connect page (Antigravity › Install Antigravity ACP Server), or by hand from the official archive (see docs/antigravity.md)")
	}
	env = append(p.probeEnv(), env...)
	proc, err := provider.StartProc(ctx, bin, append(pre, p.Args...), "", env)
	if err != nil {
		return err
	}
	var mu sync.Mutex
	sessionID := "" // the one the models were read from
	defer func() {
		proc.Stop(time.Second)
		mu.Lock()
		forgetACPSession(env, sessionID)
		mu.Unlock()
	}()
	s := &session{name: p.Name(), proc: proc, ctx: ctx, events: make(chan provider.Event, 256), pending: map[int64]func(rpcResult){},
		known: map[string]*toolCall{}, calls: map[string]provider.Decision{}, finished: map[string]bool{},
		gate: func(context.Context, provider.ToolAction) provider.Decision {
			return provider.Decision{Reason: "login only"}
		}}
	go func() {
		for range s.events {
		}
	}()
	go s.read()
	done := make(chan error, 1)
	go func() {
		res, err := s.call(ctx, "initialize", map[string]any{"protocolVersion": 1,
			"clientInfo": map[string]any{"name": p.clientName(), "version": "0.1.0"}, "clientCapabilities": map[string]any{}})
		if err == nil {
			var init acpInitResult
			if err = json.Unmarshal(res, &init); err == nil {
				if authMethod([]string{method}, init.AuthMethods) == "" {
					var offered []string
					for _, m := range init.AuthMethods {
						offered = append(offered, m.ID)
					}
					err = fmt.Errorf("authentication method %q not offered (available: %s)", method, strings.Join(offered, ", "))
				} else {
					if relogin && !hasCap(init.AgentCapabilities.Auth.Logout) {
						err = ErrNoLogout
					} else if relogin {
						_, err = s.call(ctx, "logout", map[string]any{})
					}
					if err == nil {
						_, err = s.call(ctx, "authenticate", map[string]any{"methodId": method})
					}
					if err == nil && relogin {
						id := p.readModels(ctx, s, modelContext(bin, env))
						mu.Lock()
						sessionID = id
						mu.Unlock()
					}
				}
			}
		}
		done <- err
	}()
	// Proc keeps a bounded stderr tail. Forward new text so a browser-login
	// URL is visible while authenticate waits, not only after it completes.
	previous := ""
	printOutput := func() {
		current := proc.StderrTail()
		if current == previous {
			return
		}
		if delta, ok := strings.CutPrefix(current, previous); ok {
			fmt.Fprint(output, delta)
		} else {
			// The bounded ring wrapped: find the longest suffix of previous
			// that prefixes current so we only print genuinely new bytes.
			overlap := 0
			maxOverlap := min(len(previous), len(current))
			for n := maxOverlap; n > 0; n-- {
				if strings.HasPrefix(current, previous[len(previous)-n:]) {
					overlap = n
					break
				}
			}
			fmt.Fprint(output, current[overlap:])
		}
		previous = current
	}
	tick := time.NewTicker(100 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case err := <-done:
			printOutput()
			return err
		case <-tick.C:
			printOutput()
		case <-ctx.Done():
			return ctx.Err()
		}
	}
}

// readModels reads what the account signed in on s offers, from a new
// session's model option in an empty folder (工单 #238), into the catalog
// under key; it answers the session's id, for its records to be taken out.
func (p *Provider) readModels(ctx context.Context, s *session, key string) string {
	dir, err := os.MkdirTemp("", "aide-acp-models-")
	if err != nil {
		return ""
	}
	defer os.RemoveAll(dir)
	res, err := s.call(ctx, "session/new", map[string]any{"cwd": filepath.Clean(dir), "mcpServers": []any{}})
	if err != nil {
		return ""
	}
	var created struct {
		SessionID string `json:"sessionId"`
	}
	json.Unmarshal(res, &created)
	p.observeModels(key, "isolated", "acp_session", res, true)
	return created.SessionID
}
