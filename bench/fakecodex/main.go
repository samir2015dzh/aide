// Command fakecodex speaks the Codex app-server protocol (JSON-RPC over
// stdio, JSONL) so load tests exercise the real Codex adapter, process
// spawning and pipes without calling a model. Behaviour per turn:
//
//	FAKE_CODEX_TURN_MS       total turn duration (default 200)
//	FAKE_CODEX_DELTAS        agentMessage delta notifications (default 20)
//	FAKE_CODEX_COMMANDS      commandExecution items (default 2)
//	FAKE_CODEX_OUTPUT_BYTES  aggregated output per command (default 512)
//	FAKE_CODEX_WRITE         files written per turn (default 1)
//	FAKE_CODEX_MESSAGES      agent messages between commands (default 0)
//	FAKE_CODEX_BALLAST_MB    resident memory to hold, like a real CLI (default 0)
//	FAKE_CODEX_LOG           file to append each thread/start's params to
//	FAKE_CODEX_START_MS      time thread/start takes to answer (default 0)
//	FAKE_CODEX_FAIL_START    a file: while it exists, thread/start removes
//	                         it and Codex exits, as one dying at its start
//	FAKE_CODEX_OVERLOADED    a file holding a count: while it is above 0, a
//	                         turn fails after its commands as Codex's does on
//	                         a model at capacity, and the count goes down
//	FAKE_CODEX_THREADS       a directory keeping threads' names and archived
//	                         state across processes, as Codex does:
//	                         thread/name/set, thread/archive and
//	                         thread/unarchive answer as Codex 0.167 does, and
//	                         thread/resume refuses an archived thread, and
//	                         one another Codex process has open (a file
//	                         <thread>.busy), as Codex 0.169 does, which
//	                         thread/fork still copies; each of these calls
//	                         is appended to calls in it; and each thread's
//	                         token total (<thread>.tokens), which a resumed
//	                         thread's goes on from, as Codex's does
//
// A prompt holding "compact-now" has the context compacted before its
// reply, as Codex 0.178 says it: a contextCompaction item, and beside it the
// older thread/compacted (工单 #292).
//
// Each model request (one per command, and the reply's) adds 100 input and
// 50 output tokens to the thread's total, reported with
// thread/tokenUsage/updated as Codex does: the thread's total so far and
// the request's own (last).
// model/list offers gpt-fake-big (the default) and gpt-fake-small;
// config/read answers FAKE_CODEX_CONFIG, a JSON object (default {});
// thread/start answers the model and reasoning effort the thread runs with.
package main

import (
	"bufio"
	"cmp"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
)

func envInt(k string, d int) int {
	if v, err := strconv.Atoi(os.Getenv(k)); err == nil {
		return v
	}
	return d
}

var (
	turnMS   = envInt("FAKE_CODEX_TURN_MS", 200)
	deltas   = envInt("FAKE_CODEX_DELTAS", 20)
	commands = envInt("FAKE_CODEX_COMMANDS", 2)
	messages = envInt("FAKE_CODEX_MESSAGES", 0)
	outBytes = envInt("FAKE_CODEX_OUTPUT_BYTES", 512)
	writes   = envInt("FAKE_CODEX_WRITE", 1)
	ballast  []byte
)

type msg struct {
	ID     json.RawMessage `json:"id,omitempty"`
	Method string          `json:"method,omitempty"`
	Params json.RawMessage `json:"params,omitempty"`
}

var (
	outMu sync.Mutex
	out   = bufio.NewWriterSize(os.Stdout, 64<<10)
)

func send(v any) {
	b, _ := json.Marshal(v)
	outMu.Lock()
	out.Write(b)
	out.WriteByte('\n')
	out.Flush()
	outMu.Unlock()
}

func reply(id json.RawMessage, result any) { send(map[string]any{"id": id, "result": result}) }
func notify(method string, params any)     { send(map[string]any{"method": method, "params": params}) }
func fail(id json.RawMessage, message string) {
	send(map[string]any{"id": id, "error": map[string]any{"code": -32600, "message": message}})
}

