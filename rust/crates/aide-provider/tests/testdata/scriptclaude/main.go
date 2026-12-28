// Command scriptclaude is a stand-in Claude Code for the provider
// conformance suite: it speaks Claude Code's stream-json protocol as Aide
// starts it (initialize with a PreToolUse hook, tool calls through that
// hook, AskUserQuestion as a permission request, partial messages, echoed
// user messages) and runs each message it is sent as a script in the fake
// provider's language, the part of it the suite uses:
//
//	say <text>            an assistant message
//	draft <a>|<b>|...     partial-message deltas
//	write <path> <text>   a Write tool call
//	shell <command>       a Bash tool call, run with sh -c
//	tool-sleep <d>        a Bash tool call that sleeps d
//	sleep <d>             a pause
//	images                says the names of the images it was sent, found
//	                      by their bytes in the directories --add-dir names
//	ask <h>|<q>|<a>,<b>   AskUserQuestion, then says the answer
//
// A message that arrives while a turn runs is taken at the next tool call's
// end, as Claude Code takes one; one that arrives after the last runs as one
// more turn of its own. --version and auth status answer as a signed-in
// Claude Code.
package main

import (
	"bufio"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"
)

func main() {
	args := os.Args[1:]
	if !slices.Contains(args, "-p") {
		switch strings.Join(args, " ") {
		case "--version":
			fmt.Println("2.1.330 (Claude Code)")
		case "auth status":
			fmt.Println(`{"loggedIn":true,"authMethod":"claude.ai"}`)
		}
		return
	}
	s := &session{id: "script-session", responses: map[string]chan json.RawMessage{}, wake: make(chan struct{}, 1)}
	for i, a := range args {
		if i+1 < len(args) {
			switch a {
			case "--session-id", "--resume":
				s.id = args[i+1]
			case "--add-dir":
				s.dirs = append(s.dirs, args[i+1])
			}
		}
	}
	s.out = json.NewEncoder(os.Stdout)
	go s.read()
	for {
		m, ok := s.next()
		if !ok {
			return
		}
		s.turn(m)
	}
}

type message struct {
	text   string
	images [][]byte
}

type session struct {
	id   string
	dirs []string
	mu   sync.Mutex
	out  *json.Encoder
	// responses waits for Aide's control responses by request id.
	responses map[string]chan json.RawMessage
	queue     []message
	ended     bool
	wake      chan struct{}
	calls     int
}

func (s *session) emit(v any) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.out.Encode(v)
}

// read takes Aide's lines: control requests are answered at once, control
// responses go to who waits for them, messages are queued.
func (s *session) read() {
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(nil, 1<<26)
	for in.Scan() {
		var l struct {
			Type      string `json:"type"`
			RequestID string `json:"request_id"`
			Request   struct {
				Subtype string `json:"subtype"`
			} `json:"request"`
			Response struct {
				RequestID string          `json:"request_id"`
				Response  json.RawMessage `json:"response"`
			} `json:"response"`
			Message struct {
				Content json.RawMessage `json:"content"`
			} `json:"message"`
		}
		if json.Unmarshal(in.Bytes(), &l) != nil {
			continue
		}
		switch l.Type {
		case "control_request":
			s.emit(map[string]any{"type": "control_response", "response": map[string]any{"subtype": "success", "request_id": l.RequestID, "response": map[string]any{}}})
			if l.Request.Subtype == "initialize" {
				s.emit(map[string]any{"type": "system", "subtype": "init", "session_id": s.id, "model": "claude-script", "permissionMode": "bypassPermissions"})
			}
		case "control_response":
			s.mu.Lock()
			c := s.responses[l.Response.RequestID]
			delete(s.responses, l.Response.RequestID)
			s.mu.Unlock()
			if c != nil {
				c <- l.Response.Response
			}
		case "user":
			m := message{}
			var blocks []struct {
				Type   string `json:"type"`
				Text   string `json:"text"`
				Source struct {
					Data string `json:"data"`
				} `json:"source"`
			}
			if json.Unmarshal(l.Message.Content, &m.text) != nil && json.Unmarshal(l.Message.Content, &blocks) == nil {
				for _, b := range blocks {
					switch b.Type {
					case "text":
						m.text += b.Text
					case "image":
						d, _ := base64.StdEncoding.DecodeString(b.Source.Data)
						m.images = append(m.images, d)
					}
				}
			}
			s.mu.Lock()
			s.queue = append(s.queue, m)
			s.mu.Unlock()
			s.signal()
		}
	}
	s.mu.Lock()
	s.ended = true
	s.mu.Unlock()
	s.signal()
}

