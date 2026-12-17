// Package zcode implements the native ZCode coding agent provider
// (`zcode app-server --stdio`, JSON-RPC 2.0 over stdio, 工单 #269).
package zcode

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// Provider drives ZCode via `zcode app-server --stdio` (or ZCode desktop bundle).
type Provider struct {
	Binary  string // optional override for tests
	PathEnv string
}

func (p *Provider) Name() string { return "zcode" }

func (p *Provider) resolveCommand() (bin string, prefixArgs []string, extraEnv []string) {
	if p.Binary != "" {
		return p.Binary, nil, nil
	}
	if envBin := strings.TrimSpace(os.Getenv("ZCODE_BIN")); envBin != "" {
		if _, err := os.Stat(envBin); err == nil {
			return envBin, nil, nil
		}
	}
	pathEnv := p.PathEnv
	if pathEnv == "" {
		pathEnv = shellenv.Path()
	}
	if b := lookInPath("zcode", pathEnv); b != "" {
		return b, nil, nil
	}
	home, _ := os.UserHomeDir()
	// Fallback to ZCode Electron desktop bundle (ELECTRON_RUN_AS_NODE=1 + zcode.cjs).
	switch runtime.GOOS {
	case "darwin":
		for _, root := range []string{"/Applications/ZCode.app", filepath.Join(home, "Applications", "ZCode.app")} {
			helper := filepath.Join(root, "Contents", "Frameworks", "ZCode Helper.app", "Contents", "MacOS", "ZCode Helper")
			script := filepath.Join(root, "Contents", "Resources", "glm", "zcode.cjs")
			if fileExists(helper) && fileExists(script) {
				return helper, []string{script}, []string{"ELECTRON_RUN_AS_NODE=1"}
			}
		}
	case "windows":
		for _, base := range []string{
			filepath.Join(os.Getenv("LOCALAPPDATA"), "Programs", "ZCode"),
			filepath.Join(os.Getenv("ProgramFiles"), "ZCode"),
		} {
			exe := filepath.Join(base, "ZCode.exe")
			script := filepath.Join(base, "resources", "glm", "zcode.cjs")
			if fileExists(exe) && fileExists(script) {
				return exe, []string{script}, []string{"ELECTRON_RUN_AS_NODE=1"}
			}
		}
	}
	return "", nil, nil
}

func fileExists(p string) bool {
	if p == "" {
		return false
	}
	st, err := os.Stat(p)
	return err == nil && !st.IsDir()
}

func lookInPath(name, pathEnv string) string {
	if pathEnv == "" {
		if lp, err := exec.LookPath(name); err == nil {
			return lp
		}
		return ""
	}
	for _, dir := range filepath.SplitList(pathEnv) {
		if dir == "" {
			continue
		}
		names := []string{name}
		if runtime.GOOS == "windows" {
			names = []string{name + ".exe", name + ".cmd", name + ".bat", name}
		}
		for _, n := range names {
			full := filepath.Join(dir, n)
			if fileExists(full) {
				return full
			}
		}
	}
	return ""
}

func zcodeSignedIn() bool {
	if p := strings.TrimSpace(os.Getenv("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE")); p != "" && fileExists(p) {
		return true
	}
	home, err := os.UserHomeDir()
	if err != nil || home == "" {
		return false
	}
	for _, rel := range []string{
		filepath.Join(".zcode", "v2", "provider_config.json"),
		filepath.Join(".zcode", "v2", "credentials.json"),
	} {
		if fileExists(filepath.Join(home, rel)) {
			return true
		}
	}
	return false
}