// threads answers thread/name/set, thread/archive and thread/unarchive, and
// refuses to resume an archived thread, keeping state in FAKE_CODEX_THREADS.
// It reports whether it answered (a resume it lets through is not).
func threads(m msg) bool {
	dir := os.Getenv("FAKE_CODEX_THREADS")
	if dir == "" {
		return false
	}
	var p struct {
		ThreadID string `json:"threadId"`
		Name     string `json:"name"`
	}
	json.Unmarshal(m.Params, &p)
	if f, err := os.OpenFile(filepath.Join(dir, "calls"), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644); err == nil {
		fmt.Fprintln(f, strings.TrimSpace(m.Method+" "+p.ThreadID+" "+p.Name))
		f.Close()
	}
	archived := filepath.Join(dir, p.ThreadID+".archived")
	_, err := os.Stat(archived)
	isArchived := err == nil
	switch m.Method {
	case "thread/fork":
		return false
	case "thread/resume":
		if _, err := os.Stat(filepath.Join(dir, p.ThreadID+".busy")); err == nil {
			fail(m.ID, "thread "+p.ThreadID+" already has an active writer")
			return true
		}
		if !isArchived {
			return false
		}
		fail(m.ID, fmt.Sprintf("session %s is archived. Run `codex unarchive %s` to unarchive it first.", p.ThreadID, p.ThreadID))
	case "thread/archive":
		if isArchived {
			fail(m.ID, "no rollout found for thread id "+p.ThreadID)
			return true
		}
		os.WriteFile(archived, nil, 0o644)
		reply(m.ID, map[string]any{})
	case "thread/unarchive":
		if !isArchived {
			fail(m.ID, "no archived rollout found for thread id "+p.ThreadID)
			return true
		}
		os.Remove(archived)
		reply(m.ID, map[string]any{"thread": map[string]any{"id": p.ThreadID}})
	case "thread/name/set":
		if isArchived {
			fail(m.ID, "no rollout found for thread id "+p.ThreadID)
			return true
		}
		os.WriteFile(filepath.Join(dir, p.ThreadID+".name"), []byte(p.Name), 0o644)
		reply(m.ID, map[string]any{})
	}
	return true
}

type state struct {
	mu       sync.Mutex
	thread   string
	tokens   [2]int // the thread's total: input, output
	cwd      string
	turn     int
	cancel   chan struct{}
	nextItem int
}

