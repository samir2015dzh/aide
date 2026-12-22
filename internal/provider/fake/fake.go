// Package fake is an in-process provider for tests. Prompts are scripts:
// each line is a command:
//
//	say <text>          agent message (\n in text, here and in write and run, is a line break)
//	draft <a>|<b>|...   reply text still being written: pieces a, b, ... 30 ms
//	                    apart (the say that follows is the whole message)
//	warn <text>         an agent error that does not end the turn
//	write <path> <text> edit tool call that writes a file (through the gate)
//	shell <command>     shell tool call (through the gate; not executed)
//	run <command>|<out> shell tool call that printed out (not executed)
//	tokens <in> <out> [<ctx>]  the turn's usage (default 10 and 5), and how
//	                    full the context is (default 0: not said)
//	sleep <duration>    pause
//	fail <text>         end the turn with an error
//	fail-times <n> <t>  end the turn with error t the first n times this
//	                    line runs in the conversation, then go on
//	quota <d>           end the turn with a usage-limit error that says the
//	                    limit resets in d (its retry-after, 工单 #293)
//	crash               the process exits mid-turn
//	oom                 the memory guard stops the process mid-turn (工单 #249),
//	                    as the process says it (provider.Proc)
//	oom-told            the same, the turn ending first with that error, as
//	                    an ACP agent's or Codex's request reports it
//	oom-idle <d>        d after this line, the memory guard stops the process,
//	                    whatever it is doing (between turns, say)
//	hang                no output until stopped
//	refuse-steer        the turn takes no more steered messages (as Codex's
//	                    review does not: activeTurnNotSteerable)
//	tool-sleep <d>      a shell tool that runs for d without output
//	output <n>          a shell tool printing n bytes (numbered lines, then END)
//	chatter <d>         output that is not an event (thinking) for d
//	overflow            end the turn with a context-overflow error
//	retry-forever <t>   keep reporting error t without doing anything (as
//	                    Codex does while it waits for the network)
//	refuse-resume       end the first turn of a resumed process with a
//	                    refused-resume error (as Claude Code does), then exit
//	notice              agent message "notice: yes|no" (was the prompt
//	                    prefixed with Aide's continuity notice)
//	resumed             agent message "resumed: <ref>" ("" when fresh)
//	env <name>          agent message "<name>=<value>" from the agent's
//	                    environment ("" when unset)
//	images              agent message "images: <file names>" (the images
//	                    this turn got, comma-separated)
//	files               agent message "files: <file names>" (the other
//	                    files this turn got, comma-separated)
//	ask <h>|<q>|<a,b>   ask question q (header h, options a and b) and wait;
//	                    then agent message "answer: <value>" or
//	                    "declined: <message>"
//	ask-secret <h>|<q>  the same, a secret free-text question
//	ask-multi <h>|<q>|<a;b>  the same, a multiple choice with typed text
//	                    besides, its options ";"-separated (a label may
//	                    hold ", "); then agent message "picked: <JSON
//	                    {selected, text}>", what it was given
//	message <to>|<text> call the session's message_send tool (Aide's MCP
//	                    server) to write text to agent to ("" for the
//	                    session's creator); its result is the turn's
//	tool <name> <json>  call Aide's tool name with the JSON arguments; its
//	                    result is the turn's ("error: " and it, when it failed)
//	tools               agent message "tools: <names>" (Aide's tools, sorted)
//	instructions        agent message: what the system prompt was given
//	                    (StartSpec.Instructions; "instructions: none" when empty)
//	background <d> <w>  leave work w running in the background (工单 #276):
//	                    it is listed (EventBackground, Background) until, d
//	                    later and between turns, it ends and the agent begins
//	                    a turn by itself (EventWake "<w> completed"), says
//	                    "woke: <w>" and ends the turn; stopped with the process
//	rename <text>       the agent renames its conversation (EventTitle, as
//	                    Claude Code's /rename)
//	made-up-title <t>   the agent names its conversation t itself
//	                    (EventTitle, Generated)
//
// Steer appends a script to the running turn, run before it completes.
//
// Aide's automatic retry after a rate limit (a prompt saying "automatic
// retry") runs the conversation's last script again, then the rest of the
// prompt: the agent goes on with what it was doing.
//
// AIDE_FAKE_SCRIPTS names a JSON object of prompts and their scripts: a
// prompt ending in one of them runs its script instead, so a demo world's
// conversations read as a person wrote them (e2e TestScreens).
//
// Start itself fails on a resume when the prompt has a line
// "resume-start-reject" (refused).
package fake

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"

	"github.com/samir2015dzh/aide/internal/memguard"
	"github.com/samir2015dzh/aide/internal/provider"
)

