// Command scriptcodex is a stand-in Codex for the provider conformance
// suite: it speaks `codex app-server`'s JSON-RPC as Aide starts it
// (initialize, thread/start or thread/resume, turn/start, turn/steer,
// item/tool/requestUserInput) and runs each message it is sent as a script
// in the fake provider's language, the part of it the suite uses:
//
//	say <text>            an agent message
//	draft <a>|<b>|...     agent message deltas
//	write <path> <text>   a fileChange item that writes the file
//	shell <command>       a commandExecution item, run with sh -c
//	tool-sleep <d>        a commandExecution item that sleeps d
//	sleep <d>             a pause
//	images                says the names of the local images it was sent
//	ask <h>|<q>|<a>,<b>   requestUserInput, then says the answer
//
// A message steered into a running turn (turn/steer) runs in that turn,
// after what the turn has left; one steered once the turn ended is
// refused, as Codex refuses it. --version and login status answer as a
// signed-in Codex.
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
	"time"
)

func main() {
	switch strings.Join(os.Args[1:], " ") {
	case "--version":
		fmt.Println("codex-cli 0.178.0")
		return
	case "login status":
		fmt.Println("Logged in using ChatGPT")
		return
	case "app-server":
	default:
		os.Exit(2)
	}
	s := &server{answers: map[string]chan json.RawMessage{}}
	sc := bufio.NewScanner(os.Stdin)
	sc.Buffer(make([]byte, 64<<10), 32<<20)
	for sc.Scan() {
		s.handle(append([]byte(nil), sc.Bytes()...))
	}
}

type msg struct {
	ID     json.RawMessage `json:"id,omitempty"`
	Method string          `json:"method,omitempty"`
	Params json.RawMessage `json:"params,omitempty"`
	Result json.RawMessage `json:"result,omitempty"`
}

type input struct {
	Type string `json:"type"`
	Text string `json:"text"`
	Path string `json:"path"`
}

type server struct {
	outMu sync.Mutex

	mu      sync.Mutex
	cwd     string
	thread  string
	turns   int
	items   int
	turn    string   // the running turn, "" between turns
	lines   []string // what the running turn has left to run
	images  []string // the images of the running turn's messages
	answers map[string]chan json.RawMessage
	asks    int
}

func (s *server) send(v any) {
	b, _ := json.Marshal(v)
	s.outMu.Lock()
	os.Stdout.Write(append(b, '\n'))
	s.outMu.Unlock()
}

func (s *server) reply(id json.RawMessage, result any) {
	s.send(map[string]any{"id": id, "result": result})
}

func (s *server) fail(id json.RawMessage, message string) {
	s.send(map[string]any{"id": id, "error": map[string]any{"code": -32600, "message": message}})
}

func (s *server) notify(method string, params any) {
	s.send(map[string]any{"method": method, "params": params})
}

func (s *server) item() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.items++
	return fmt.Sprintf("item_%d", s.items)
}

func (s *server) handle(b []byte) {
	var m msg
	if json.Unmarshal(b, &m) != nil {
		return
	}
	if m.Method == "" && len(m.ID) > 0 { // an answer to a request of ours
		s.mu.Lock()
		ch := s.answers[string(m.ID)]
		delete(s.answers, string(m.ID))
		s.mu.Unlock()
		if ch != nil {
			ch <- m.Result
		}
		return
	}
	var p struct {
		Cwd            string  `json:"cwd"`
		ThreadID       string  `json:"threadId"`
		ExpectedTurnID string  `json:"expectedTurnId"`
		Input          []input `json:"input"`
	}
	json.Unmarshal(m.Params, &p)
	switch m.Method {
	case "initialize":
		s.reply(m.ID, map[string]any{"userAgent": "scriptcodex/1.0"})
	case "initialized":
	case "thread/start", "thread/resume":
		s.mu.Lock()
		s.cwd, s.thread = p.Cwd, p.ThreadID
		if s.thread == "" {
			s.thread = fmt.Sprintf("thr_%d_%d", os.Getpid(), time.Now().UnixNano())
		}
		thread := s.thread
		s.mu.Unlock()
		s.reply(m.ID, map[string]any{"thread": map[string]any{"id": thread}, "model": "gpt-script", "reasoningEffort": "low"})
	case "thread/unarchive":
		s.fail(m.ID, "no archived rollout found for thread id "+p.ThreadID)
	case "turn/start":
		s.mu.Lock()
		s.turns++
		turn := fmt.Sprintf("turn_%d", s.turns)
		s.turn = turn
		s.take(p.Input)
		s.mu.Unlock()
		s.reply(m.ID, map[string]any{"turn": map[string]any{"id": turn}})
		go s.run(turn)
	case "turn/steer":
		s.mu.Lock()
		ok := s.turn != "" && s.turn == p.ExpectedTurnID
		if ok {
			s.take(p.Input)
		}
		turn := s.turn
		s.mu.Unlock()
		if !ok {
			s.fail(m.ID, "no active turn to steer")
			return
		}
		s.reply(m.ID, map[string]any{"turnId": turn})
	default:
		if len(m.ID) > 0 {
			s.reply(m.ID, map[string]any{})
		}
	}
}