func (p *Provider) Discover(ctx context.Context) provider.Info {
	bin, prefixArgs, extraEnv := p.resolveCommand()
	info := provider.Info{
		Name:   "zcode",
		Binary: bin,
		// No model switch within a session: it runs the model it was
		// started with (工单 #297). Rollback is Aide's (a fresh
		// conversation told what was dropped), resume its session file.
		Capabilities: &provider.Capabilities{
			SelectModel: true,
			Rollback:    true,
			Resume:      true,
			Restart:     true,
		},
	}
	if bin == "" {
		info.Problem = provider.ProblemNotFound
		info.Detail = "zcode CLI not found in PATH or ZCode app bundle"
		return info
	}
	// As the other agents: the PATH it was found on (a service's is bare:
	// node), its whole process group ended at the limit (工单 #297).
	vctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	args := append(append([]string{}, prefixArgs...), "--version")
	out, problem, detail := provider.Probe(vctx, append(provider.ProbeEnv(p.PathEnv), extraEnv...), bin, args...)
	if problem != provider.ProblemNone {
		info.Problem, info.Detail = problem, detail
		return info
	}
	info.Available = true
	info.Version = firstLine(string(out))
	if zcodeSignedIn() {
		info.LoggedIn = true
	} else {
		info.LoginUnconfirmed = true
	}
	return info
}

func (p *Provider) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	bin, prefixArgs, extraEnv := p.resolveCommand()
	if bin == "" {
		return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, "zcode CLI not found")
	}
	args := append(append([]string{}, prefixArgs...), "app-server", "--stdio")
	env := append(append([]string{}, spec.Env...), extraEnv...)
	proc, err := provider.StartProc(ctx, bin, args, spec.WorkDir, env)
	if err != nil {
		return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, err.Error())
	}
	s := &session{
		proc:    proc,
		model:   spec.Model,
		cwd:     spec.WorkDir,
		events:  make(chan provider.Event, 128),
		done:    make(chan struct{}),
		pending: map[int64]chan rpcMessage{},
	}
	go s.readLoop()

	if _, err := s.call(ctx, "initialize", map[string]any{
		"clientInfo": map[string]any{"name": "aide", "version": "1.0.0"},
	}); err != nil {
		_ = s.Close()
		return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, "zcode initialize: "+err.Error())
	}

	threadID := spec.ResumeRef
	if threadID != "" {
		res, err := s.call(ctx, "thread/resume", map[string]any{"threadId": threadID, "cwd": spec.WorkDir, "sandbox": "danger-full-access", "approvalPolicy": "never"})
		if err != nil {
			_ = s.Close()
			return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED, err.Error())
		}
		if id := extractThreadID(res.Result); id != "" {
			threadID = id
		}
	} else {
		// As Codex: it asks no approvals (aide has nowhere to ask them
		// mid-turn), else the turn waits for an answer forever (工单 #297).
		params := map[string]any{"cwd": spec.WorkDir, "sandbox": "danger-full-access", "approvalPolicy": "never"}
		if spec.Model != "" {
			params["model"] = spec.Model
		}
		res, err := s.call(ctx, "thread/start", params)
		if err != nil {
			_ = s.Close()
			return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, "zcode thread/start: "+err.Error())
		}
		threadID = extractThreadID(res.Result)
		if threadID == "" {
			threadID = spec.NewRef
		}
	}
	s.threadID = threadID
	s.emit(provider.Event{Kind: provider.EventRef, Ref: threadID, Model: spec.Model})

	if !spec.Standby && (spec.Prompt != "" || len(spec.Images) > 0 || len(spec.Files) > 0) {
		promptText := spec.Prompt
		if spec.Instructions != "" {
			promptText = spec.Instructions + "\n\n" + promptText
		}
		if err := s.Send(ctx, provider.Input{Text: promptText, Images: spec.Images, Files: spec.Files}); err != nil {
			_ = s.Close()
			return nil, err
		}
	}
	return s, nil
}

type rpcMessage struct {
	JSONRPC string          `json:"jsonrpc,omitempty"`
	ID      json.RawMessage `json:"id,omitempty"` // a number ours; the server's may be a string
	Method  string          `json:"method,omitempty"`
	Params  json.RawMessage `json:"params,omitempty"`
	Result  json.RawMessage `json:"result,omitempty"`
	Error   *struct {
		Code    int    `json:"code"`
		Message string `json:"message"`
	} `json:"error,omitempty"`
}

