// Package omp implements the native oh-my-pi (`omp`) coding agent provider
// (`omp --mode rpc-ui` with v1/v2 ready/negotiate_protocol handshake, 工单 #259).
package omp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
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

// Provider drives the oh-my-pi CLI (`omp --mode rpc-ui`) over JSONL stdio.
type Provider struct {
	Binary  string // optional override for tests
	PathEnv string
}

func (p *Provider) Name() string { return "omp" }

func (p *Provider) findBinary() string {
	if p.Binary != "" {
		return p.Binary
	}
	if envBin := strings.TrimSpace(os.Getenv("OMP_BIN")); envBin != "" {
		if _, err := os.Stat(envBin); err == nil {
			return envBin
		}
	}
	pathEnv := p.PathEnv
	if pathEnv == "" {
		pathEnv = shellenv.Path()
	}
	if bin := lookInPath("omp", pathEnv); bin != "" {
		return bin
	}
	home, _ := os.UserHomeDir()
	if home != "" {
		for _, c := range []string{
			filepath.Join(home, ".local", "bin", exeName("omp")),
			filepath.Join(home, ".bun", "bin", exeName("omp")),
			filepath.Join(home, ".npm-global", "bin", exeName("omp")),
		} {
			if st, err := os.Stat(c); err == nil && !st.IsDir() {
				return c
			}
		}
	}
	return ""
}

func exeName(name string) string {
	if runtime.GOOS == "windows" {
		return name + ".exe"
	}
	return name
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
			if st, err := os.Stat(full); err == nil && !st.IsDir() {
				return full
			}
		}
	}
	return ""
}

func (p *Provider) Discover(ctx context.Context) provider.Info {
	bin := p.findBinary()
	info := provider.Info{
		Name:   "omp",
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
		info.Detail = "omp CLI not found in PATH (install: npm i -g @oh-my-pi/pi-coding-agent)"
		return info
	}
	// As the other agents: the PATH it was found on (a service's is bare:
	// node), its whole process group ended at the limit (工单 #297).
	vctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	out, problem, detail := provider.Probe(vctx, provider.ProbeEnv(p.PathEnv), bin, "--version")
	if problem != provider.ProblemNone {
		info.Problem, info.Detail = problem, detail
		return info
	}
	info.Available = true
	info.LoggedIn = true
	info.Version = firstLine(string(out))
	return info
}

func (p *Provider) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	bin := p.findBinary()
	if bin == "" {
		return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, "omp CLI not found")
	}
	sessionFile := spec.ResumeRef
	if sessionFile == "" {
		ref := spec.NewRef
		if ref == "" {
			ref = fmt.Sprintf("omp-%d", time.Now().UnixNano())
		}
		if spec.TempDir != "" {
			sessionFile = filepath.Join(spec.TempDir, ref+".jsonl")
		} else {
			sessionFile = ref
		}
	}
	args := []string{"--mode", "rpc-ui"}
	if sessionFile != "" {
		args = append(args, "--session", sessionFile)
	}
	if spec.Model != "" {
		args = append(args, "--model", spec.Model)
	}
	proc, err := provider.StartProc(ctx, bin, args, spec.WorkDir, spec.Env)
	if err != nil {
		return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED, err.Error())
	}
	s := &session{
		proc:    proc,
		ref:     sessionFile,
		model:   spec.Model,
		events:  make(chan provider.Event, 128),
		done:    make(chan struct{}),
		readyCh: make(chan struct{}),
	}
	s.emit(provider.Event{Kind: provider.EventRef, Ref: sessionFile, Model: spec.Model})
	go s.readLoop()

	// Perform optional v1/v2 ready/negotiate_protocol handshake without blocking v1 servers.
	select {
	case <-s.readyCh:
	case <-time.After(150 * time.Millisecond):
	case <-ctx.Done():
		_ = s.Close()
		return nil, ctx.Err()
	}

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

type ompEnvelope struct {
	ID              string          `json:"id,omitempty"`
	Type            string          `json:"type"`
	ProtocolVersion int             `json:"protocolVersion,omitempty"`
	Success         *bool           `json:"success,omitempty"`
	Error           string          `json:"error,omitempty"`
	Message         string          `json:"message,omitempty"`
	Delta           string          `json:"delta,omitempty"`
	Text            string          `json:"text,omitempty"`
	ToolCallID      string          `json:"toolCallId,omitempty"`
	ToolName        string          `json:"toolName,omitempty"`
	Args            json.RawMessage `json:"args,omitempty"`
	Result          json.RawMessage `json:"result,omitempty"`
	IsError         bool            `json:"isError,omitempty"`
	Assistant       struct {
		Delta string `json:"delta,omitempty"`
		Type  string `json:"type,omitempty"`
	} `json:"assistantMessageEvent,omitempty"`
}