// take adds a message's script to the running turn (s.mu held).
func (s *server) take(in []input) {
	for _, x := range in {
		switch x.Type {
		case "text":
			for _, l := range strings.Split(x.Text, "\n") {
				if strings.TrimSpace(l) != "" {
					s.lines = append(s.lines, l)
				}
			}
		case "localImage":
			s.images = append(s.images, x.Path)
		}
	}
}

// next is the turn's next line; none left, the turn ends then and there,
// so a message steered after it is refused.
func (s *server) next() (string, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.lines) == 0 {
		s.turn, s.images = "", nil
		return "", false
	}
	l := s.lines[0]
	s.lines = s.lines[1:]
	return l, true
}

func (s *server) run(turn string) {
	s.notify("turn/started", map[string]any{"turn": map[string]any{"id": turn}})
	for {
		l, ok := s.next()
		if !ok {
			break
		}
		cmd, arg, _ := strings.Cut(l, " ")
		switch cmd {
		case "say":
			s.say(arg)
		case "draft":
			id := s.item()
			for _, d := range strings.Split(arg, "|") {
				s.notify("item/agentMessage/delta", map[string]any{"itemId": id, "delta": d})
				time.Sleep(10 * time.Millisecond)
			}
		case "write":
			path, text, _ := strings.Cut(arg, " ")
			id := s.item()
			changes := []any{map[string]any{"path": path, "kind": map[string]any{"type": "add"}, "diff": ""}}
			s.notify("item/started", map[string]any{"item": map[string]any{"id": id, "type": "fileChange", "changes": changes, "status": "inProgress"}})
			status := "completed"
			s.mu.Lock()
			cwd := s.cwd
			s.mu.Unlock()
			if !filepath.IsAbs(path) {
				path = filepath.Join(cwd, path)
			}
			if os.WriteFile(path, []byte(text+"\n"), 0o644) != nil {
				status = "failed"
			}
			s.notify("item/completed", map[string]any{"item": map[string]any{"id": id, "type": "fileChange", "changes": changes, "status": status}})
		case "shell", "tool-sleep":
			command := arg
			if cmd == "tool-sleep" {
				d, _ := time.ParseDuration(arg)
				command = fmt.Sprintf("sleep %g", d.Seconds())
			}
			id := s.item()
			s.notify("item/started", map[string]any{"item": map[string]any{"id": id, "type": "commandExecution", "command": command, "status": "inProgress"}})
			c := exec.Command("sh", "-c", command)
			s.mu.Lock()
			c.Dir = s.cwd
			s.mu.Unlock()
			out, err := c.CombinedOutput()
			code, status := 0, "completed"
			if err != nil {
				code, status = 1, "failed"
			}
			s.notify("item/completed", map[string]any{"item": map[string]any{"id": id, "type": "commandExecution", "command": command,
				"status": status, "exitCode": code, "aggregatedOutput": string(out)}})
		case "sleep":
			d, _ := time.ParseDuration(arg)
			time.Sleep(d)
		case "images":
			s.mu.Lock()
			var names []string
			for _, p := range s.images {
				names = append(names, filepath.Base(p))
			}
			s.mu.Unlock()
			s.say("images: " + strings.Join(names, ", "))
		case "ask":
			s.say("answer: " + s.ask(turn, arg))
		default:
			s.say("unknown: " + l)
		}
	}
	s.notify("turn/completed", map[string]any{"turn": map[string]any{"id": turn, "status": "completed"}})
}

func (s *server) say(text string) {
	s.notify("item/completed", map[string]any{"item": map[string]any{"id": s.item(), "type": "agentMessage", "text": text}})
}

// ask asks with requestUserInput and waits for the answer.
func (s *server) ask(turn, arg string) string {
	parts := strings.SplitN(arg, "|", 3)
	for len(parts) < 3 {
		parts = append(parts, "")
	}
	var options []any
	for _, o := range strings.Split(parts[2], ",") {
		if o != "" {
			options = append(options, map[string]any{"label": o, "description": ""})
		}
	}
	ch := make(chan json.RawMessage, 1)
	s.mu.Lock()
	s.asks++
	id := fmt.Sprintf("%d", 1000+s.asks)
	s.answers[id] = ch
	thread := s.thread
	s.mu.Unlock()
	s.send(map[string]any{"id": json.RawMessage(id), "method": "item/tool/requestUserInput", "params": map[string]any{
		"threadId": thread, "turnId": turn, "itemId": "ask_" + id,
		"questions": []any{map[string]any{"id": "q1", "header": parts[0], "question": parts[1], "isOther": false, "isSecret": false, "options": options}},
	}})
	var r struct {
		Answers map[string]struct {
			Answers []string `json:"answers"`
		} `json:"answers"`
	}
	json.Unmarshal(<-ch, &r)
	return strings.Join(r.Answers["q1"].Answers, ", ")
}
