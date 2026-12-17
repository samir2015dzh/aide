// Command fakeclaude is a stand-in Claude Code for end-to-end tests of
// signing it in from Aide (工单 #118), on every platform. Its state is in
// FAKE_CLAUDE_DIR: signed in while signed-in is there; in CLAUDE_CONFIG_DIR
// instead when that is set, as Claude Code keeps an account's sign-in in
// its folder (工单 #191). Its `auth login`
// prints the address to open, as Claude Code does when no browser opens,
// reads the code the page would show from its input, and signs in only with
// "good-code"; any other fails, "OAuth error: Invalid code". Anything else
// it is asked (its models, its usage) it answers with nothing.
//
// Started for a session (-p, stream-json), it runs one as Claude Code does
// as far as its permission mode goes (工单 #200): it writes its arguments to
// FAKE_CLAUDE_DIR/args, runs in the mode --permission-mode names (bypass
// with --dangerously-skip-permissions), says it in its init line, answers
// each message "mode: <mode>", and takes a set_permission_mode, saying the
// new mode in a status line; a message holding "compact-now" is answered
// after a compact_boundary line, as Claude Code compacts its context
// (工单 #292). FAKE_CLAUDE_NO_MODE names a mode it does not
// have (as auto, where the account or model has none): asked for it, it
// runs in manual ("default") instead, as Claude Code does.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
)

// URL is the address its sign-in prints (a placeholder host).
const URL = "https://sign-in.example/oauth/authorize?code=true&client_id=aide-e2e&state=batchk"

func main() {
	dir := os.Getenv("FAKE_CLAUDE_DIR")
	if d := os.Getenv("CLAUDE_CONFIG_DIR"); d != "" {
		dir = d
	}
	signed := filepath.Join(dir, "signed-in")
	if slices.Contains(os.Args[1:], "-p") {
		session(os.Getenv("FAKE_CLAUDE_DIR"), os.Args[1:])
		return
	}
	switch strings.Join(os.Args[1:], " ") {
	case "--version":
		fmt.Println("2.1.330 (Claude Code)")
	case "auth status":
		_, err := os.Stat(signed)
		fmt.Printf("{\"loggedIn\":%v}\n", err == nil)
	case "auth login":
		fmt.Print("Browser didn't open? Use the url below to sign in\n\n" + URL + "\n\nPaste code here if prompted > ")
		code, _ := bufio.NewReader(os.Stdin).ReadString('\n')
		if strings.TrimSpace(code) != "good-code" {
			fmt.Fprintln(os.Stderr, "OAuth error: Invalid code")
			os.Exit(1)
		}
		if err := os.WriteFile(signed, nil, 0o600); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		fmt.Println("Login successful.")
	}
}

// session runs a stream-json session with args (工单 #200).
func session(dir string, args []string) {
	os.WriteFile(filepath.Join(dir, "args"), []byte(strings.Join(args, " ")+"\n"), 0o600)
	mode, id := "default", "fake-session"
	for i, a := range args {
		switch {
		case a == "--dangerously-skip-permissions":
			mode = "bypassPermissions"
		case a == "--permission-mode" && i+1 < len(args):
			mode = args[i+1]
		case (a == "--session-id" || a == "--resume") && i+1 < len(args):
			id = args[i+1]
		}
	}
	take := func(m string) string {
		if m == "manual" || m == os.Getenv("FAKE_CLAUDE_NO_MODE") {
			return "default"
		}
		return m
	}
	mode = take(mode)
	out := json.NewEncoder(os.Stdout)
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(nil, 1<<24)
	inited := false
	for in.Scan() {
		var l struct {
			Type    string `json:"type"`
			Request struct {
				Subtype string `json:"subtype"`
				Mode    string `json:"mode"`
			} `json:"request"`
		}
		if json.Unmarshal(in.Bytes(), &l) != nil {
			continue
		}
		switch {
		case l.Type == "control_request" && l.Request.Subtype == "initialize" && !inited:
			inited = true
			out.Encode(map[string]any{"type": "system", "subtype": "init", "session_id": id, "model": "claude-fake", "permissionMode": mode})
		case l.Type == "control_request" && l.Request.Subtype == "set_permission_mode":
			mode = take(l.Request.Mode)
			out.Encode(map[string]any{"type": "system", "subtype": "status", "status": nil, "permissionMode": mode, "session_id": id})
		case l.Type == "user":
			text := "mode: " + mode
			out.Encode(map[string]any{"type": "user", "message": map[string]any{"role": "user", "content": "x"}, "isReplay": true})
			if strings.Contains(in.Text(), "compact-now") {
				out.Encode(map[string]any{"type": "system", "subtype": "compact_boundary", "session_id": id, "compact_metadata": map[string]any{"trigger": "auto", "pre_tokens": 180000}})
			}
			out.Encode(map[string]any{"type": "assistant", "message": map[string]any{"content": []any{map[string]any{"type": "text", "text": text}}}})
			out.Encode(map[string]any{"type": "result", "subtype": "success", "result": text, "usage": map[string]any{"input_tokens": 1, "output_tokens": 1}})
		}
	}
}