func main() {
	if mb := envInt("FAKE_CODEX_BALLAST_MB", 0); mb > 0 {
		ballast = make([]byte, mb<<20)
		for i := 0; i < len(ballast); i += 4096 {
			ballast[i] = 1
		}
	}
	st := &state{}
	sc := bufio.NewScanner(os.Stdin)
	sc.Buffer(make([]byte, 64<<10), 32<<20)
	for sc.Scan() {
		var m msg
		if json.Unmarshal(sc.Bytes(), &m) != nil {
			continue
		}
		switch m.Method {
		case "thread/resume", "thread/fork", "thread/archive", "thread/unarchive", "thread/name/set":
			if threads(m) {
				continue
			}
		}
		switch m.Method {
		case "initialize":
			reply(m.ID, map[string]any{"userAgent": "fakecodex/1.0", "platformOs": "fake"})
		case "initialized":
		case "model/list":
			efforts := []any{map[string]any{"reasoningEffort": "low"}, map[string]any{"reasoningEffort": "high"}}
			reply(m.ID, map[string]any{"data": []any{
				map[string]any{"id": "gpt-fake-big", "displayName": "GPT-Fake-Big", "isDefault": true, "defaultReasoningEffort": "high",
					"supportedReasoningEfforts": append(efforts, map[string]any{"reasoningEffort": "xhigh"})},
				map[string]any{"id": "gpt-fake-small", "displayName": "GPT-Fake-Small", "defaultReasoningEffort": "low", "supportedReasoningEfforts": efforts},
			}})
		case "config/read":
			cfg := json.RawMessage(`{}`)
			if c := os.Getenv("FAKE_CODEX_CONFIG"); c != "" {
				cfg = json.RawMessage(c)
			}
			reply(m.ID, map[string]any{"config": cfg})
		case "thread/start", "thread/resume", "thread/fork":
			if f := os.Getenv("FAKE_CODEX_FAIL_START"); f != "" && os.Remove(f) == nil {
				fmt.Fprintln(os.Stderr, "fakecodex: failing this start")
				os.Exit(1)
			}
			time.Sleep(time.Duration(envInt("FAKE_CODEX_START_MS", 0)) * time.Millisecond)
			if log := os.Getenv("FAKE_CODEX_LOG"); log != "" && m.Method == "thread/start" {
				if f, err := os.OpenFile(log, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644); err == nil {
					f.Write(append(append([]byte{}, m.Params...), '\n'))
					f.Close()
				}
			}
			var p struct {
				Cwd      string `json:"cwd"`
				ThreadID string `json:"threadId"`
				Model    string `json:"model"`
				Config   struct {
					Effort string `json:"model_reasoning_effort"`
				} `json:"config"`
			}
			json.Unmarshal(m.Params, &p)
			// What it runs with, as Codex answers: what it was passed,
			// else its configuration, else the default model's.
			var cfg struct {
				Model  string `json:"model"`
				Effort string `json:"model_reasoning_effort"`
			}
			json.Unmarshal([]byte(os.Getenv("FAKE_CODEX_CONFIG")), &cfg)
			model := cmp.Or(p.Model, cfg.Model, "gpt-fake-big")
			effort := cmp.Or(p.Config.Effort, cfg.Effort, map[string]string{"gpt-fake-big": "high", "gpt-fake-small": "low"}[model])
			st.mu.Lock()
			st.cwd = p.Cwd
			st.thread = p.ThreadID
			st.tokens = [2]int{}
			if dir := os.Getenv("FAKE_CODEX_THREADS"); dir != "" && st.thread != "" { // a fork copies the total too
				b, _ := os.ReadFile(filepath.Join(dir, st.thread+".tokens"))
				fmt.Sscan(string(b), &st.tokens[0], &st.tokens[1])
			}
			if st.thread == "" || m.Method == "thread/fork" { // a fork is a new thread

				st.thread = fmt.Sprintf("thr_%d_%d", os.Getpid(), time.Now().UnixNano())
			}
			st.mu.Unlock()
			reply(m.ID, map[string]any{"thread": map[string]any{"id": st.thread}, "model": model, "reasoningEffort": effort})
			notify("thread/started", map[string]any{"thread": map[string]any{"id": st.thread}})
		case "turn/start":
			var p struct {
				Input []struct {
					Text string `json:"text"`
				} `json:"input"`
			}
			json.Unmarshal(m.Params, &p)
			st.mu.Lock()
			st.turn++
			turnID := fmt.Sprintf("turn_%d", st.turn)
			cancel := make(chan struct{})
			st.cancel = cancel
			st.mu.Unlock()
			reply(m.ID, map[string]any{"turn": map[string]any{"id": turnID}})
			text := ""
			if len(p.Input) > 0 {
				text = p.Input[0].Text
			}
			go runTurn(st, turnID, text, cancel)
		case "turn/interrupt":
			st.mu.Lock()
			if st.cancel != nil {
				close(st.cancel)
				st.cancel = nil
			}
			st.mu.Unlock()
			reply(m.ID, map[string]any{})
		default:
			if len(m.ID) > 0 && m.Method != "" {
				reply(m.ID, map[string]any{})
			}
		}
	}
}

func (st *state) item() string {
	st.mu.Lock()
	defer st.mu.Unlock()
	st.nextItem++
	return fmt.Sprintf("item_%d", st.nextItem)
}

// request counts a model request's tokens into the thread's total and
// reports it.
func (st *state) request(turnID string) {
	const in, out = 100, 50
	st.mu.Lock()
	st.tokens[0] += in
	st.tokens[1] += out
	thread, total := st.thread, st.tokens
	st.mu.Unlock()
	if dir := os.Getenv("FAKE_CODEX_THREADS"); dir != "" {
		os.WriteFile(filepath.Join(dir, thread+".tokens"), []byte(fmt.Sprint(total[0], total[1])), 0o644)
	}
	count := func(in, out int) map[string]any {
		return map[string]any{"totalTokens": in + out, "inputTokens": in, "cachedInputTokens": 0, "outputTokens": out, "reasoningOutputTokens": 0}
	}
	notify("thread/tokenUsage/updated", map[string]any{"threadId": thread, "turnId": turnID,
		"tokenUsage": map[string]any{"total": count(total[0], total[1]), "last": count(in, out), "modelContextWindow": 272000}})
}