type Provider struct{}

// Per conversation (provider ref), across its processes: the last script
// it ran, and how often each fail-times line has failed.
var lastScripts, failTimes sync.Map

func (Provider) Name() string { return "fake" }

func (Provider) Discover(context.Context) provider.Info {
	return provider.Info{Name: "fake", Available: true, Version: "1.0.0", LoggedIn: true}
}

func (Provider) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	if spec.ResumeRef != "" {
		for _, line := range strings.Split(spec.Prompt, "\n") {
			if strings.TrimSpace(line) == "resume-start-reject" {
				return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED, "no rollout found for thread id "+spec.ResumeRef)
			}
		}
	}
	ref := spec.ResumeRef
	if ref == "" {
		ref = spec.NewRef
	}
	s := &session{spec: spec, ref: ref, events: make(chan provider.Event, 64), done: make(chan struct{}), inbox: make(chan provider.Input, 4), interrupt: make(chan struct{}, 1), woken: make(chan string, 8)}
	s.events <- provider.Event{Kind: provider.EventRef, Ref: ref}
	if !spec.Standby {
		s.inbox <- provider.Input{Text: spec.Prompt, Images: spec.Images, Files: spec.Files}
		s.inTurn = true // from the start, as an agent reading its input
	}
	go s.run(ctx)
	return s, nil
}

type session struct {
	spec      provider.StartSpec
	ref       string
	events    chan provider.Event
	done      chan struct{}
	inbox     chan provider.Input
	interrupt chan struct{}
	once      sync.Once
	n         int
	turns     int

	mu   sync.Mutex
	last time.Time
	err  error
	// inTurn: a turn is running and takes steered scripts, which run
	// after its own script, before it completes.
	inTurn  bool
	steered []string
	refuses bool             // refuse-steer
	images  []provider.Image // this turn's
	files   []provider.File  // this turn's
	usage   provider.Usage   // this turn's, from tokens
	asked   map[string]chan provider.Reply
	// bg is the work left running in the background; woken, what of it
	// ended, for run to begin a turn by itself.
	bg    []string
	woken chan string
}

// Background reports whether work left running in the background goes on
// (provider.Backgrounder).
func (s *session) Background() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.bg) > 0
}

func (s *session) Events() <-chan provider.Event { return s.events }
func (s *session) Done() <-chan struct{}         { return s.done }
func (s *session) Err() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.err
}
func (s *session) Pgid() int { return 0 }
func (s *session) LastActivity() time.Time {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.last
}

// Diagnose has nothing to see: the fake runs in this process.
func (s *session) Diagnose() provider.Diagnosis { return provider.Diagnosis{} }

func (s *session) Send(_ context.Context, in provider.Input) error {
	select {
	case s.inbox <- in:
		return nil
	case <-s.done:
		return errors.New("closed")
	}
}

func (s *session) Steer(_ context.Context, in provider.Input) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if !s.inTurn {
		return errors.New("no turn is running")
	}
	if s.refuses {
		return errors.New("this turn takes no input")
	}
	s.steered = append(s.steered, in.Text)
	s.images = append(s.images, in.Images...)
	s.files = append(s.files, in.Files...)
	return nil
}

func (s *session) Answer(_ context.Context, id string, r provider.Reply) error {
	s.mu.Lock()
	ch := s.asked[id]
	delete(s.asked, id)
	s.mu.Unlock()
	if ch == nil {
		return errors.New("no such question")
	}
	ch <- r
	return nil
}

func (s *session) Interrupt(context.Context) error {
	select {
	case s.interrupt <- struct{}{}:
	default:
	}
	return nil
}

func (s *session) Close() error {
	s.once.Do(func() { close(s.done) })
	return nil
}

func (s *session) run(ctx context.Context) {
	defer close(s.events)
	for {
		select {
		case <-s.done:
			return
		case in := <-s.inbox:
			s.turn(ctx, in)
		case w := <-s.woken:
			s.wake(w)
		}
	}
}