type session struct {
	proc      *provider.Proc
	ref       string
	model     string
	events    chan provider.Event
	done      chan struct{}
	readyCh   chan struct{}
	readyOnce sync.Once
	seq       atomic.Uint64

	mu       sync.Mutex
	inTurn   bool
	turnText strings.Builder
	lastText string // the turn's last reply, for its completion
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

func (s *session) writeCmd(cmd map[string]any) error {
	b, err := json.Marshal(cmd)
	if err != nil {
		return err
	}
	return s.proc.WriteLine(b)
}

func (s *session) Send(_ context.Context, in provider.Input) error {
	s.mu.Lock()
	s.inTurn = true
	s.turnText.Reset()
	s.lastText = ""
	s.mu.Unlock()
	return s.writeCmd(map[string]any{
		"id":      fmt.Sprintf("omp-%d", s.seq.Add(1)),
		"type":    "prompt",
		"message": in.Text,
	})
}

func (s *session) Steer(_ context.Context, _ provider.Input) error {
	return errors.New("omp does not support mid-turn steering")
}

func (s *session) Answer(_ context.Context, _ string, _ provider.Reply) error {
	return errors.New("omp does not support interactive question answers")
}

func (s *session) Interrupt(_ context.Context) error {
	return s.writeCmd(map[string]any{
		"id":   fmt.Sprintf("abort-%d", s.seq.Add(1)),
		"type": "abort",
	})
}

func (s *session) Close() error {
	s.proc.Stop(2 * time.Second)
	return nil
}

func (s *session) readLoop() {
	defer func() {
		s.readyOnce.Do(func() { close(s.readyCh) })
		<-s.proc.Done()
		s.mu.Lock()
		stillInTurn := s.inTurn
		s.inTurn = false
		s.mu.Unlock()
		if stillInTurn {
			errMsg := "omp process exited"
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
		var env ompEnvelope
		if err := json.Unmarshal([]byte(trimmed), &env); err != nil {
			return
		}
		switch env.Type {
		case "ready":
			if env.ProtocolVersion >= 2 {
				_ = s.writeCmd(map[string]any{
					"id":              fmt.Sprintf("neg-%d", s.seq.Add(1)),
					"type":            "negotiate_protocol",
					"protocolVersion": 2,
				})
			}
			s.readyOnce.Do(func() { close(s.readyCh) })
		case "response":
			if env.Success != nil && !*env.Success && env.Error != "" {
				s.mu.Lock()
				wasInTurn := s.inTurn
				s.inTurn = false
				s.mu.Unlock()
				if wasInTurn {
					s.emit(provider.Event{
						Kind:    provider.EventTurnCompleted,
						IsError: true,
						Text:    env.Error,
						Failure: &provider.Failure{Kind: provider.Classify(env.Error), Message: env.Error},
					})
				}
			}
		case "message_update":
			// Only text_delta is reply text: thinking_delta and
			// toolcall_delta (a tool call's arguments) are not (工单 #297).
			if t := env.Assistant.Type; t != "" && t != "text_delta" {
				return
			}
			delta := env.Assistant.Delta
			if delta == "" {
				delta = env.Delta
			}
			if delta == "" {
				delta = env.Text
			}
			if delta != "" {
				s.mu.Lock()
				s.turnText.WriteString(delta)
				s.mu.Unlock()
				s.emit(provider.Event{Kind: provider.EventAgentDraft, Text: delta})
			}
		case "tool_execution_start":
			s.emit(provider.Event{
				Kind:     provider.EventToolCall,
				CallID:   env.ToolCallID,
				ToolKind: provider.ToolOther,
				ToolName: env.ToolName,
				Summary:  string(env.Args),
			})
		case "tool_execution_end":
			s.emit(provider.Event{
				Kind:     provider.EventToolResult,
				CallID:   env.ToolCallID,
				ToolName: env.ToolName,
				Summary:  strings.Trim(string(env.Result), "\""),
				IsError:  env.IsError,
			})
		case "turn_end":
			// One model call (and the tools it ran) ended; the prompt's
			// turn goes on until agent_end (工单 #297).
			s.mu.Lock()
			text := strings.TrimSpace(s.turnText.String())
			s.turnText.Reset()
			if text != "" {
				s.lastText = text
			}
			s.mu.Unlock()
			if text != "" {
				s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: text})
			}
		case "agent_end":
			s.mu.Lock()
			wasInTurn := s.inTurn
			text := strings.TrimSpace(s.turnText.String())
			last := s.lastText
			s.turnText.Reset()
			s.lastText = ""
			s.inTurn = false
			s.mu.Unlock()
			if text == "" && last == "" {
				text = strings.TrimSpace(env.Text)
			}
			if text != "" {
				s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: text})
				last = text
			}
			if wasInTurn || last != "" {
				s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: last})
			}
		case "error":
			msg := env.Error
			if msg == "" {
				msg = env.Message
			}
			if msg == "" {
				msg = "omp error"
			}
			s.mu.Lock()
			wasInTurn := s.inTurn
			s.inTurn = false
			s.mu.Unlock()
			fail := &provider.Failure{Kind: provider.Classify(msg), Message: msg}
			if wasInTurn {
				s.emit(provider.Event{
					Kind:    provider.EventTurnCompleted,
					IsError: true,
					Text:    msg,
					Failure: fail,
				})
			} else {
				s.emit(provider.Event{Kind: provider.EventError, Text: msg, Failure: fail})
			}
		}
	})
}

func firstLine(s string) string {
	s = strings.TrimSpace(s)
	if idx := strings.IndexByte(s, '\n'); idx >= 0 {
		return strings.TrimSpace(s[:idx])
	}
	return s
}