func (s *session) signal() {
	select {
	case s.wake <- struct{}{}:
	default:
	}
}

// next waits for the next message; false once Aide's input ended.
func (s *session) next() (message, bool) {
	for {
		if m, ok := s.take(); ok {
			return m, true
		}
		s.mu.Lock()
		ended := s.ended
		s.mu.Unlock()
		if ended {
			return message{}, false
		}
		<-s.wake
	}
}

func (s *session) take() (message, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.queue) == 0 {
		return message{}, false
	}
	m := s.queue[0]
	s.queue = s.queue[1:]
	return m, true
}

// replay echoes a message as Claude Code does when it takes it
// (--replay-user-messages).
func (s *session) replay(m message) {
	s.emit(map[string]any{"type": "user", "message": map[string]any{"role": "user", "content": m.text}, "isReplay": true, "session_id": s.id})
}

func (s *session) say(text string) {
	s.emit(map[string]any{"type": "assistant", "message": map[string]any{"role": "assistant", "content": []any{map[string]any{"type": "text", "text": text}}}, "parent_tool_use_id": nil, "session_id": s.id})
}

// ask sends a control request and waits for Aide's response.
func (s *session) ask(id string, req map[string]any) json.RawMessage {
	c := make(chan json.RawMessage, 1)
	s.mu.Lock()
	s.responses[id] = c
	s.mu.Unlock()
	s.emit(map[string]any{"type": "control_request", "request_id": id, "request": req})
	return <-c
}

// tool runs a tool call: the assistant's tool_use, Aide's hook, then run
// (when allowed) and its result.
func (s *session) tool(name string, input map[string]any, run func() (string, bool)) {
	s.calls++
	id := fmt.Sprintf("toolu_%02d", s.calls)
	s.emit(map[string]any{"type": "assistant", "message": map[string]any{"role": "assistant", "content": []any{map[string]any{"type": "tool_use", "id": id, "name": name, "input": input}}}, "parent_tool_use_id": nil, "session_id": s.id})
	resp := s.ask(fmt.Sprintf("hook-%d", s.calls), map[string]any{"subtype": "hook_callback", "callback_id": "gate", "tool_use_id": id,
		"input": map[string]any{"hook_event_name": "PreToolUse", "tool_name": name, "tool_input": input, "tool_use_id": id}})
	var hook struct {
		Out struct {
			Decision string `json:"permissionDecision"`
			Reason   string `json:"permissionDecisionReason"`
		} `json:"hookSpecificOutput"`
	}
	json.Unmarshal(resp, &hook)
	text, failed := "", false
	if hook.Out.Decision == "deny" {
		text, failed = "denied: "+hook.Out.Reason, true
	} else {
		text, failed = run()
	}
	s.emit(map[string]any{"type": "user", "message": map[string]any{"role": "user", "content": []any{map[string]any{"type": "tool_result", "tool_use_id": id, "content": text, "is_error": failed}}}, "parent_tool_use_id": nil, "session_id": s.id})
}