type session struct {
	proc     *provider.Proc
	threadID string
	model    string
	cwd      string
	events   chan provider.Event
	done     chan struct{}
	seq      atomic.Int64

	mu       sync.Mutex
	inTurn   bool
	turnText strings.Builder
	pending  map[int64]chan rpcMessage
}

func (s *session) Events() <-chan provider.Event { return s.events }
func (s *session) Done() <-chan struct{}         { return s.done }
func (s *session) Err() error                    { return s.proc.Err() }
func (s *session) Pgid() int                     { return s.proc.Pgid() }
func (s *session) LastActivity() time.Time       { return s.proc.LastOutput() }
func (s *session) Diagnose() provider.Diagnosis  { return s.proc.Diagnose() }

func (s *session) emit(ev provider.Event) {
	s.events <- ev
}

func (s *session) call(ctx context.Context, method string, params any) (rpcMessage, error) {
	id := s.seq.Add(1)
	ch := make(chan rpcMessage, 1)
	s.mu.Lock()
	if s.pending == nil {
		s.mu.Unlock()
		return rpcMessage{}, errors.New("zcode session closed")
	}
	s.pending[id] = ch
	s.mu.Unlock()

	payload, err := json.Marshal(map[string]any{
		"jsonrpc": "2.0",
		"id":      id,
		"method":  method,
		"params":  params,
	})
	if err != nil {
		return rpcMessage{}, err
	}
	if err := s.proc.WriteLine(payload); err != nil {
		return rpcMessage{}, err
	}
	select {
	case msg, ok := <-ch:
		if !ok {
			return rpcMessage{}, errors.New("zcode exited before responding")
		}
		if msg.Error != nil {
			return msg, errors.New(msg.Error.Message)
		}
		return msg, nil
	case <-ctx.Done():
		return rpcMessage{}, ctx.Err()
	}
}

func (s *session) Send(ctx context.Context, in provider.Input) error {
	s.mu.Lock()
	s.inTurn = true
	s.turnText.Reset()
	s.mu.Unlock()
	params := map[string]any{
		"threadId": s.threadID,
		"input":    []map[string]any{{"type": "text", "text": in.Text}},
	}
	if s.model != "" {
		params["model"] = s.model
	}
	_, err := s.call(ctx, "turn/start", params)
	return err
}

func (s *session) Steer(_ context.Context, _ provider.Input) error {
	return errors.New("zcode does not support mid-turn steering")
}

func (s *session) Answer(_ context.Context, _ string, _ provider.Reply) error {
	return errors.New("zcode does not support interactive question answers")
}

func (s *session) Interrupt(ctx context.Context) error {
	_, err := s.call(ctx, "turn/interrupt", map[string]any{"threadId": s.threadID})
	return err
}

func (s *session) Close() error {
	s.proc.Stop(2 * time.Second)
	return nil
}

