// Command scriptpi is a stand-in pi, oh-my-pi and ZCode for the provider
// conformance suite: it speaks the protocol each is started with and runs
// each prompt it is sent as a script in the fake provider's language, the
// part of it these agents can take:
//
//	say <text>            a reply (after drafts: the reply they made)
//	draft <a>|<b>|...     reply deltas
//	write <path> <text>   a tool call that writes a file
//	shell <command>       a tool call that runs sh -c
//	tool-sleep <d>        a tool call that sleeps d
//	sleep <d>             a pause
//	args                  says the arguments it was started with
//	fail <text>           the turn fails with text
//
// Started as `scriptpi --mode rpc` it is pi (JSONL commands and events),
// as `--mode rpc-ui` oh-my-pi (the same, opened with a v2 ready line), and
// as `app-server --stdio` ZCode (JSON-RPC 2.0, threads and turns). An
// interrupt ends the running turn at its next step. --version and
// --list-models answer as pi's do.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

var (
	outMu sync.Mutex
	args  = os.Args[1:]
)

func emit(v any) {
	b, _ := json.Marshal(v)
	outMu.Lock()
	defer outMu.Unlock()
	os.Stdout.Write(append(b, '\n'))
}

func main() {
	switch {
	case len(args) > 0 && args[0] == "--version":
		fmt.Println("scriptpi 1.0.0")
	case len(args) > 0 && args[0] == "--list-models":
		fmt.Println("Available models:")
		fmt.Println("script/one  Script One")
		fmt.Println("script/two")
	case len(args) > 0 && args[0] == "app-server":
		zcode()
	case len(args) > 1 && args[0] == "--mode":
		pi(args[1] == "rpc-ui")
	default:
		fmt.Fprintln(os.Stderr, "scriptpi: unknown arguments", args)
		os.Exit(2)
	}
}

// An agent's side of a turn: how it reports what the script does.
type reporter interface {
	delta(text string)
	reply(text string)
	toolStart(id, name string, input map[string]any)
	toolEnd(id, name, result string, failed bool)
	fail(text string)
	end()
}

// run runs a script, unless stopped first.
func run(script string, r reporter, stopped *atomic.Bool) {
	drafted := ""
	calls := 0
	tool := func(name string, input map[string]any, do func() (string, bool)) {
		calls++
		id := fmt.Sprintf("call_%d", calls)
		r.toolStart(id, name, input)
		out, failed := do()
		r.toolEnd(id, name, out, failed)
	}
	for _, line := range strings.Split(script, "\n") {
		if stopped.Load() {
			break
		}
		cmd, arg, _ := strings.Cut(strings.TrimSpace(line), " ")
		switch cmd {
		case "say":
			text := strings.ReplaceAll(arg, `\n`, "\n")
			if drafted == "" {
				r.delta(text)
			}
			r.reply(text)
			drafted = ""
		case "draft":
			for _, piece := range strings.Split(arg, "|") {
				r.delta(piece)
				drafted += piece
				time.Sleep(30 * time.Millisecond)
			}
		case "sleep":
			d, _ := time.ParseDuration(arg)
			time.Sleep(d)
		case "write":
			path, text, _ := strings.Cut(arg, " ")
			if !filepath.IsAbs(path) {
				wd, _ := os.Getwd()
				path = filepath.Join(wd, path)
			}
			tool("write", map[string]any{"path": path, "content": text + "\n"}, func() (string, bool) {
				if err := os.WriteFile(path, []byte(text+"\n"), 0o644); err != nil {
					return err.Error(), true
				}
				return "wrote " + path, false
			})
		case "shell":
			tool("bash", map[string]any{"command": arg}, func() (string, bool) {
				out, err := exec.Command("sh", "-c", arg).CombinedOutput()
				return strings.TrimSpace(string(out)), err != nil
			})
		case "tool-sleep":
			d, _ := time.ParseDuration(arg)
			tool("bash", map[string]any{"command": "sleep " + arg}, func() (string, bool) {
				time.Sleep(d)
				return "slept", false
			})
		case "args":
			text := strings.Join(args, " ")
			r.delta(text)
			r.reply(text)
		case "fail":
			r.fail(arg)
			return
		}
	}
	r.end()
}

// pi's side: prompt and abort commands; message_update, tool_execution,
// turn_end (a model call) and agent_end (the prompt) events.
type piTurn struct{}

func (piTurn) delta(text string) {
	emit(map[string]any{"type": "message_update", "assistantMessageEvent": map[string]any{"type": "text_delta", "delta": text}})
}
func (piTurn) reply(string) { emit(map[string]any{"type": "turn_end"}) }
func (piTurn) toolStart(id, name string, input map[string]any) {
	emit(map[string]any{"type": "tool_execution_start", "toolCallId": id, "toolName": name, "args": input})
}
func (piTurn) toolEnd(id, name, result string, failed bool) {
	emit(map[string]any{"type": "tool_execution_end", "toolCallId": id, "toolName": name, "result": result, "isError": failed})
	emit(map[string]any{"type": "turn_end"})
}
func (piTurn) fail(text string) { emit(map[string]any{"type": "error", "error": text}) }
func (piTurn) end()             { emit(map[string]any{"type": "agent_end"}) }