func (s *session) turn(m message) {
	s.replay(m)
	images := m.images
	cmds := strings.Split(m.text, "\n")
	last := ""
	for i := 0; i < len(cmds); i++ {
		cmd, arg, _ := strings.Cut(strings.TrimSpace(cmds[i]), " ")
		tool := true
		switch cmd {
		case "say":
			last = strings.ReplaceAll(arg, `\n`, "\n")
			s.say(last)
			tool = false
		case "draft":
			for _, piece := range strings.Split(arg, "|") {
				s.emit(map[string]any{"type": "stream_event", "event": map[string]any{"type": "content_block_delta", "index": 0, "delta": map[string]any{"type": "text_delta", "text": piece}}, "parent_tool_use_id": nil, "session_id": s.id})
				time.Sleep(30 * time.Millisecond)
			}
			tool = false
		case "sleep":
			d, _ := time.ParseDuration(arg)
			time.Sleep(d)
			tool = false
		case "write":
			path, text, _ := strings.Cut(arg, " ")
			if !filepath.IsAbs(path) {
				wd, _ := os.Getwd()
				path = filepath.Join(wd, path)
			}
			s.tool("Write", map[string]any{"file_path": path, "content": text + "\n"}, func() (string, bool) {
				if err := os.WriteFile(path, []byte(text+"\n"), 0o644); err != nil {
					return err.Error(), true
				}
				return "File created successfully at: " + path, false
			})
		case "shell":
			s.tool("Bash", map[string]any{"command": arg}, func() (string, bool) {
				out, err := exec.Command("sh", "-c", arg).CombinedOutput()
				return strings.TrimSpace(string(out)), err != nil
			})
		case "tool-sleep":
			d, _ := time.ParseDuration(arg)
			s.tool("Bash", map[string]any{"command": "sleep " + arg}, func() (string, bool) {
				time.Sleep(d)
				return "slept", false
			})
		case "images":
			last = "images: " + strings.Join(s.named(images), ",")
			s.say(last)
			tool = false
		case "ask":
			last = s.question(arg)
			s.say(last)
		default:
			tool = false
		}
		if !tool {
			continue
		}
		// Messages sent meanwhile are taken now, before what was left.
		for {
			n, ok := s.take()
			if !ok {
				break
			}
			s.replay(n)
			images = append(images, n.images...)
			cmds = slices.Insert(cmds, i+1, strings.Split(n.text, "\n")...)
		}
	}
	s.emit(map[string]any{"type": "result", "subtype": "success", "is_error": false, "result": last, "session_id": s.id,
		"usage": map[string]any{"input_tokens": 1, "output_tokens": 1}})
}

// question asks Aide with AskUserQuestion, as Claude Code does with Aide as
// its permission host: the hook first, then the permission request.
func (s *session) question(arg string) string {
	parts := append(strings.SplitN(arg, "|", 3), "", "")
	var options []any
	for _, o := range strings.Split(parts[2], ",") {
		if o != "" {
			options = append(options, map[string]any{"label": o, "description": ""})
		}
	}
	q := map[string]any{"question": parts[1], "header": parts[0], "multiSelect": false, "options": options}
	input := map[string]any{"questions": []any{q}}
	var answer string
	s.tool("AskUserQuestion", input, func() (string, bool) {
		resp := s.ask(fmt.Sprintf("perm-%d", s.calls), map[string]any{"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input, "tool_use_id": fmt.Sprintf("toolu_%02d", s.calls)})
		var r struct {
			Behavior string `json:"behavior"`
			Message  string `json:"message"`
			Updated  struct {
				Answers map[string]string `json:"answers"`
			} `json:"updatedInput"`
		}
		json.Unmarshal(resp, &r)
		if r.Behavior != "allow" {
			answer = "declined: " + r.Message
			return r.Message, true
		}
		answer = "answer: " + r.Updated.Answers[parts[1]]
		return answer, false
	})
	return answer
}

// named finds each image among the files of the --add-dir directories.
func (s *session) named(images [][]byte) []string {
	var names []string
	for _, img := range images {
		name := "?"
		for _, d := range s.dirs {
			es, _ := os.ReadDir(d)
			for _, e := range es {
				if b, err := os.ReadFile(filepath.Join(d, e.Name())); err == nil && bytes.Equal(b, img) {
					name = e.Name()
				}
			}
		}
		names = append(names, name)
	}
	return names
}