func (s *session) readLoop() {
	defer func() {
		<-s.proc.Done()
		s.mu.Lock()
		stillInTurn := s.inTurn
		s.inTurn = false
		for _, ch := range s.pending {
			close(ch)
		}
		s.pending = nil
		s.mu.Unlock()
		if stillInTurn {
			errMsg := "zcode process exited"
			if err := s.proc.Err(); err != nil {
				errMsg = err.Error()
			}
			s.emit(provider.Event{
				Kind:    provider.EventTurnCompleted,
				IsError: true,
				Text:    errMsg,
				Failure: &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED, Message: errMsg},
			})
		}
		close(s.events)
		close(s.done)
	}()

	_ = s.proc.Lines(func(line []byte) {
		trimmed := strings.TrimSpace(string(line))
		if trimmed == "" || !strings.HasPrefix(trimmed, "{") {
			return
		}
		var msg rpcMessage
		if err := json.Unmarshal([]byte(trimmed), &msg); err != nil {
			return
		}
		if msg.ID != nil && msg.Method == "" {
			var id int64
			json.Unmarshal(msg.ID, &id)
			s.mu.Lock()
			ch := s.pending[id]
			delete(s.pending, id)
			s.mu.Unlock()
			if ch != nil {
				ch <- msg
			}
			return
		}
		if msg.ID != nil { // a request of the server's: answered, never left waiting
			s.handleServerRequest(msg.ID, msg.Method)
			return
		}
		var body map[string]any
		_ = json.Unmarshal(msg.Params, &body)
		switch msg.Method {
		case "item/agentMessage/delta", "agent/delta":
			if delta, _ := body["delta"].(string); delta != "" {
				s.mu.Lock()
				s.turnText.WriteString(delta)
				s.mu.Unlock()
				s.emit(provider.Event{Kind: provider.EventAgentDraft, Text: delta})
			}
		case "item/started":
			if item, ok := body["item"].(map[string]any); ok {
				if kind, _ := item["type"].(string); kind == "commandExecution" || kind == "mcpToolCall" || kind == "fileChange" {
					id, _ := item["id"].(string)
					name, _ := item["tool"].(string)
					if name == "" {
						name = kind
					}
					s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: provider.ToolOther, ToolName: name})
				}
			}
		case "item/completed":
			if item, ok := body["item"].(map[string]any); ok {
				if kind, _ := item["type"].(string); kind == "agentMessage" {
					if txt, _ := item["text"].(string); txt != "" {
						s.mu.Lock()
						s.turnText.Reset()
						s.turnText.WriteString(txt)
						s.mu.Unlock()
					}
				}
			}
		case "turn/completed":
			s.mu.Lock()
			wasInTurn := s.inTurn
			text := strings.TrimSpace(s.turnText.String())
			s.turnText.Reset()
			s.inTurn = false
			s.mu.Unlock()
			if status, errText := turnOutcome(msg.Params); status == "failed" {
				if errText == "" {
					errText = "zcode turn failed"
				}
				s.emit(provider.Event{Kind: provider.EventTurnCompleted, IsError: true, Text: errText, Failure: &provider.Failure{Kind: provider.Classify(errText), Message: errText}})
				return
			}
			if text == "" {
				if t, _ := body["text"].(string); t != "" {
					text = strings.TrimSpace(t)
				}
			}
			if wasInTurn || text != "" {
				if text != "" {
					s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: text})
				}
				s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: text})
			}
		}
	})
}

// handleServerRequest declines what the server asks (approvalPolicy is
// "never", so approvals should not come), as Codex's does (工单 #297).
func (s *session) handleServerRequest(id json.RawMessage, method string) {
	var result any = map[string]any{"decision": "decline"}
	if strings.Contains(method, "requestUserInput") || strings.Contains(method, "elicitation") {
		result = map[string]any{"action": "decline"}
	}
	b, _ := json.Marshal(map[string]any{"jsonrpc": "2.0", "id": id, "result": result})
	s.proc.WriteLine(b)
}

// turnOutcome reads turn/completed: its status and error's message, at the
// top or in "turn" (as Codex's), the error a string or {message}.
func turnOutcome(params json.RawMessage) (status, errText string) {
	type outcome struct {
		Status string          `json:"status"`
		Error  json.RawMessage `json:"error"`
	}
	var p struct {
		outcome
		Turn outcome `json:"turn"`
	}
	json.Unmarshal(params, &p)
	o := p.outcome
	if o.Status == "" {
		o = p.Turn
	}
	if json.Unmarshal(o.Error, &errText) != nil {
		var e struct {
			Message string `json:"message"`
		}
		json.Unmarshal(o.Error, &e)
		errText = e.Message
	}
	return o.Status, errText
}

func extractThreadID(raw json.RawMessage) string {
	var out struct {
		ThreadID string `json:"threadId"`
		Thread   struct {
			ID string `json:"id"`
		} `json:"thread"`
	}
	if json.Unmarshal(raw, &out) == nil {
		if out.ThreadID != "" {
			return out.ThreadID
		}
		if out.Thread.ID != "" {
			return out.Thread.ID
		}
	}
	return ""
}

func firstLine(s string) string {
	s = strings.TrimSpace(s)
	if idx := strings.IndexByte(s, '\n'); idx >= 0 {
		return strings.TrimSpace(s[:idx])
	}
	return s
}
