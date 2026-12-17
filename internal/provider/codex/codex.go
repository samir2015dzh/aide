// Package codex drives the Codex CLI through `codex app-server` (JSON-RPC
// over stdio, JSONL, without the "jsonrpc" field).
package codex

import (
	"bufio"
	"bytes"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

type Provider struct {
	PathEnv string
	Binary  string
	// Home is the account's folder its checks, models and usage run with
	// (工单 #191).
	provider.Home
}

func (p *Provider) Name() string { return "codex" }

// HomeVar: Codex keeps its sign-in and settings where CODEX_HOME says
// (工单 #191).
func (p *Provider) HomeVar() string { return HomeVar }

// HomeVar is the variable naming Codex's folder.
const HomeVar = "CODEX_HOME"

func (p *Provider) binary() string {
	if p.Binary != "" {
		return p.Binary
	}
	home, _ := os.UserHomeDir()
	if bin := provider.LookPath("codex", provider.SearchPath(p.PathEnv),
		"/opt/homebrew/bin/codex", "/usr/local/bin/codex", filepath.Join(home, ".local/bin/codex"),
		"/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
		"/Applications/Codex.app/Contents/Resources/codex",
		filepath.Join(home, "Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex"),
		filepath.Join(home, "Applications/Codex.app/Contents/Resources/codex")); bin != "" {
		return bin
	}
	return provider.WindowsProgram("codex") // where Windows says it is
}

var versionRE = regexp.MustCompile(`\d+\.\d+\.\d+[-\w.]*`)

func (p *Provider) Discover(ctx context.Context) provider.Info {
	info := provider.Info{Name: "codex"}
	bin := p.binary()
	if !provider.Exists(bin) {
		info.Problem, info.Detail = provider.ProblemNotFound, "codex not found"
		if app := provider.AppWithoutCLI("Codex.app", "ChatGPT.app"); app != "" && p.Binary == "" {
			info.Problem, info.Detail = provider.ProblemAppWithoutCLI, app
		}
		return info
	}
	info.Binary = bin
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	env := p.WithHome(provider.ProbeEnv(p.PathEnv), HomeVar)
	// Its --version is a reading of its version, no verdict on whether it
	// runs (工单 #176): one that fails as a program does (an exit, what it
	// printed) leaves its version unknown, and what its sessions do says
	// the rest. What tells why it can't run is kept: a runtime missing, no
	// processes left, a launcher with no agent, no answer.
	out, problem, detail := provider.Probe(ctx, env, bin, "--version")
	switch problem {
	case provider.ProblemNone:
		info.Version = versionRE.FindString(string(out))
	case provider.ProblemFailed:
	default:
		info.Problem, info.Detail = problem, detail
		return info
	}
	info.Available = true
	login := provider.Command(ctx, bin, "login", "status")
	login.Env = env
	if out, err := login.CombinedOutput(); err == nil && strings.Contains(string(out), "Logged in") {
		info.LoggedIn = true
	}
	// Its models come from a `codex app-server` it starts: only on purpose
	// (工单 #112), else an earlier list stands. Signed in, the same
	// app-server is asked its account's plan usage too, when the machine
	// reads plan usage (工单 #143).
	if provider.IsOnPurpose(ctx) {
		info.Models, info.Own, info.PlanUsage, _ = catalog(ctx, env, bin, provider.AsksUsage(ctx) && info.LoggedIn)
	} else {
		info.ModelsSkipped = true
	}
	info.AllModels = len(info.Models) > 0
	return info
}

// appServer runs a short-lived `codex app-server`, initialized, and calls
// do with a function that makes one request and decodes its result into v.
func appServer(ctx context.Context, env []string, bin string, do func(call func(method string, params, v any) error) error) error {
	cmd := provider.Command(ctx, bin, "app-server")
	cmd.Env = env
	in, err := cmd.StdinPipe()
	if err != nil {
		return err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	wait, err := provider.StartInGroup(cmd)
	if err != nil {
		return err
	}
	defer wait()
	defer in.Close()
	sc := bufio.NewScanner(out)
	sc.Buffer(make([]byte, 64<<10), 16<<20)
	id := 0
	call := func(method string, params, v any) error {
		id++
		b, _ := json.Marshal(map[string]any{"id": id, "method": method, "params": params})
		if _, err := in.Write(append(b, '\n')); err != nil {
			return err
		}
		for sc.Scan() {
			var m struct {
				ID     *int            `json:"id"`
				Result json.RawMessage `json:"result"`
				Error  *struct {
					Message string `json:"message"`
				} `json:"error"`
			}
			if json.Unmarshal(sc.Bytes(), &m) != nil || m.ID == nil || *m.ID != id {
				continue
			}
			if m.Error != nil {
				return errors.New(m.Error.Message)
			}
			return json.Unmarshal(m.Result, v)
		}
		return fmt.Errorf("codex app-server ended before answering %s", method)
	}
	if err := call("initialize", map[string]any{"clientInfo": map[string]any{"name": "aide", "version": "0.1.0"}}, &struct{}{}); err != nil {
		return err
	}
	return do(call)
}

// Archive archives (or unarchives) a session's thread in Codex, so the
// Codex apps list only the threads of sessions still in use. Codex refuses
// to archive a thread twice, or to unarchive one that is not archived:
// either way the thread is already as asked. It asks the Codex of the
// thread's account (env), not the one active now: another's has no such
// thread, and would answer that it is already so.
func (p *Provider) Archive(ctx context.Context, ref string, archived bool, env []string) error {
	bin := p.binary()
	if bin == "" {
		return errors.New("codex not found")
	}
	method := "thread/unarchive"
	if archived {
		method = "thread/archive"
	}
	return appServer(ctx, append(provider.ProbeEnv(p.PathEnv), env...), bin, func(call func(string, any, any) error) error {
		err := call(method, map[string]any{"threadId": ref}, &struct{}{})
		if alreadySo(err) {
			return nil
		}
		return err
	})
}

// alreadySo: Codex's answer to archiving an archived thread ("no rollout
// found") or unarchiving one that is not ("no archived rollout found").
func alreadySo(err error) bool {
	return err != nil && strings.Contains(err.Error(), "rollout found")
}

// catalog asks Codex's app server for the models it offers and the
// configuration its sessions follow unless told otherwise and, withUsage,
// then its account's plan usage (account/rateLimits/read); usage is nil
// when not asked.
func catalog(ctx context.Context, env []string, bin string, withUsage bool) (models []provider.Model, own provider.Settings, usage *provider.PlanUsage, err error) {
	err = appServer(ctx, env, bin, func(call func(string, any, any) error) error {
		if models, own, err = catalogFrom(call); err != nil || !withUsage {
			return err
		}
		usage = usageFrom(call)
		return nil
	})
	if withUsage && usage == nil {
		usage = &provider.PlanUsage{At: time.Now(), Unavailable: provider.UsageFailed, Detail: "codex account/rateLimits/read: not asked (the app-server failed first)"}
	}
	return models, own, usage, err
}

// ReadAccount asks a `codex app-server` started with CODEX_HOME at home
// ("" its normal folder) its account/read (工单 #294: Codex 0.178's schema,
// a ChatGPT sign-in's email, none for an API key, null signed out) and,
// usage and signed in, its account/rateLimits/read, as a check asks the
// active account's.
func (p *Provider) ReadAccount(ctx context.Context, home, _ string, usage bool) provider.AccountReading {
	var r provider.AccountReading
	bin := p.binary()
	if !provider.Exists(bin) {
		return r
	}
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	env := provider.ProbeEnv(p.PathEnv)
	if home != "" {
		env = append(env, HomeVar+"="+home)
	}
	err := appServer(ctx, env, bin, func(call func(string, any, any) error) error {
		var res struct {
			Account *struct {
				Type  string `json:"type"`
				Email string `json:"email"`
			} `json:"account"`
		}
		if err := call("account/read", map[string]any{"refreshToken": false}, &res); err != nil {
			return err
		}
		r.Told, r.In = true, res.Account != nil
		if res.Account != nil {
			r.As = res.Account.Email
		}
		if usage && r.In {
			r.Usage = usageFrom(call)
		}
		return nil
	})
	if usage && !r.Told && err != nil {
		r.Usage = &provider.PlanUsage{At: time.Now(), Unavailable: provider.UsageFailed, Detail: "codex account/read: " + err.Error()}
	}
	return r
}

// usageFrom asks account/rateLimits/read (工单 #143, after upstream
// 1c862bde; Codex 0.171, testdata/codex-0.171-rate-limits-read.json): the
// account's windows as account/rateLimits/updated tells them in a turn,
// primary and secondary, either null, each how much of it is used (a whole
// percent), how long it is and when it starts again (Unix seconds), and
// the plan. A window is named as the Claude usage endpoint names its own
// (工单 #86): five hours five_hour, a week seven_day, any other window_<n>m.
func usageFrom(call func(method string, params, v any) error) *provider.PlanUsage {
	var res struct {
		RateLimits struct {
			Primary, Secondary *rateWindow
			PlanType           string `json:"planType"`
		} `json:"rateLimits"`
	}
	u := &provider.PlanUsage{At: time.Now()}
	if err := call("account/rateLimits/read", nil, &res); err != nil {
		u.Unavailable, u.Detail = provider.UsageFailed, "codex account/rateLimits/read: "+err.Error()
		return u
	}
	u.Plan = res.RateLimits.PlanType
	for _, w := range []*rateWindow{res.RateLimits.Primary, res.RateLimits.Secondary} {
		if w == nil || w.UsedPercent == nil || w.WindowDurationMins == 0 {
			continue
		}
		x := provider.UsageWindow{Key: windowKey(w.WindowDurationMins), Utilization: *w.UsedPercent}
		if w.ResetsAt > 0 {
			x.ResetsAt = time.Unix(w.ResetsAt, 0)
		}
		u.Windows = append(u.Windows, x)
	}
	slices.SortStableFunc(u.Windows, func(a, b provider.UsageWindow) int { return cmp.Compare(windowMinutes(a.Key), windowMinutes(b.Key)) })
	if len(u.Windows) == 0 {
		u.Unavailable, u.Detail = provider.UsageNone, "codex account/rateLimits/read: no window (an API key, or a plan without limits)"
	}
	return u
}

// rateWindow is one of Codex's windows as it says them.
type rateWindow struct {
	UsedPercent        *float64 `json:"usedPercent"`
	WindowDurationMins uint32   `json:"windowDurationMins"`
	ResetsAt           int64    `json:"resetsAt"`
}

func windowKey(mins uint32) string {
	switch mins {
	case 5 * 60:
		return "five_hour"
	case 7 * 24 * 60:
		return "seven_day"
	}
	return fmt.Sprintf("window_%dm", mins)
}

// windowMinutes orders the windows the shortest first.
func windowMinutes(key string) uint32 {
	switch key {
	case "five_hour":
		return 5 * 60
	case "seven_day":
		return 7 * 24 * 60
	}
	var m uint32
	fmt.Sscanf(key, "window_%dm", &m)
	return m
}

func catalogFrom(call func(method string, params, v any) error) ([]provider.Model, provider.Settings, error) {
	var own provider.Settings
	var list struct {
		Data []struct {
			ID, DisplayName           string
			IsDefault                 bool
			DefaultReasoningEffort    string
			SupportedReasoningEfforts []struct {
				ReasoningEffort string
			}
		}
	}
	if err := call("model/list", map[string]any{}, &list); err != nil {
		return nil, own, err
	}
	var models []provider.Model
	for _, m := range list.Data {
		x := provider.Model{ID: m.ID, Name: m.DisplayName}
		for _, e := range m.SupportedReasoningEfforts {
			x.Efforts = append(x.Efforts, e.ReasoningEffort)
		}
		models = append(models, x)
		if m.IsDefault && own.Model == "" {
			own.Model, own.Effort = m.ID, m.DefaultReasoningEffort
		}
	}
	var cfg struct {
		Config struct {
			Model           string `json:"model"`
			ReasoningEffort string `json:"model_reasoning_effort"`
			ServiceTier     string `json:"service_tier"`
		}
	}
	if err := call("config/read", map[string]any{}, &cfg); err != nil {
		return models, own, err
	}
	if cfg.Config.Model != "" {
		own.Model, own.Effort = cfg.Config.Model, ""
		for _, m := range list.Data {
			if m.ID == own.Model {
				own.Effort = m.DefaultReasoningEffort
			}
		}
	}
	if cfg.Config.ReasoningEffort != "" {
		own.Effort = cfg.Config.ReasoningEffort
	}
	own.Speed = identityv1.AgentSpeed_AGENT_SPEED_STANDARD
	if cfg.Config.ServiceTier == "priority" || cfg.Config.ServiceTier == "fast" {
		own.Speed = identityv1.AgentSpeed_AGENT_SPEED_FAST
	}
	return models, own, nil
}

func (p *Provider) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	bin := p.binary()
	if bin == "" {
		return nil, errors.New("codex not found")
	}
	proc, err := provider.StartProc(ctx, bin, []string{"app-server"}, spec.WorkDir, spec.Env)
	if err != nil {
		return nil, err
	}
	s := &session{proc: proc, events: make(chan provider.Event, 256), pending: map[int64]chan rpcResult{}, gate: spec.Gate, ctx: ctx, workDir: spec.WorkDir}
	go s.read()
	fail := func(err error) (provider.Session, error) {
		proc.Stop(time.Second)
		return nil, err
	}
	// No limit of its own: a busy machine makes Codex slow to start, not
	// stuck. ctx ends it (an interrupt, or the session's start limit).
	if _, err := s.call(ctx, "initialize", map[string]any{"clientInfo": map[string]any{"name": "aide", "version": "0.1.0"}}); err != nil {
		return fail(fmt.Errorf("codex initialize: %w", err))
	}
	s.notify("initialized", nil)
	params := map[string]any{"cwd": spec.WorkDir, "sandbox": "danger-full-access", "approvalPolicy": "never"}
	if spec.Model != "" {
		params["model"] = spec.Model
	}
	config := map[string]any{}
	if spec.Effort != "" {
		config["model_reasoning_effort"] = spec.Effort
	}
	if len(spec.MCPServers) > 0 {
		servers := map[string]any{}
		for _, m := range spec.MCPServers {
			servers[m.Name] = map[string]any{"command": m.Command, "args": m.Args, "env": m.Env}
		}
		config["mcp_servers"] = servers
	}
	if spec.Instructions != "" {
		config["developer_instructions"] = spec.Instructions
	}
	if len(config) > 0 {
		params["config"] = config
	}
	switch spec.Speed {
	case identityv1.AgentSpeed_AGENT_SPEED_FAST:
		params["serviceTier"] = "fast"
	case identityv1.AgentSpeed_AGENT_SPEED_STANDARD:
		params["serviceTier"] = nil // null: no tier, whatever the configuration says
	}
	method := "thread/start"
	if spec.ResumeRef != "" {
		method = "thread/resume"
		params["threadId"] = spec.ResumeRef
		// Codex resumes no archived thread: one archived with its session,
		// or by the user in the Codex app, comes back first. An error is
		// left to the resume to report (a thread not archived, or a Codex
		// without the method).
		s.call(ctx, "thread/unarchive", map[string]any{"threadId": spec.ResumeRef})
	}
	res, err := s.call(ctx, method, params)
	copied := false
	if method == "thread/resume" && isOpenElsewhere(err) {
		// Codex (0.169) lets one process write a thread, and that process
		// keeps it while it runs. This session's last process may still be
		// on its way out: once more, a moment later.
		select {
		case <-time.After(time.Second):
		case <-ctx.Done():
		}
		if res, err = s.call(ctx, method, params); isOpenElsewhere(err) {
			// Another Codex program has it (the Codex app, once the user
			// opens the thread there, for as long as it runs): go on in a
			// copy, which has the whole conversation.
			if r, ferr := s.call(ctx, "thread/fork", params); ferr == nil {
				res, err, copied = r, nil, true
			} else {
				err = fmt.Errorf("%w; it is open in another Codex program on this machine (the Codex app?), and copying it failed: %v", err, ferr)
			}
		}
	}
	if err != nil {
		if method == "thread/resume" && provider.IsResumeRejected(err.Error()) {
			err = provider.Fail(sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED, err.Error())
		}
		return fail(fmt.Errorf("codex %s: %w", method, err))
	}
	var tr struct {
		Thread struct {
			ID string `json:"id"`
		} `json:"thread"`
		Model           string `json:"model"`
		ReasoningEffort string `json:"reasoningEffort"`
	}
	json.Unmarshal(res, &tr)
	if tr.Thread.ID == "" {
		return fail(errors.New("codex did not return a thread id"))
	}
	s.threadID = tr.Thread.ID
	s.emit(provider.Event{Kind: provider.EventRef, Ref: s.threadID, Model: tr.Model, Effort: tr.ReasoningEffort})
	if copied {
		s.emit(provider.Event{Kind: provider.EventError, Text: "the session's Codex conversation is open in another Codex program on this machine (the Codex app?), which keeps it to itself; the session goes on in a copy of it, with everything so far"})
	}
	if spec.Title != "" {
		// The Codex apps list the thread by this name, not by its directory.
		s.SetTitle(ctx, spec.Title)
	}
	// The prompt's write waits for Codex to read it, which takes no ctx: an
	// ended ctx stops Codex, which ends the write (工单 #239, P-01's kind).
	stop := context.AfterFunc(ctx, func() { proc.Stop(time.Second) })
	if !spec.Standby {
		err = s.send(ctx, provider.Input{Text: spec.Prompt, Images: spec.Images})
	}
	if !stop() {
		return fail(ctx.Err())
	}
	if err != nil {
		return fail(err)
	}
	return s, nil
}

// isOpenElsewhere reports whether err is Codex refusing a thread another
// running Codex process has open.
func isOpenElsewhere(err error) bool {
	return err != nil && strings.Contains(err.Error(), "already has an active writer")
}

type rpcResult struct {
	result json.RawMessage
	err    error
}

type session struct {
	proc    *provider.Proc
	events  chan provider.Event
	gate    provider.Gate
	ctx     context.Context
	workDir string

	mu       sync.Mutex
	nextID   int64
	pending  map[int64]chan rpcResult
	threadID string
	turnID   string
	lastMsg  string
	// turnErr is the turn's failure from an "error" notification, which
	// turn/completed reports again.
	turnErr *turnError
	// Codex reports the thread's running token total (and its latest
	// model request's, last); a turn's usage is the total less base, the
	// total before the turn. base is the last total this process saw, or,
	// in a process that saw none yet (a resumed thread's first total holds
	// its earlier turns), the turn's first total less its last request.
	inTurn        bool
	total         tokens
	sawTotal      bool
	base          *tokens
	contextTokens uint64 // the turn's latest request's input: how full the context is
	evMu          sync.Mutex
	evWake        chan struct{}
	evQueue       []provider.Event
	evClosed      bool
	evCloseOnce   sync.Once
	evStop        chan struct{}
	evStartOnce   sync.Once
	// questions waiting for an answer: asked asynchronously in a message
	// (answered by steering the turn) or blocking (requestUserInput,
	// answered by replying to the request).
	asyncAsks map[string][]string // question id -> titles
	inputAsks map[string]inputAsk
	// compactions told by each of the two ways Codex says it compacted the
	// context: a contextCompaction item, and the older thread/compacted it
	// may send beside it (工单 #292); told is the most either said.
	compactItems, compactNotes int
	// progress is when the app-server last reported work (unix nanos):
	// status notifications do not count, nor do the retries it keeps
	// sending while it waits for the network (Codex 0.162 retries forever).
	progress atomic.Int64
}

// notProgress are notifications Codex sends without doing any work.
func notProgress(method string) bool {
	switch method {
	case "error", "warning", "thread/status/changed", "thread/tokenUsage/updated":
		return true
	}
	return strings.HasPrefix(method, "account/") || strings.HasPrefix(method, "mcpServer/") || strings.HasPrefix(method, "remoteControl/")
}

func (s *session) Events() <-chan provider.Event { return s.events }
func (s *session) Done() <-chan struct{}         { return s.proc.Done() }
func (s *session) Err() error                    { return s.proc.Err() }
func (s *session) Pgid() int                     { return s.proc.Pgid() }
func (s *session) LastActivity() time.Time {
	if n := s.progress.Load(); n != 0 {
		return time.Unix(0, n)
	}
	return time.Time{}
}
func (s *session) Diagnose() provider.Diagnosis { return s.proc.Diagnose() }

func (s *session) initEvents() {
	s.evStartOnce.Do(func() {
		s.evWake = make(chan struct{}, 1)
		s.evStop = make(chan struct{})
		go s.deliverEvents()
	})
}

func (s *session) Close() error {
	s.initEvents()
	s.evCloseOnce.Do(func() { close(s.evStop) })
	s.proc.Stop(3 * time.Second)
	return nil
}

func (s *session) deliverEvents() {
	defer close(s.events)
	for {
		s.evMu.Lock()
		if len(s.evQueue) == 0 {
			closed := s.evClosed
			s.evMu.Unlock()
			if closed {
				return
			}
			select {
			case <-s.evWake:
			case <-s.evStop:
				return
			}
			continue
		}
		ev := s.evQueue[0]
		s.evQueue[0] = provider.Event{}
		s.evQueue = s.evQueue[1:]
		if len(s.evQueue) == 0 {
			s.evQueue = nil
		}
		s.evMu.Unlock()
		select {
		case s.events <- ev:
		case <-s.evStop:
			return
		}
	}
}

func (s *session) emit(e provider.Event) {
	s.initEvents()
	s.evMu.Lock()
	if s.evClosed {
		s.evMu.Unlock()
		return
	}
	// Coalesce consecutive incremental drafts so stdout reading never blocks
	// on s.events (which would deadlock JSON-RPC responses in Start/Steer).
	if e.Kind == provider.EventAgentDraft && len(s.evQueue) > 0 {
		last := &s.evQueue[len(s.evQueue)-1]
		if last.Kind == provider.EventAgentDraft {
			last.Text += e.Text
			s.evMu.Unlock()
			return
		}
	}
	s.evQueue = append(s.evQueue, e)
	s.evMu.Unlock()
	select {
	case s.evWake <- struct{}{}:
	default:
	}
}

func (s *session) notify(method string, params any) error {
	m := map[string]any{"method": method}
	if params != nil {
		m["params"] = params
	}
	b, _ := json.Marshal(m)
	return s.proc.WriteLine(b)
}

func (s *session) call(ctx context.Context, method string, params any) (json.RawMessage, error) {
	s.mu.Lock()
	s.nextID++
	id := s.nextID
	ch := make(chan rpcResult, 1)
	s.pending[id] = ch
	s.mu.Unlock()
	b, _ := json.Marshal(map[string]any{"id": id, "method": method, "params": params})
	if err := s.proc.WriteLine(b); err != nil {
		s.mu.Lock()
		delete(s.pending, id)
		s.mu.Unlock()
		return nil, err
	}
	select {
	case r := <-ch:
		return r.result, r.err
	case <-ctx.Done():
		s.mu.Lock()
		delete(s.pending, id)
		s.mu.Unlock()
		return nil, ctx.Err()
	case <-s.proc.Done():
		s.mu.Lock()
		delete(s.pending, id)
		s.mu.Unlock()
		return nil, fmt.Errorf("codex exited: %v", s.proc.Err())
	}
}

// input is the app-server's UserInput list: text, then local images.
func input(in provider.Input) []any {
	out := []any{map[string]any{"type": "text", "text": in.Text}}
	for _, img := range in.Images {
		out = append(out, map[string]any{"type": "localImage", "path": img.Path})
	}
	return out
}

func (s *session) Send(ctx context.Context, in provider.Input) error {
	cctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	return s.send(cctx, in)
}

// send is Send without its limit, for the first turn, part of the start.
func (s *session) send(ctx context.Context, in provider.Input) error {
	s.mu.Lock()
	s.lastMsg = ""
	s.beginTurn()
	s.mu.Unlock()
	res, err := s.call(ctx, "turn/start", map[string]any{"threadId": s.threadID, "input": input(in)})
	if err != nil {
		s.mu.Lock()
		s.inTurn = false
		s.turnID = ""
		s.mu.Unlock()
		return err
	}
	var tr struct {
		Turn struct {
			ID string `json:"id"`
		} `json:"turn"`
	}
	json.Unmarshal(res, &tr)
	s.mu.Lock()
	if s.inTurn && tr.Turn.ID != "" {
		s.turnID = tr.Turn.ID
	}
	s.mu.Unlock()
	return nil
}

// Steer adds input to the active turn (turn/steer). Codex refuses it once
// the turn has ended ("no active turn to steer") or when the turn cannot
// take input (activeTurnNotSteerable, e.g. a review).
func (s *session) Steer(ctx context.Context, in provider.Input) error {
	s.mu.Lock()
	tid := s.turnID
	s.mu.Unlock()
	if tid == "" {
		return errors.New("no active turn")
	}
	cctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	_, err := s.call(cctx, "turn/steer", map[string]any{"threadId": s.threadID, "expectedTurnId": tid, "input": input(in)})
	return err
}

func (s *session) Interrupt(ctx context.Context) error {
	s.mu.Lock()
	tid := s.turnID
	s.mu.Unlock()
	if tid == "" {
		return nil
	}
	cctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	_, err := s.call(cctx, "turn/interrupt", map[string]any{"threadId": s.threadID, "turnId": tid})
	return err
}

// SetTitle names the thread in the Codex apps.
func (s *session) SetTitle(ctx context.Context, title string) error {
	cctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	_, err := s.call(cctx, "thread/name/set", map[string]any{"threadId": s.threadID, "name": title})
	return err
}

type message struct {
	ID     *json.RawMessage `json:"id"`
	Method string           `json:"method"`
	Params json.RawMessage  `json:"params"`
	Result json.RawMessage  `json:"result"`
	Error  *struct {
		Code    int    `json:"code"`
		Message string `json:"message"`
	} `json:"error"`
}

func (s *session) read() {
	s.initEvents()
	defer func() {
		s.evMu.Lock()
		s.evClosed = true
		s.evMu.Unlock()
		select {
		case s.evWake <- struct{}{}:
		default:
		}
	}()
	s.proc.Lines(func(b []byte) {
		// High-volume notifications we do not use: skip without parsing.
		for _, skip := range skipNotifications {
			if bytes.Contains(b, skip) {
				if !bytes.Contains(b, []byte(`"method":"account/`)) && !bytes.Contains(b, []byte(`"method":"mcpServer/`)) {
					s.progress.Store(time.Now().UnixNano()) // reasoning or output deltas
				}
				return
			}
		}
		var m message
		if json.Unmarshal(b, &m) != nil {
			return
		}
		if !notProgress(m.Method) {
			s.progress.Store(time.Now().UnixNano())
		}
		switch {
		case m.ID != nil && m.Method == "": // response
			var id int64
			json.Unmarshal(*m.ID, &id)
			s.mu.Lock()
			ch := s.pending[id]
			delete(s.pending, id)
			s.mu.Unlock()
			if ch != nil {
				r := rpcResult{result: m.Result}
				if m.Error != nil {
					r.err = fmt.Errorf("%s (code %d)", m.Error.Message, m.Error.Code)
				}
				ch <- r
			}
		case m.ID != nil: // server request (approvals etc.)
			s.handleServerRequest(*m.ID, m.Method, m.Params)
		default:
			s.handleNotification(m.Method, m.Params)
		}
	})
}

type inputAsk struct {
	reqID json.RawMessage
	ids   []string
}

// Answer answers a question: a message's questions by steering the turn
// (Codex sleeps until input arrives), requestUserInput by its reply.
func (s *session) Answer(ctx context.Context, id string, r provider.Reply) error {
	s.mu.Lock()
	titles, isAsync := s.asyncAsks[id]
	in, isInput := s.inputAsks[id]
	delete(s.asyncAsks, id)
	delete(s.inputAsks, id)
	s.mu.Unlock()
	values := map[string]string{}
	for _, a := range r.Answers {
		values[a.ItemID] = a.Value()
	}
	switch {
	case isAsync:
		text := r.Message
		if !r.Declined {
			var lines []string
			for i, t := range titles {
				v := values[fmt.Sprint(i+1)]
				if len(titles) == 1 {
					lines = append(lines, v)
				} else {
					lines = append(lines, t+": "+v)
				}
			}
			text = strings.Join(lines, "\n")
		}
		return s.Steer(ctx, provider.Input{Text: text})
	case isInput:
		answers := map[string]any{}
		for _, qid := range in.ids {
			list := []string{r.Message} // never an empty answer
			if !r.Declined {
				list = []string{}
				for _, a := range r.Answers {
					if a.ItemID == qid {
						list = append(append(list, a.Selected...), nonEmpty(a.Text)...)
					}
				}
			}
			answers[qid] = map[string]any{"answers": list}
		}
		b, _ := json.Marshal(map[string]any{"id": in.reqID, "result": map[string]any{"answers": answers}})
		return s.proc.WriteLine(b)
	}
	return errors.New("no such question")
}

func nonEmpty(s string) []string {
	if strings.TrimSpace(s) == "" {
		return nil
	}
	return []string{strings.TrimSpace(s)}
}

func (s *session) handleServerRequest(id json.RawMessage, method string, params json.RawMessage) {
	if method == "item/tool/requestUserInput" && s.askInput(id, params) {
		return // answered by Answer
	}
	// approvalPolicy is "never", so these should not arrive; decline any
	// that do.
	var result any = map[string]any{"decision": "decline"}
	if strings.Contains(method, "requestUserInput") || strings.Contains(method, "elicitation") {
		result = map[string]any{"action": "decline"}
	}
	b, _ := json.Marshal(map[string]any{"id": json.RawMessage(id), "result": result})
	s.proc.WriteLine(b)
}

// askInput turns a requestUserInput request into a question.
func (s *session) askInput(id json.RawMessage, params json.RawMessage) bool {
	var p struct {
		Questions []struct {
			ID       string `json:"id"`
			Header   string `json:"header"`
			Question string `json:"question"`
			IsOther  bool   `json:"isOther"`
			IsSecret bool   `json:"isSecret"`
			Options  []struct {
				Label       string `json:"label"`
				Description string `json:"description"`
			} `json:"options"`
		} `json:"questions"`
	}
	if json.Unmarshal(params, &p) != nil || len(p.Questions) == 0 {
		return false
	}
	q := &provider.Question{ID: "input:" + string(id)}
	var ids []string
	for _, x := range p.Questions {
		it := provider.QuestionItem{ID: x.ID, Header: x.Header, Text: x.Question, AllowOther: x.IsOther || len(x.Options) == 0, Secret: x.IsSecret}
		for _, o := range x.Options {
			it.Options = append(it.Options, provider.Option{Label: o.Label, Description: o.Description})
		}
		q.Items = append(q.Items, it)
		ids = append(ids, x.ID)
	}
	s.mu.Lock()
	if s.inputAsks == nil {
		s.inputAsks = map[string]inputAsk{}
	}
	s.inputAsks[q.ID] = inputAsk{reqID: id, ids: ids}
	s.mu.Unlock()
	s.emit(provider.Event{Kind: provider.EventQuestion, Question: q})
	return true
}

type item struct {
	ID               string `json:"id"`
	Type             string `json:"type"`
	Text             string `json:"text"`
	Command          string `json:"command"`
	Status           string `json:"status"`
	ExitCode         *int   `json:"exitCode"`
	AggregatedOutput string `json:"aggregatedOutput"`
	Changes          []struct {
		Path string `json:"path"`
		Kind any    `json:"kind"`
	} `json:"changes"`
	Server string `json:"server"`
	Tool   string `json:"tool"`
	Query  string `json:"query"`
	Phase  string `json:"phase"`
	// An agent message that asks: Codex then waits (sleeping) for input.
	Delivery  string `json:"delivery"`
	Questions []struct {
		Title   string   `json:"title"`
		Options []string `json:"options"`
	} `json:"questions"`
}

// tokens is a token count of the app-server's (TokenUsageBreakdown);
// inputTokens includes the cached ones.
type tokens struct {
	InputTokens  uint64 `json:"inputTokens"`
	OutputTokens uint64 `json:"outputTokens"`
}

// minus is t less o, never below 0 (a total that went back counts from 0).
func (t tokens) minus(o tokens) tokens {
	sub := func(a, b uint64) uint64 { return a - min(a, b) }
	return tokens{sub(t.InputTokens, o.InputTokens), sub(t.OutputTokens, o.OutputTokens)}
}

// beginTurn starts counting a turn's tokens (s.mu held); again in the same
// turn (turn/start's answer, then turn/started) it does nothing.
func (s *session) beginTurn() {
	if s.inTurn {
		return
	}
	s.inTurn, s.base, s.contextTokens = true, nil, 0
	if s.sawTotal {
		b := s.total
		s.base = &b
	}
}

// sawTokens takes a thread/tokenUsage/updated (s.mu held). One outside a
// turn (as a thread resumes) only moves the total: none of it is a turn's.
func (s *session) sawTokens(total, last tokens) {
	if s.inTurn && s.base == nil {
		b := total.minus(last)
		s.base = &b
	}
	s.total, s.sawTotal = total, true
	if s.inTurn && last.InputTokens > 0 {
		s.contextTokens = last.InputTokens
	}
}

// endTurn is the turn's usage (s.mu held): nothing when Codex reported no
// tokens during it.
func (s *session) endTurn() provider.Usage {
	var u provider.Usage
	if s.base != nil {
		t := s.total.minus(*s.base)
		u = provider.Usage{InputTokens: t.InputTokens, OutputTokens: t.OutputTokens, ContextTokens: s.contextTokens}
	}
	s.inTurn, s.base, s.contextTokens = false, nil, 0
	return u
}

func (s *session) handleNotification(method string, params json.RawMessage) {
	switch method {
	case "item/agentMessage/delta":
		var p struct {
			Delta string `json:"delta"`
		}
		if json.Unmarshal(params, &p) == nil && p.Delta != "" {
			s.emit(provider.Event{Kind: provider.EventAgentDraft, Text: p.Delta})
		}
	case "item/started", "item/completed":
		var p struct {
			Item item `json:"item"`
		}
		if json.Unmarshal(params, &p) != nil {
			return
		}
		s.handleItem(method == "item/completed", p.Item)
	case "thread/tokenUsage/updated":
		// The thread's total so far, not the turn's.
		var p struct {
			TokenUsage struct {
				Total tokens `json:"total"`
				Last  tokens `json:"last"`
			} `json:"tokenUsage"`
		}
		if json.Unmarshal(params, &p) == nil {
			s.mu.Lock()
			s.sawTokens(p.TokenUsage.Total, p.TokenUsage.Last)
			s.mu.Unlock()
		}
	case "turn/started":
		var p struct {
			Turn struct {
				ID string `json:"id"`
			} `json:"turn"`
		}
		if json.Unmarshal(params, &p) == nil && p.Turn.ID != "" {
			s.mu.Lock()
			s.turnID, s.turnErr = p.Turn.ID, nil
			s.beginTurn()
			s.mu.Unlock()
		}
	case "turn/completed":
		var p struct {
			Turn struct {
				Status string     `json:"status"`
				Error  *turnError `json:"error"`
			} `json:"turn"`
		}
		json.Unmarshal(params, &p)
		s.mu.Lock()
		last, usage, turnErr := s.lastMsg, s.endTurn(), s.turnErr
		s.turnID, s.turnErr = "", nil // nothing left to interrupt
		s.mu.Unlock()
		e := provider.Event{Kind: provider.EventTurnCompleted, Text: last, Usage: usage}
		if p.Turn.Status != "completed" {
			e.IsError = true
			if p.Turn.Error == nil {
				p.Turn.Error = turnErr
			}
			if p.Turn.Error != nil {
				e.Text = p.Turn.Error.Message
				e.Failure = p.Turn.Error.failure()
			} else if e.Text == "" {
				e.Text = "turn " + p.Turn.Status
			}
		}
		s.emit(e)
	case "thread/compacted": // deprecated by the contextCompaction item, which a newer Codex sends too
		s.compacted(false)
	case "error":
		var p struct {
			Error     turnError `json:"error"`
			WillRetry bool      `json:"willRetry"`
		}
		if json.Unmarshal(params, &p) == nil && p.Error.Message != "" {
			if !p.WillRetry { // the turn's failure: told once, as the turn ends
				s.mu.Lock()
				s.turnErr = &p.Error
				s.mu.Unlock()
				return
			}
			// Its retries ("Reconnecting... waiting for network"): the
			// caller sees what the agent is stuck on.
			f := p.Error.failure()
			f.Message = strings.TrimSpace(p.Error.Message + " " + p.Error.AdditionalDetails)
			s.emit(provider.Event{Kind: provider.EventError, Text: f.Message, Failure: f})
		}
	}
}

// compacted is one compaction said, by its item or by thread/compacted:
// told once, whichever of the two ways comes first, or alone.
func (s *session) compacted(item bool) {
	s.mu.Lock()
	before := max(s.compactItems, s.compactNotes)
	if item {
		s.compactItems++
	} else {
		s.compactNotes++
	}
	more := max(s.compactItems, s.compactNotes) > before
	s.mu.Unlock()
	if more {
		s.emit(provider.Event{Kind: provider.EventCompacted})
	}
}

func (s *session) handleItem(completed bool, it item) {
	switch it.Type {
	case "contextCompaction":
		if completed {
			s.compacted(true)
		}
	case "agentMessage":
		if completed && strings.TrimSpace(it.Text) != "" {
			s.mu.Lock()
			s.lastMsg = it.Text
			s.mu.Unlock()
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: it.Text})
		}
		if completed && it.Delivery == "async" && len(it.Questions) > 0 {
			q := &provider.Question{ID: "async:" + it.ID}
			var titles []string
			for i, x := range it.Questions {
				qi := provider.QuestionItem{ID: fmt.Sprint(i + 1), Text: x.Title, AllowOther: true}
				for _, o := range x.Options {
					qi.Options = append(qi.Options, provider.Option{Label: o})
				}
				q.Items = append(q.Items, qi)
				titles = append(titles, x.Title)
			}
			s.mu.Lock()
			if s.asyncAsks == nil {
				s.asyncAsks = map[string][]string{}
			}
			s.asyncAsks[q.ID] = titles
			s.mu.Unlock()
			s.emit(provider.Event{Kind: provider.EventQuestion, Question: q})
		}
	case "commandExecution":
		if !completed {
			s.toolCall(it.ID, provider.ToolShell, "shell", it.Command, nil)
			return
		}
		out, trunc := provider.KeepOutput(it.AggregatedOutput)
		isErr := it.Status != "completed" || (it.ExitCode != nil && *it.ExitCode != 0)
		s.emit(provider.Event{Kind: provider.EventToolResult, CallID: it.ID, Summary: out, IsError: isErr, Truncated: trunc})
	case "fileChange":
		var paths []string
		for _, c := range it.Changes {
			paths = append(paths, c.Path)
		}
		if !completed {
			s.toolCall(it.ID, provider.ToolEdit, "edit", strings.Join(paths, ", "), paths)
			return
		}
		s.emit(provider.Event{Kind: provider.EventToolResult, CallID: it.ID, Summary: it.Status, IsError: it.Status != "completed"})
	case "mcpToolCall":
		if !completed {
			s.toolCall(it.ID, provider.ToolMCP, it.Server+"/"+it.Tool, it.Server+"/"+it.Tool, nil)
			return
		}
		s.emit(provider.Event{Kind: provider.EventToolResult, CallID: it.ID, Summary: it.Status, IsError: it.Status != "completed"})
	case "webSearch":
		if !completed {
			s.toolCall(it.ID, provider.ToolNetwork, "web_search", it.Query, nil)
			return
		}
		s.emit(provider.Event{Kind: provider.EventToolResult, CallID: it.ID, Summary: "done"})
	}
}