// wake ends work w left in the background, and begins a turn for it.
func (s *session) wake(w string) {
	s.mu.Lock()
	for i, x := range s.bg {
		if x == w {
			s.bg = append(s.bg[:i:i], s.bg[i+1:]...)
			break
		}
	}
	left := append([]string(nil), s.bg...)
	s.inTurn = true
	s.mu.Unlock()
	defer func() {
		s.mu.Lock()
		s.inTurn = false
		s.mu.Unlock()
	}()
	s.emit(provider.Event{Kind: provider.EventBackground, Tasks: left})
	s.emit(provider.Event{Kind: provider.EventWake, Text: w + " completed"})
	s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: "woke: " + w})
	s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: "woke: " + w, Usage: provider.Usage{InputTokens: 10, OutputTokens: 5}})
}

func (s *session) emit(e provider.Event) bool {
	if e.Kind != provider.EventError { // a retry is not progress
		s.touch()
	}
	select {
	case s.events <- e:
		return true
	case <-s.done:
		return false
	}
}

func (s *session) touch() {
	s.mu.Lock()
	s.last = time.Now()
	s.mu.Unlock()
}

// guardStop is how a process the memory guard stopped ends (provider.Proc).
var guardStop = errors.New("signal: killed: " + memguard.Stopped + ": it and the programs it ran went over 64 MB, the limit for each agent on this machine")

// exit ends the process: no more events, Done closed.
func (s *session) exit(err error) {
	s.mu.Lock()
	s.err = err
	s.mu.Unlock()
	s.Close()
}

func (s *session) turn(ctx context.Context, in provider.Input) {
	s.turns++
	prompt := in.Text
	s.mu.Lock()
	s.inTurn, s.images, s.files, s.usage = true, in.Images, in.Files, provider.Usage{InputTokens: 10, OutputTokens: 5}
	s.mu.Unlock()
	if b, err := os.ReadFile(os.Getenv("AIDE_FAKE_SCRIPTS")); err == nil {
		var scripts map[string]string
		json.Unmarshal(b, &scripts)
		for p, script := range scripts {
			if strings.HasSuffix(strings.TrimSpace(prompt), p) {
				prompt = script
			}
		}
	}
	if strings.Contains(prompt, "automatic retry") {
		if last, ok := lastScripts.Load(s.ref); ok {
			prompt = last.(string) + "\n" + prompt
		}
	} else {
		lastScripts.Store(s.ref, prompt)
	}
	defer func() {
		s.mu.Lock()
		s.inTurn, s.steered, s.refuses = false, nil, false
		s.mu.Unlock()
	}()
	var last string
	for {
		l, ended := s.script(ctx, prompt)
		if ended {
			return
		}
		if l != "" {
			last = l
		}
		s.mu.Lock()
		if len(s.steered) == 0 {
			s.inTurn = false
			s.mu.Unlock()
			break
		}
		prompt = strings.Join(s.steered, "\n")
		s.steered = nil
		s.mu.Unlock()
	}
	s.mu.Lock()
	usage := s.usage
	s.mu.Unlock()
	s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: last, Usage: usage})
}