func pi(ui bool) {
	session := ""
	for i, a := range args {
		if a == "--session" && i+1 < len(args) {
			session = args[i+1]
		}
	}
	if ui {
		emit(map[string]any{"type": "ready", "protocolVersion": 2})
	}
	var stopped atomic.Bool
	var turns sync.WaitGroup
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 1<<24)
	for in.Scan() {
		var c struct {
			ID      string `json:"id"`
			Type    string `json:"type"`
			Message string `json:"message"`
		}
		if json.Unmarshal(in.Bytes(), &c) != nil {
			continue
		}
		switch c.Type {
		case "negotiate_protocol", "abort":
			if c.Type == "abort" {
				stopped.Store(true)
			}
			emit(map[string]any{"type": "response", "id": c.ID, "command": c.Type, "success": true})
		case "prompt":
			if session != "" {
				f, err := os.OpenFile(session, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
				if err == nil {
					fmt.Fprintf(f, "%q\n", c.Message)
					f.Close()
				}
			}
			emit(map[string]any{"type": "response", "id": c.ID, "command": "prompt", "success": true})
			stopped.Store(false)
			turns.Add(1)
			go func() {
				defer turns.Done()
				emit(map[string]any{"type": "agent_start"})
				run(c.Message, piTurn{}, &stopped)
			}()
		}
	}
	turns.Wait()
}

// ZCode's side: JSON-RPC requests initialize, thread/start,
// thread/resume, turn/start and turn/interrupt; item and turn
// notifications.
type zcodeTurn struct{ id string }

func notify(method string, params any) {
	emit(map[string]any{"jsonrpc": "2.0", "method": method, "params": params})
}

func (zcodeTurn) delta(text string) { notify("item/agentMessage/delta", map[string]any{"delta": text}) }
func (zcodeTurn) reply(text string) {
	notify("item/completed", map[string]any{"item": map[string]any{"type": "agentMessage", "text": text}})
}
func (zcodeTurn) toolStart(id, name string, input map[string]any) {
	notify("item/started", map[string]any{"item": map[string]any{"type": "commandExecution", "id": id, "command": input}})
}
func (zcodeTurn) toolEnd(id, name, result string, failed bool) {
	status := "completed"
	if failed {
		status = "failed"
	}
	notify("item/completed", map[string]any{"item": map[string]any{"type": "commandExecution", "id": id, "status": status, "aggregatedOutput": result}})
}
func (t zcodeTurn) fail(text string) {
	notify("turn/completed", map[string]any{"turn": map[string]any{"id": t.id, "status": "failed", "error": map[string]any{"message": text}}})
}
func (t zcodeTurn) end() {
	notify("turn/completed", map[string]any{"turn": map[string]any{"id": t.id, "status": "completed"}})
}

func zcode() {
	var stopped atomic.Bool
	var turns sync.WaitGroup
	threads, turnN := 0, 0
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 1<<24)
	for in.Scan() {
		var req struct {
			ID     json.RawMessage `json:"id"`
			Method string          `json:"method"`
			Params struct {
				ThreadID string `json:"threadId"`
				Input    []struct {
					Text string `json:"text"`
				} `json:"input"`
			} `json:"params"`
		}
		if json.Unmarshal(in.Bytes(), &req) != nil || req.Method == "" {
			continue
		}
		result := func(v any) { emit(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": v}) }
		switch req.Method {
		case "initialize":
			result(map[string]any{"capabilities": map[string]any{}})
		case "thread/start":
			threads++
			result(map[string]any{"thread": map[string]any{"id": fmt.Sprintf("zth-%d-%d", os.Getpid(), threads)}})
		case "thread/resume":
			if !strings.HasPrefix(req.Params.ThreadID, "zth-") {
				emit(map[string]any{"jsonrpc": "2.0", "id": req.ID, "error": map[string]any{"code": -32600, "message": "thread not found: " + req.Params.ThreadID}})
				continue
			}
			result(map[string]any{"thread": map[string]any{"id": req.Params.ThreadID}})
		case "turn/interrupt":
			stopped.Store(true)
			result(map[string]any{})
		case "turn/start":
			turnN++
			t := zcodeTurn{id: fmt.Sprintf("zt-%d", turnN)}
			result(map[string]any{"turn": map[string]any{"id": t.id}})
			var text []string
			for _, i := range req.Params.Input {
				text = append(text, i.Text)
			}
			stopped.Store(false)
			turns.Add(1)
			go func() {
				defer turns.Done()
				run(strings.Join(text, "\n"), t, &stopped)
			}()
		default:
			emit(map[string]any{"jsonrpc": "2.0", "id": req.ID, "error": map[string]any{"code": -32601, "message": "method not found: " + req.Method}})
		}
	}
	turns.Wait()
}