// turnError is the app-server's TurnError.
type turnError struct {
	Message           string          `json:"message"`
	AdditionalDetails string          `json:"additionalDetails"`
	CodexErrorInfo    json.RawMessage `json:"codexErrorInfo"`
}

// failure maps codexErrorInfo (a string code, or an object keyed by the
// code with an optional httpStatusCode) to a failure kind; the message
// text decides when the code says nothing.
func (te *turnError) failure() *provider.Failure {
	msg := strings.TrimSpace(te.Message + " " + te.AdditionalDetails)
	f := &provider.Failure{Message: msg, Kind: CodexFailureKind(te.CodexErrorInfo)}
	var withStatus map[string]struct {
		HTTPStatusCode int `json:"httpStatusCode"`
	}
	if json.Unmarshal(te.CodexErrorInfo, &withStatus) == nil {
		for _, v := range withStatus {
			f.HTTPStatus = v.HTTPStatusCode
		}
	}
	if f.Kind == sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED {
		f.Kind = provider.Classify(msg)
	}
	return f
}

// CodexFailureKind maps a codexErrorInfo value (exported for tests).
func CodexFailureKind(info json.RawMessage) sessionv1.FailureKind {
	var code string
	if json.Unmarshal(info, &code) == nil {
		switch code {
		case "contextWindowExceeded":
			return sessionv1.FailureKind_FAILURE_KIND_CONTEXT_OVERFLOW
		case "sessionBudgetExceeded":
			return sessionv1.FailureKind_FAILURE_KIND_LIMIT_REACHED
		case "usageLimitExceeded":
			return sessionv1.FailureKind_FAILURE_KIND_QUOTA
		case "rateLimitExceeded", "serverOverloaded", "flexUnavailable":
			return sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT
		case "cyberPolicy", "misalignmentPolicyViolation", "tooManyDenials":
			return sessionv1.FailureKind_FAILURE_KIND_REFUSED
		case "internalServerError":
			return sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR
		case "unauthorized":
			return sessionv1.FailureKind_FAILURE_KIND_AUTH
		case "badRequest":
			return sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST
		}
		return sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED
	}
	var obj map[string]struct {
		HTTPStatusCode int `json:"httpStatusCode"`
	}
	if json.Unmarshal(info, &obj) != nil {
		return sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED
	}
	for k, v := range obj {
		switch k {
		case "httpConnectionFailed", "responseStreamConnectionFailed", "responseStreamDisconnected", "responseTooManyFailedAttempts":
			if kind := provider.FromHTTPStatus(v.HTTPStatusCode, ""); kind != sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED {
				return kind
			}
			return sessionv1.FailureKind_FAILURE_KIND_NETWORK
		case "activeTurnNotSteerable":
			return sessionv1.FailureKind_FAILURE_KIND_INVALID_REQUEST
		}
	}
	return sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED
}