// script runs one prompt's commands; ended: the turn already ended (an
// error, a crash, the process stopping).
func (s *session) script(ctx context.Context, prompt string) (last string, ended bool) {
	for _, line := range strings.Split(prompt, "\n") {
		cmd, arg, _ := strings.Cut(strings.TrimSpace(line), " ")
		s.n++
		id := "call-" + string(rune('a'+s.n%26))
		switch cmd {
		case "Reply": // Test's fixed prompt (machine.TestAgent): answered as a model would
			last = "ready"
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "background":
			ds, w, _ := strings.Cut(arg, " ")
			d, _ := time.ParseDuration(ds)
			s.mu.Lock()
			s.bg = append(s.bg, w)
			tasks := append([]string(nil), s.bg...)
			s.mu.Unlock()
			s.emit(provider.Event{Kind: provider.EventBackground, Tasks: tasks})
			go func() {
				select {
				case <-time.After(d):
					select {
					case s.woken <- w:
					case <-s.done:
					}
				case <-s.done:
				}
			}()
		case "say":
			arg = strings.ReplaceAll(arg, `\n`, "\n")
			last = arg
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: arg})
		case "draft":
			for _, piece := range strings.Split(arg, "|") {
				s.emit(provider.Event{Kind: provider.EventAgentDraft, Text: piece})
				select {
				case <-time.After(30 * time.Millisecond):
				case <-s.done:
					return "", true
				}
			}
		case "warn":
			s.emit(provider.Event{Kind: provider.EventError, Text: arg})
		case "message": // message <to>|<text>: through the session's message_send tool
			to, text, _ := strings.Cut(arg, "|")
			s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: provider.ToolOther, ToolName: "message_send", Summary: to})
			res, isErr := s.callTool(ctx, "message_send", map[string]any{"to": to, "message": text})
			last = res
			s.emit(provider.Event{Kind: provider.EventToolResult, CallID: id, Summary: res, IsError: isErr})
		case "tool": // tool <name> <json>
			name, js, _ := strings.Cut(arg, " ")
			var args map[string]any
			json.Unmarshal([]byte(js), &args)
			s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: provider.ToolMCP, ToolName: name, Summary: name})
			res, isErr := s.callTool(ctx, name, args)
			if isErr {
				res = "error: " + res
			}
			last = res
			s.emit(provider.Event{Kind: provider.EventToolResult, CallID: id, Summary: res, IsError: isErr})
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: res})
		case "tools":
			last = "tools: " + strings.Join(s.toolNames(ctx), ",")
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "instructions":
			last = s.spec.Instructions
			if last == "" {
				last = "instructions: none"
			}
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "write":
			path, text, _ := strings.Cut(arg, " ")
			text = strings.ReplaceAll(text, `\n`, "\n")
			a := provider.ToolAction{CallID: id, Kind: provider.ToolEdit, Name: "Write", Paths: []string{path}, Summary: path}
			d := s.decide(ctx, a)
			s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: a.Kind, ToolName: a.Name, Summary: a.Summary, Decision: &d})
			res := "ok"
			if d.Allow {
				p := path
				if !filepath.IsAbs(p) {
					p = filepath.Join(s.spec.WorkDir, p)
				}
				os.MkdirAll(filepath.Dir(p), 0o755)
				if err := os.WriteFile(p, []byte(text+"\n"), 0o644); err != nil {
					res = err.Error()
				}
			} else {
				res = "denied: " + d.Reason
			}
			s.emit(provider.Event{Kind: provider.EventToolResult, CallID: id, Summary: res, IsError: !d.Allow})
		case "shell":
			a := provider.ToolAction{CallID: id, Kind: provider.ToolShell, Name: "Bash", Command: arg, Summary: arg}
			d := s.decide(ctx, a)
			s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: a.Kind, ToolName: a.Name, Summary: a.Summary, Decision: &d})
			s.emit(provider.Event{Kind: provider.EventToolResult, CallID: id, Summary: "simulated", IsError: !d.Allow})
		case "run":
			command, out, _ := strings.Cut(arg, "|")
			s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: provider.ToolShell, ToolName: "Bash", Summary: command, Decision: &provider.Decision{Allow: true}})
			s.emit(provider.Event{Kind: provider.EventToolResult, CallID: id, Summary: strings.ReplaceAll(out, `\n`, "\n")})
		case "tokens":
			in, out, _ := strings.Cut(arg, " ")
			out, full, _ := strings.Cut(out, " ")
			full, window, _ := strings.Cut(full, " ") // window: how large the agent says its context is (工单 #287)
			i, _ := strconv.ParseUint(in, 10, 64)
			o, _ := strconv.ParseUint(out, 10, 64)
			c, _ := strconv.ParseUint(full, 10, 64)
			w, _ := strconv.ParseUint(window, 10, 64)
			s.mu.Lock()
			s.usage = provider.Usage{InputTokens: i, OutputTokens: o, ContextTokens: c, ContextWindow: w}
			s.mu.Unlock()
		case "sleep":
			d, _ := time.ParseDuration(arg)
			select {
			case <-time.After(d):
			case <-s.interrupt:
				s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: "interrupted", IsError: true})
				return "", true
			case <-s.done:
				return "", true
			}
		case "fail":
			s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: arg, IsError: true})
			return "", true
		case "quota":
			d, _ := time.ParseDuration(arg)
			s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: "usage limit reached", IsError: true,
				Failure: &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_QUOTA, Message: "usage limit reached; resets in " + arg, RetryAfter: d}})
			return "", true
		case "rename", "made-up-title":
			s.emit(provider.Event{Kind: provider.EventTitle, Text: arg, Generated: cmd == "made-up-title"})
		case "fail-times":
			n, text, _ := strings.Cut(arg, " ")
			times, _ := strconv.Atoi(n)
			key := s.ref + "\x00" + line
			v, _ := failTimes.LoadOrStore(key, 0)
			if v.(int) < times {
				failTimes.Store(key, v.(int)+1)
				s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: text, IsError: true})
				return "", true
			}
		case "crash":
			s.exit(errors.New("exit status 1: fake crash"))
			return "", true
		case "oom":
			s.exit(guardStop)
			return "", true
		case "oom-told":
			s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: "exited: " + guardStop.Error(), IsError: true})
			s.exit(guardStop)
			return "", true
		case "oom-idle":
			d, _ := time.ParseDuration(arg)
			time.AfterFunc(d, func() { s.exit(guardStop) })
		case "hang":
			<-s.done
			return "", true
		case "refuse-steer":
			s.mu.Lock()
			s.refuses = true
			s.mu.Unlock()
		case "output": // a shell command printing arg bytes, numbered lines ending "END"
			n, _ := strconv.Atoi(arg)
			var b strings.Builder
			for i := 1; b.Len() < n-4; i++ {
				fmt.Fprintf(&b, "line %07d of the output\n", i)
			}
			out := b.String()[:max(n-4, 0)] + "END\n"
			s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: provider.ToolShell, ToolName: "Bash", Summary: "print " + arg, Decision: &provider.Decision{Allow: true}})
			kept, cut := provider.KeepOutput(out)
			s.emit(provider.Event{Kind: provider.EventToolResult, CallID: id, Summary: kept, Truncated: cut})
		case "tool-sleep":
			d, _ := time.ParseDuration(arg)
			s.emit(provider.Event{Kind: provider.EventToolCall, CallID: id, ToolKind: provider.ToolShell, ToolName: "Bash", Summary: "sleep " + arg, Decision: &provider.Decision{Allow: true}})
			select {
			case <-time.After(d):
			case <-s.done:
				return "", true
			}
			s.emit(provider.Event{Kind: provider.EventToolResult, CallID: id, Summary: "slept"})
		case "chatter":
			d, _ := time.ParseDuration(arg)
			for end := time.Now().Add(d); time.Now().Before(end); {
				s.touch()
				select {
				case <-time.After(20 * time.Millisecond):
				case <-s.done:
					return "", true
				}
			}
		case "retry-forever":
			for {
				s.emit(provider.Event{Kind: provider.EventError, Text: arg, Failure: &provider.Failure{Kind: provider.Classify(arg), Message: arg}})
				select {
				case <-time.After(50 * time.Millisecond):
				case <-s.done:
					return "", true
				}
			}
		case "overflow":
			s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: "Prompt is too long", IsError: true,
				Failure: &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_CONTEXT_OVERFLOW, Message: "Prompt is too long"}})
			return "", true
		case "refuse-resume":
			if s.spec.ResumeRef != "" && s.turns == 1 {
				msg := "No conversation found with session ID: " + s.spec.ResumeRef
				s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: msg, IsError: true,
					Failure: &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_RESUME_REJECTED, Message: msg}})
				s.exit(errors.New("exit status 1"))
				return "", true
			}
		case "handoff": // what a session moved from another machine was told (工单 #250), on one line
			last = "handoff: no"
			if i := strings.Index(prompt, "[Aide] This session moved here"); i >= 0 {
				told, _, _ := strings.Cut(prompt[i:], "\nhandoff")
				last = "handoff: " + strings.Join(strings.Fields(told), " ")
			}
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "notice":
			last = "notice: no"
			if strings.Contains(prompt, "[Aide] The earlier conversation") {
				last = "notice: yes"
			}
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "ask", "ask-secret", "ask-multi":
			parts := strings.SplitN(arg, "|", 3)
			for len(parts) < 3 {
				parts = append(parts, "")
			}
			item := provider.QuestionItem{ID: "q1", Header: parts[0], Text: parts[1], AllowOther: true, Secret: cmd == "ask-secret", MultiSelect: cmd == "ask-multi"}
			sep := ","
			if item.MultiSelect {
				sep = ";"
			}
			for _, o := range strings.Split(parts[2], sep) {
				if o != "" {
					item.Options = append(item.Options, provider.Option{Label: o})
				}
			}
			ch := make(chan provider.Reply, 1)
			s.mu.Lock()
			if s.asked == nil {
				s.asked = map[string]chan provider.Reply{}
			}
			qid := "fq-" + id
			s.asked[qid] = ch
			s.mu.Unlock()
			if !s.emit(provider.Event{Kind: provider.EventQuestion, Question: &provider.Question{ID: qid, Items: []provider.QuestionItem{item}}}) {
				return "", true
			}
			select {
			case r := <-ch:
				if r.Declined {
					last = "declined: " + r.Message
				} else {
					for _, a := range r.Answers {
						last = "answer: " + a.Value()
						if item.MultiSelect {
							b, _ := json.Marshal(map[string]any{"selected": a.Selected, "text": a.Text})
							last = "picked: " + string(b)
						}
					}
				}
				s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
			case <-s.interrupt:
				s.emit(provider.Event{Kind: provider.EventTurnCompleted, Text: "interrupted", IsError: true})
				return "", true
			case <-s.done:
				return "", true
			}
		case "images":
			s.mu.Lock()
			var names []string
			for _, img := range s.images {
				names = append(names, filepath.Base(img.Path))
			}
			s.mu.Unlock()
			last = "images: " + strings.Join(names, ",")
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "files":
			s.mu.Lock()
			var names []string
			for _, f := range s.files {
				names = append(names, f.Name)
			}
			s.mu.Unlock()
			last = "files: " + strings.Join(names, ",")
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "resumed":
			last = "resumed: " + s.spec.ResumeRef
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		case "env":
			v := ""
			for _, kv := range s.spec.Env {
				if name, val, ok := strings.Cut(kv, "="); ok && name == arg {
					v = val
				}
			}
			last = arg + "=" + v
			s.emit(provider.Event{Kind: provider.EventAgentMessage, Text: last})
		}
	}
	return last, false
}