func runTurn(st *state, turnID, prompt string, cancel chan struct{}) {
	notify("turn/started", map[string]any{"turn": map[string]any{"id": turnID}})
	steps := deltas + commands*2 + messages + writes*2 + 1
	pause := time.Duration(turnMS) * time.Millisecond / time.Duration(max(steps, 1))
	wait := func() bool {
		select {
		case <-cancel:
			return false
		case <-time.After(pause):
			return true
		}
	}
	interrupted := func() {
		notify("turn/completed", map[string]any{"turn": map[string]any{"id": turnID, "status": "interrupted"}})
	}
	output := strings.Repeat("x", outBytes)
	for i := 0; i < commands; i++ {
		st.request(turnID) // the request that ran the command
		id := st.item()
		notify("item/started", map[string]any{"item": map[string]any{"id": id, "type": "commandExecution", "command": "echo fake", "status": "inProgress"}})
		if !wait() {
			interrupted()
			return
		}
		notify("item/completed", map[string]any{"item": map[string]any{"id": id, "type": "commandExecution", "command": "echo fake", "status": "completed", "exitCode": 0, "aggregatedOutput": output}})
		if !wait() {
			interrupted()
			return
		}
		// spread the commentary messages over the commands
		if messages > 0 && i*messages/max(commands, 1) != (i+1)*messages/max(commands, 1) {
			notify("item/completed", map[string]any{"item": map[string]any{"id": st.item(), "type": "agentMessage",
				"text": fmt.Sprintf("Step %d: looked at the output, now checking the next file in the module and running its tests.", i)}})
			if !wait() {
				interrupted()
				return
			}
		}
	}
	if overloaded() {
		e := map[string]any{"message": "Selected model is at capacity. Please try a different model.", "codexErrorInfo": "serverOverloaded", "additionalDetails": nil}
		st.mu.Lock()
		thread := st.thread
		st.mu.Unlock()
		notify("error", map[string]any{"error": e, "willRetry": false, "threadId": thread, "turnId": turnID})
		notify("turn/completed", map[string]any{"turn": map[string]any{"id": turnID, "status": "failed", "error": e}})
		return
	}
	for i := 0; i < writes; i++ {
		id := st.item()
		name := fmt.Sprintf("fake-%s-%d.txt", turnID, i)
		notify("item/started", map[string]any{"item": map[string]any{"id": id, "type": "fileChange", "changes": []any{map[string]any{"path": name, "kind": "add", "diff": ""}}, "status": "inProgress"}})
		st.mu.Lock()
		cwd := st.cwd
		st.mu.Unlock()
		os.WriteFile(filepath.Join(cwd, name), []byte(prompt+"\n"), 0o644)
		if !wait() {
			interrupted()
			return
		}
		notify("item/completed", map[string]any{"item": map[string]any{"id": id, "type": "fileChange", "status": "completed"}})
		if !wait() {
			interrupted()
			return
		}
	}
	if strings.Contains(prompt, "compact-now") {
		id := st.item()
		st.mu.Lock()
		thread := st.thread
		st.mu.Unlock()
		notify("item/started", map[string]any{"item": map[string]any{"id": id, "type": "contextCompaction"}})
		notify("item/completed", map[string]any{"item": map[string]any{"id": id, "type": "contextCompaction"}})
		notify("thread/compacted", map[string]any{"threadId": thread, "turnId": turnID})
	}
	msgID := st.item()
	for i := 0; i < deltas; i++ {
		notify("item/agentMessage/delta", map[string]any{"itemId": msgID, "delta": "tok "})
		if !wait() {
			interrupted()
			return
		}
	}
	final := "done: " + prompt
	notify("item/completed", map[string]any{"item": map[string]any{"id": msgID, "type": "agentMessage", "text": final}})
	st.request(turnID)
	notify("turn/completed", map[string]any{"turn": map[string]any{"id": turnID, "status": "completed"}})
}

// overloaded counts FAKE_CODEX_OVERLOADED down: whether this turn fails on
// a model at capacity.
func overloaded() bool {
	f := os.Getenv("FAKE_CODEX_OVERLOADED")
	if f == "" {
		return false
	}
	b, _ := os.ReadFile(f)
	n, _ := strconv.Atoi(strings.TrimSpace(string(b)))
	if n <= 0 {
		return false
	}
	os.WriteFile(f, []byte(strconv.Itoa(n-1)), 0o644)
	return true
}