// toolCall records an action; the gate here only observes (approvalPolicy
// is "never").
func (s *session) toolCall(id string, kind provider.ToolKind, name, summary string, paths []string) {
	a := provider.ToolAction{CallID: id, Kind: kind, Name: name, Summary: summary, Paths: paths}
	if kind == provider.ToolShell {
		a.Command = summary
	}
	d := provider.Decision{Allow: true}
	if s.gate != nil {
		d = s.gate(s.ctx, a)
	}
	sum, _ := provider.Truncate(summary, 500)
	s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: kind, ToolName: name, Summary: sum, Decision: &d})
}

var skipNotifications = [][]byte{
	[]byte(`"method":"item/commandExecution/outputDelta"`),
	[]byte(`"method":"item/reasoning/`),
	[]byte(`"method":"account/rateLimits/updated"`),
	[]byte(`"method":"mcpServer/startupStatus/updated"`),
}

// LatestRelease is Codex's newest release, as npm tags it latest (工单 #178).
func (p *Provider) LatestRelease(ctx context.Context) (string, error) {
	return provider.NPMLatest(ctx, "@openai/codex")
}

// UpdateCommand is `codex update`, Codex's own updater (工单 #178).
func (p *Provider) UpdateCommand() (string, []string) { return p.binary(), []string{"update"} }

var _ provider.Updater = (*Provider)(nil)