func (s *session) decide(ctx context.Context, a provider.ToolAction) provider.Decision {
	if s.spec.Gate == nil {
		return provider.Decision{Allow: true}
	}
	return s.spec.Gate(ctx, a)
}

// connect starts Aide's MCP server, the way an agent does.
func (s *session) connect(ctx context.Context) (*mcp.ClientSession, error) {
	if len(s.spec.MCPServers) == 0 {
		return nil, errors.New("no Aide tools in this session")
	}
	m := s.spec.MCPServers[0]
	cmd := exec.CommandContext(ctx, m.Command, m.Args...)
	cmd.Env = os.Environ()
	for k, v := range m.Env {
		cmd.Env = append(cmd.Env, k+"="+v)
	}
	cs, err := mcp.NewClient(&mcp.Implementation{Name: "fake", Version: "1"}, nil).Connect(ctx, &mcp.CommandTransport{Command: cmd}, nil)
	if err != nil {
		return nil, fmt.Errorf("starting the tools: %w", err)
	}
	return cs, nil
}

// toolNames are the names of the tools Aide gave the session, sorted.
func (s *session) toolNames(ctx context.Context) []string {
	cs, err := s.connect(ctx)
	if err != nil {
		return nil
	}
	defer cs.Close()
	res, err := cs.ListTools(ctx, nil)
	if err != nil {
		return nil
	}
	var names []string
	for _, t := range res.Tools {
		names = append(names, t.Name)
	}
	sort.Strings(names)
	return names
}

// callTool calls one of the tools Aide gave the session, the way an
// agent does: it starts the MCP server and calls the tool.
func (s *session) callTool(ctx context.Context, name string, args map[string]any) (string, bool) {
	cs, err := s.connect(ctx)
	if err != nil {
		return err.Error(), true
	}
	defer cs.Close()
	res, err := cs.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: args})
	if err != nil {
		return err.Error(), true
	}
	var out []string
	for _, c := range res.Content {
		if t, ok := c.(*mcp.TextContent); ok {
			out = append(out, t.Text)
		}
	}
	return strings.Join(out, "\n"), res.IsError
}
