// Command fakeacp is a scripted coding agent that speaks the Agent Client
// Protocol on stdio, for tests of the ACP adapter. Each prompt line is a
// command:
//
//	say <text>          agent message (streamed in chunks); \n in text is a newline
//	stream <text>       agent message written slowly: a few characters every
//	                    50 ms, as a reply grows (\n as in say)
//	write <path> <text> edit tool call, asks permission, then writes the file
//	patch <kind> <op> ;; <op> …
//	                    one tool call "apply_patch" of that kind (edit,
//	                    other, …), asks permission, then applies the ops in
//	                    the session's cwd, as a patch tool's file sections:
//	                    add <path> <text> (a new file), update <path> <text>
//	                    (an existing file's new content), delete <path>,
//	                    move <from> <to>
//	shell <command>     execute tool call, asks permission, then runs it
//	read <path>         read tool call without a permission request
//	unasked <command>   execute tool call reported running and completed
//	                    without a permission request (nothing is run); a
//	                    session/cancel within 5s ends the turn as cancelled
//	sleep <duration>    pause (session/cancel ends the turn as cancelled)
//	tool-sleep <dur>    execute tool call "sleep <dur>" that pauses in this
//	                    process, no program run (a long command on any OS);
//	                    session/cancel ends it and the turn as cancelled
//	history             agent message "history: <n> turns"
//	config              agent message "config: <model> <effort> <mode>"
//	                    (what the session runs with)
//	crash               exit in the middle of the turn
//	fail <text>         answer the prompt with a JSON-RPC error
//	fail-code <n> <t>   same, with error code n
//	quota <d> <text>    answer the prompt with ACP's -32003 (Quota exceeded)
//	                    whose data says the plan's 5-hour meter resets in
//	                    duration d ("-": no reset time), as claude-agent-acp
//	                    and codex-acp do
//	images              agent message "images: <media types>" (the image
//	                    blocks of the prompt)
//	files               agent message "files: <block>; …", each non-text
//	                    block of the prompt: "image|audio <type> <sha>" or
//	                    "link <name> <type> <sha>" (of the linked file it
//	                    read; sha: the first 12 hex digits of its SHA-256)
//	env <name>          agent message "env: <name>=<value>" (its environment)
//	Reply …             agent message "ready" (machine.TestAgent's prompt)
//	cwd                 agent message "cwd: <session cwd> <process folder>"
//	compact             compact the context as DeepSeek Harness does, saying
//	                    nothing of it over ACP: a usage_update, the compaction
//	                    in the session's log under $DSH_HOME (when set), then
//	                    a usage_update with less of the context used (工单 #292)
//	args                agent message "args: <its arguments>" (space-separated)
//	ask <title>|<a,b>   elicitation/create (a form: a choice of a or b, and
//	                    a note), then agent message "answer: <choice>
//	                    <note>" or "declined: <action>"; "no elicitation"
//	                    when the client does not take forms
//
// and, as Antigravity's background tasks go (task <name> is "conv/<name>",
// its log $FAKE_ACP_STATE/brain/.system_generated/tasks/<name>.log):
//
//	bg <name> <command> run_command that asks permission, then goes on in
//	                    the background: completed at once, with Antigravity's
//	                    "Tool is running as a background task" text
//	log <name> <text>   a line added to the task's log
//	done <name> <n> <t> the task ends: <t> added to its log, and a message
//	                    in .system_generated/messages that it finished
//	                    ("Command exited with code <n>.")
//	still <name>        a message that the task is still running
//	kill <name>         manage_task call that kills the task
//	wake <gate> <a ;; b> once the file <gate> is in $FAKE_ACP_STATE, after
//	                    the turn: the agent goes on by itself (no prompt)
//	                    with the commands a, b, …
//
// Sessions are kept under $FAKE_ACP_STATE (default $TMPDIR/fakeacp) so a
// new process can load them. Environment:
//
//	FAKE_ACP_RESUME=load|resume|none  how sessions resume (default load)
//	FAKE_ACP_AUTH=<id>                require `authenticate` with this method
//	FAKE_ACP_AUTH_HOME=1              with FAKE_ACP_AUTH, keep the sign-in
//	                                  as Antigravity's server does: in
//	                                  $GEMINI_HOME/antigravity-acp/
//	                                  settings.json, written by
//	                                  `authenticate`, signed in at start
//	                                  while it names a method
//	FAKE_ACP_LOGOUT=1                 advertise ACP's logout (agentCapabilities.
//	                                  auth.logout) and take it: signed out, and
//	                                  with FAKE_ACP_AUTH_HOME its method
//	                                  emptied, as Antigravity's server does
//	                                  (工单 #238)
//	FAKE_ACP_MODELS=a,b               models session/set_model accepts
//	FAKE_ACP_CONFIG=1                 offer the models as a "model" config
//	                                  option (session/set_config_option),
//	                                  in a group, the first one current,
//	                                  and drop session/set_model
//	FAKE_ACP_EFFORTS=m=a|b;n=c        with FAKE_ACP_CONFIG, a "thought_level"
//	                                  option: the reasoning efforts of the
//	                                  current model, and "" (its default)
//	FAKE_ACP_MODES=a,b                session modes, the first one current:
//	                                  a "mode" config option with
//	                                  FAKE_ACP_CONFIG, else the older
//	                                  modes (session/set_mode)
//	FAKE_ACP_MODE_TOOL=1              report a tool call in progress before
//	                                  answering session/set_mode, as an
//	                                  agent in a turn may (工单 #239 P-02)
//	FAKE_ACP_ALLOW_ALWAYS_ONLY=1      offer only allow_always/reject_once
//	FAKE_ACP_IMAGES=1                 take image prompt blocks
//	FAKE_ACP_AUDIO=1                  take audio prompt blocks
//	FAKE_ACP_CLOSE=1                  take session/close: it ends the turn
//	                                  in progress (cancelled) and writes
//	                                  "<session id>" to closed.log in
//	                                  $FAKE_ACP_STATE
//	FAKE_ACP_OPTIONS=1                advertise session/options (never creates a session)
//	FAKE_ACP_OPTIONS_ERROR=<code>     fail session/options; "wait" waits for cancellation
//	FAKE_ACP_CONFIG_FILE=<path>       configOptions JSON used by new/options
//	FAKE_ACP_PROVIDERS=<json>         with FAKE_ACP_CONFIG, models as DSH
//	                                  offers them by provider: a list of
//	                                  model options, each {"id", "groups":
//	                                  [{"name", "models": [{"value",
//	                                  "name"}]}]}; the first model current
//	FAKE_ACP_LOG=<path>               append method names only, for no-prompt assertions
//	FAKE_ACP_PROTOCOL=<n>             the ACP protocol version it answers (default 1)
//	FAKE_ACP_CLI_VERSION=<v>          the version --version prints (default 1.2.3)
//	FAKE_ACP_NO_VERSION_FLAG=1        no --version flag: it ends at once on it, as a
//	                                  gflags server does on a flag it does not know
//	                                  (Antigravity's, 工单 #175)
//	FAKE_ACP_START=<path>             how it starts, read at each start from
//	                                  the file (none: at once): "sleep <d>"
//	                                  before it reads stdin (a slow cold
//	                                  start, 工单 #201), "fail <text>" prints
//	                                  <text> and ends with status 1 before
//	                                  answering (a server that cannot run)
//	FAKE_ACP_PRESETS=<default>        DSH's permission presets (read-only,
//	                                  workspace-write, danger-full-access;
//	                                  <default> is "" or one of them): its
//	                                  --dump-config prints them, a new
//	                                  session takes the defaultPreset of a
//	                                  --patch overlay, else <default>, else
//	                                  workspace-write, as its mode (kept
//	                                  when resumed; not an ACP mode), and
//	                                  write fails in a read-only session
//	FAKE_ACP_PRESET_REQUIRED=1        with FAKE_ACP_PRESETS, a new session
//	                                  in a process whose --patch overlays
//	                                  name no preset (a model probe's
//	                                  aside) ends it with status 1, as DSH
//	                                  did in the field (工单 #280)
package main

import (
	"bufio"
	"cmp"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/klauspost/compress/zstd"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"go.yaml.in/yaml/v3"
)

type mcpServerSpec struct {
	Name    string   `json:"name"`
	Command string   `json:"command"`
	Args    []string `json:"args"`
	Env     []struct {
		Name  string `json:"name"`
		Value string `json:"value"`
	} `json:"env"`
}

type msg struct {
	ID     json.RawMessage `json:"id,omitempty"`
	Method string          `json:"method,omitempty"`
	Params json.RawMessage `json:"params,omitempty"`
	Result json.RawMessage `json:"result,omitempty"`
	Error  json.RawMessage `json:"error,omitempty"`
}

var (
	outMu      sync.Mutex
	out        = bufio.NewWriter(os.Stdout)
	stateDir   = os.Getenv("FAKE_ACP_STATE")
	resume     = os.Getenv("FAKE_ACP_RESUME")
	authID     = os.Getenv("FAKE_ACP_AUTH")
	authed     = false
	mode       string
	nextID     = 1000
	waiting    = map[string]chan msg{}
	waitMu     sync.Mutex
	cancelled  = make(chan struct{}, 1)
	cwd        string
	mcpServers []mcpServerSpec
)

func send(v any) {
	b, _ := json.Marshal(v)
	outMu.Lock()
	out.Write(append(b, '\n'))
	out.Flush()
	outMu.Unlock()
}

func reply(id json.RawMessage, result any) {
	send(map[string]any{"jsonrpc": "2.0", "id": id, "result": result})
}

func replyErr(id json.RawMessage, code int, text string) {
	send(map[string]any{"jsonrpc": "2.0", "id": id, "error": map[string]any{"code": code, "message": text}})
}

func replyErrData(id json.RawMessage, code int, text string, data any) {
	send(map[string]any{"jsonrpc": "2.0", "id": id, "error": map[string]any{"code": code, "message": text, "data": data}})
}

func update(sid string, u map[string]any) {
	send(map[string]any{"jsonrpc": "2.0", "method": "session/update", "params": map[string]any{"sessionId": sid, "update": u}})
}

// ask sends a request to the client and waits for its response.
func ask(method string, params any) msg {
	waitMu.Lock()
	nextID++
	n := nextID
	ch := make(chan msg, 1)
	waiting[fmt.Sprint(n)] = ch
	waitMu.Unlock()
	send(map[string]any{"jsonrpc": "2.0", "id": n, "method": method, "params": params})
	return <-ch
}

type history struct {
	Turns  []string `json:"turns"`
	Preset string   `json:"preset,omitempty"`
}

// dshCompaction appends a compaction to session sid's log in a DSH home,
// as DSH 0.2.2 keeps it (dshnative): a zstd frame of JSON lines, after a
// first frame holding the session's header.
func dshCompaction(home, sid, cwd string) {
	key := strings.TrimLeft(strings.NewReplacer("/", "-", `\`, "-", ":", "-").Replace(cwd), "-")
	dir := filepath.Join(home, "sessions", "--"+key+"--", sid)
	path := filepath.Join(dir, "session.v4.jsonl.zstd")
	enc, _ := zstd.NewWriter(nil)
	frame := func(lines ...map[string]any) []byte {
		var b []byte
		for _, l := range lines {
			j, _ := json.Marshal(l)
			b = append(append(b, j...), '\n')
		}
		return enc.EncodeAll(b, nil)
	}
	now := time.Now().UnixMilli()
	var out []byte
	if _, err := os.Stat(path); err != nil {
		os.MkdirAll(dir, 0o700)
		out = frame(map[string]any{"type": "session", "version": 4, "id": sid, "createdAt": now, "cwd": cwd, "isSeeded": false, "delegationDepth": 0})
	}
	seq := now // rising, as DSH's own
	out = append(out, frame(
		map[string]any{"type": "compaction/start", "seq": seq, "time": now, "data": map[string]any{"compactionId": fmt.Sprint(seq)}},
		map[string]any{"type": "compaction/end", "seq": seq + 1, "time": now, "data": map[string]any{"compactionId": fmt.Sprint(seq)}},
	)...)
	f, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return
	}
	f.Write(out)
	f.Close()
}

// presets: DSH's permission presets (FAKE_ACP_PRESETS); preset, what this
// process's new sessions get.
var preset, presets = os.LookupEnv("FAKE_ACP_PRESETS")

// presetNamed: a --patch overlay named the preset; probing: this process is
// a model probe's (its scratch roots overlay).
var presetNamed, probing bool

// dumpConfig prints a profile's configuration as `dsh --dump-config` does.
func dumpConfig() {
	fmt.Print("# == @deepseek-ai/dsh-base\n- id: sandbox-policy\n  name: '@deepseek-ai/dsh-sandbox-policy'\n  config:\n" +
		"    mode: !!js process.env.DSH_PERMISSION_MODE ?? 'workspace-write'\n")
	if !presets {
		return
	}
	fmt.Print("- id: permission\n  name: '@deepseek-ai/dsh-permission-presets'\n  config:\n")
	if preset != "" {
		fmt.Printf("    defaultPreset: %s\n", preset)
	}
	fmt.Print("    presets:\n      read-only:\n        sandbox: read-only\n        approval: ask\n" +
		"      workspace-write:\n        sandbox: workspace-write\n        approval: ask\n" +
		"      danger-full-access:\n        sandbox: danger-full-access\n        approval: never\n")
}

// patched reads the defaultPreset of --patch overlays. Rows of other
// plugins (a model probe's scratch roots, 工单 #166) are taken as dsh
// takes them, and change nothing here.
func patched(args []string) {
	for i, a := range args {
		if a != "--patch" || i+1 == len(args) {
			continue
		}
		b, err := os.ReadFile(args[i+1])
		if err != nil {
			fmt.Fprintln(os.Stderr, "patch:", err)
			os.Exit(1)
		}
		var rows []struct {
			ID     string
			Config struct {
				DefaultPreset string `yaml:"defaultPreset"`
				Presets       map[string]any
			}
		}
		if err := yaml.Unmarshal(b, &rows); err != nil || len(rows) == 0 {
			fmt.Fprintf(os.Stderr, "patch: %v\n%s", err, b)
			os.Exit(1)
		}
		for _, r := range rows {
			probing = probing || r.ID == "session-persistence-jsonl"
			if r.ID != "permission" {
				continue
			}
			if len(r.Config.Presets) != 3 {
				fmt.Fprintf(os.Stderr, "patch: a permission row without the presets\n%s", b)
				os.Exit(1)
			}
			preset, presetNamed = r.Config.DefaultPreset, true
		}
	}
}

// load reads a session's history. Another process of the session may be
// writing it, and Windows lets a reader see it half written: a moment
// later it's whole.
func load(sid string) (h *history, err error) {
	for range 20 {
		var b []byte
		if b, err = os.ReadFile(filepath.Join(stateDir, sid+".json")); err == nil {
			h = &history{}
			if err = json.Unmarshal(b, h); err == nil {
				return h, nil
			}
		}
		time.Sleep(25 * time.Millisecond)
	}
	return nil, err
}

func save(sid string, h *history) {
	b, _ := json.Marshal(h)
	os.WriteFile(filepath.Join(stateDir, sid+".json"), b, 0o600)
}

// coldStart is how this start goes, as FAKE_ACP_START's file says.
func coldStart() {
	b, err := os.ReadFile(os.Getenv("FAKE_ACP_START"))
	if err != nil {
		return
	}
	how, arg, _ := strings.Cut(strings.TrimSpace(string(b)), " ")
	switch how {
	case "sleep":
		if d, err := time.ParseDuration(arg); err == nil {
			time.Sleep(d)
		}
	case "fail":
		fmt.Fprintln(os.Stderr, arg)
		os.Exit(1)
	}
}

func main() {
	if len(os.Args) > 1 && os.Args[1] == "--version" {
		if os.Getenv("FAKE_ACP_NO_VERSION_FLAG") == "1" {
			fmt.Fprintln(os.Stderr, "FATAL Flags parsing error: Unknown command line flag 'version'")
			os.Exit(1)
		}
		fmt.Println("fakeacp " + cmp.Or(os.Getenv("FAKE_ACP_CLI_VERSION"), "1.2.3"))
		return
	}
	if slices.Contains(os.Args, "--dump-config") {
		dumpConfig()
		return
	}
	coldStart()
	authed = authHome() && homeSignedIn()
	patched(os.Args)
	if stateDir == "" {
		stateDir = filepath.Join(os.TempDir(), "fakeacp")
	}
	os.MkdirAll(stateDir, 0o700)
	if resume == "" {
		resume = "load"
	}
	in := bufio.NewScanner(os.Stdin)
	in.Buffer(make([]byte, 1<<20), 32<<20)
	for in.Scan() {
		var m msg
		if json.Unmarshal(in.Bytes(), &m) != nil {
			continue
		}
		if m.Method == "" { // response to one of our requests
			waitMu.Lock()
			ch := waiting[string(m.ID)]
			delete(waiting, string(m.ID))
			waitMu.Unlock()
			if ch != nil {
				ch <- m
			}
			continue
		}
		handle(m)
	}
}

func handle(m msg) {
	if path := os.Getenv("FAKE_ACP_LOG"); path != "" {
		if f, err := os.OpenFile(path, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600); err == nil {
			fmt.Fprintln(f, m.Method)
			f.Close()
		}
	}
	var p struct {
		SessionID string `json:"sessionId"`
		Cwd       string `json:"cwd"`
		MethodID  string `json:"methodId"`
		ModelID   string `json:"modelId"`
		ConfigID  string `json:"configId"`
		Value     string `json:"value"`
		Prompt    []struct {
			Type     string `json:"type"`
			Text     string `json:"text"`
			MimeType string `json:"mimeType"`
			Data     string `json:"data"`
			URI      string `json:"uri"`
			Name     string `json:"name"`
		} `json:"prompt"`
		MCPServers []mcpServerSpec `json:"mcpServers"`
	}
	json.Unmarshal(m.Params, &p)
	if len(p.MCPServers) > 0 {
		mcpServers = p.MCPServers
	}
	needAuth := authID != "" && !authed
	switch m.Method {
	case "initialize":
		var ip struct {
			ClientCapabilities struct {
				Elicitation struct {
					Form *struct{} `json:"form"`
				} `json:"elicitation"`
			} `json:"clientCapabilities"`
			ClientInfo struct {
				Name string `json:"name"`
			} `json:"clientInfo"`
		}
		json.Unmarshal(m.Params, &ip)
		canElicit = ip.ClientCapabilities.Elicitation.Form != nil
		clientName = ip.ClientInfo.Name
		if path := os.Getenv("FAKE_ACP_CLIENT_LOG"); path != "" { // the name the client gave itself (工单 #187)
			if f, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600); err == nil {
				fmt.Fprintln(f, ip.ClientInfo.Name)
				f.Close()
			}
		}
		caps := map[string]any{"loadSession": resume == "load"}
		sessionCaps := map[string]any{}
		if resume == "resume" {
			sessionCaps["resume"] = map[string]any{}
		}
		if os.Getenv("FAKE_ACP_CLOSE") == "1" {
			sessionCaps["close"] = map[string]any{}
		}
		if os.Getenv("FAKE_ACP_OPTIONS") == "1" {
			sessionCaps["options"] = map[string]any{}
		}
		if os.Getenv("FAKE_ACP_FORK") == "1" {
			sessionCaps["fork"] = map[string]any{}
		}
		var initReq struct {
			ProtocolVersion int `json:"protocolVersion"`
		}
		_ = json.Unmarshal(m.Params, &initReq)
		// FAKE_ACP_PROTOCOL=<n>: the only protocol version it speaks,
		// answered whatever is asked (as the spec has an agent do).
		protoVer := 1
		if v, err := strconv.Atoi(os.Getenv("FAKE_ACP_PROTOCOL")); err == nil {
			protoVer = v
		}
		caps["sessionCapabilities"] = sessionCaps
		if os.Getenv("FAKE_ACP_LOGOUT") == "1" {
			caps["auth"] = map[string]any{"logout": map[string]any{}}
		}
		caps["promptCapabilities"] = map[string]any{"image": os.Getenv("FAKE_ACP_IMAGES") == "1", "audio": os.Getenv("FAKE_ACP_AUDIO") == "1"}
		var auth []any
		if authID != "" {
			auth = []any{map[string]any{"id": "other", "name": "Other"}, map[string]any{"id": authID, "name": "Login"}}
		}
		reply(m.ID, map[string]any{"protocolVersion": protoVer, "agentCapabilities": caps, "authMethods": auth,
			"agentInfo": map[string]any{"name": "fakeacp", "title": "Fake ACP", "version": cmp.Or(os.Getenv("FAKE_ACP_AGENT_VERSION"), "1.2.3")}})
	case "authenticate":
		if p.MethodID != authID {
			replyErr(m.ID, -32000, "unknown auth method "+p.MethodID)
			return
		}
		if os.Getenv("FAKE_ACP_AUTH_WAIT") == "1" {
			fmt.Fprintln(os.Stderr, "Open https://example.test/login to sign in")
			time.Sleep(30 * time.Second)
		}
		authed = true
		if authHome() {
			keepSignIn(p.MethodID)
		}
		reply(m.ID, map[string]any{})
	case "logout":
		if os.Getenv("FAKE_ACP_LOGOUT") != "1" {
			replyErr(m.ID, -32601, "method not found")
			return
		}
		authed = false
		if authHome() {
			keepSignIn("")
		}
		reply(m.ID, map[string]any{})
	case "session/set_mode":
		var params struct {
			ModeID string `json:"modeId"`
		}
		json.Unmarshal(m.Params, &params)
		if modes := os.Getenv("FAKE_ACP_MODES"); modes != "" && !slices.Contains(strings.Split(modes, ","), params.ModeID) {
			replyErr(m.ID, -32602, "unknown mode "+params.ModeID)
			return
		}
		mode = params.ModeID
		if os.Getenv("FAKE_ACP_MODE_TOOL") == "1" {
			var sp struct {
				SessionID string `json:"sessionId"`
			}
			json.Unmarshal(m.Params, &sp)
			update(sp.SessionID, map[string]any{"sessionUpdate": "tool_call", "toolCallId": "mode-tool", "title": "Read File", "kind": "read", "status": "in_progress", "rawInput": map[string]any{}})
		}
		reply(m.ID, map[string]any{})
	case "session/options":
		if os.Getenv("FAKE_ACP_OPTIONS") != "1" {
			replyErr(m.ID, -32601, "not advertised")
			return
		}
		if code := os.Getenv("FAKE_ACP_OPTIONS_ERROR"); code != "" {
			if code == "wait" {
				time.Sleep(30 * time.Second)
				return
			}
			n, _ := strconv.Atoi(code)
			replyErr(m.ID, n, "sensitive server error must not be exposed")
			return
		}
		reply(m.ID, map[string]any{"configOptions": modelConfig("")})
	case "session/new":
		if needAuth {
			replyErr(m.ID, -32000, "Authentication required")
			return
		}
		if presets && !presetNamed && !probing && os.Getenv("FAKE_ACP_PRESET_REQUIRED") == "1" {
			fmt.Fprintln(os.Stderr, "[llm-deepseek-account] model listing: loaded 2 model(s)")
			os.Exit(1)
		}
		cwd = p.Cwd
		// The pid too: on Windows the clock's steps are coarse enough that two
		// sessions started at once would share an id (and overwrite each other).
		sid := fmt.Sprintf("fake-%d-%d", os.Getpid(), time.Now().UnixNano())
		res := map[string]any{"sessionId": sid}
		if store := os.Getenv("FAKE_ACP_AGY_STORE"); store != "" {
			// As Antigravity's server: a UUID, its tier in _meta, and its
			// files in <store>/antigravity-acp (工单 #185).
			sid = fmt.Sprintf("%08x-0000-4000-8000-%012x", os.Getpid(), time.Now().UnixNano()&0xffffffffffff)
			res["sessionId"] = sid
			res["_meta"] = map[string]any{"antigravity": map[string]any{"tier": map[string]any{"name": "Google AI Pro", "id": "g1-pro-tier"}}}
			acpDir := filepath.Join(store, "antigravity-acp")
			os.MkdirAll(filepath.Join(acpDir, "conversations"), 0o700)
			os.MkdirAll(filepath.Join(acpDir, "brain", sid), 0o700)
			for _, f := range []string{sid + ".db", sid + ".db-wal", sid + ".meta"} {
				os.WriteFile(filepath.Join(acpDir, "conversations", f), []byte("x"), 0o600)
			}
			if os.Getenv("FAKE_ACP_USAGE") != "" { // its commands, after its answer
				defer update(sid, map[string]any{"sessionUpdate": "available_commands_update",
					"availableCommands": []any{map[string]any{"name": "logout"}, map[string]any{"name": "usage"}}})
			}
		}
		curModel, effort = strings.Split(fakeModels(), ",")[0], ""
		if ps := providers(); len(ps) > 0 {
			curModel = ps[0].Groups[0].Models[0].Value
		}
		mode = strings.Split(os.Getenv("FAKE_ACP_MODES"), ",")[0]
		if presets {
			mode = cmp.Or(preset, "workspace-write")
		}
		save(sid, &history{Preset: mode})
		configState(res)
		reply(m.ID, res)
	case "session/fork":
		if os.Getenv("FAKE_ACP_FORK") != "1" {
			replyErr(m.ID, -32601, "method not found")
			return
		}
		if needAuth {
			replyErr(m.ID, -32000, "Authentication required")
			return
		}
		if os.Getenv("FAKE_ACP_FORK_FAIL") == "1" {
			replyErr(m.ID, -32603, "fork unsupported for subagent trajectory")
			return
		}
		h, err := load(p.SessionID)
		if err != nil {
			replyErr(m.ID, -32002, "Resource not found: session "+p.SessionID)
			return
		}
		if slices.ContainsFunc(h.Turns, func(t string) bool { return strings.Contains(t, "subagent") }) {
			replyErr(m.ID, -32603, "fork unsupported for subagent trajectory")
			return
		}
		cwd = p.Cwd
		sid := fmt.Sprintf("fake-fork-%d-%d", os.Getpid(), time.Now().UnixNano())
		curModel, effort = strings.Split(fakeModels(), ",")[0], ""
		if ps := providers(); len(ps) > 0 {
			curModel = ps[0].Groups[0].Models[0].Value
		}
		mode = strings.Split(os.Getenv("FAKE_ACP_MODES"), ",")[0]
		if presets {
			mode = cmp.Or(h.Preset, preset, "workspace-write")
		}
		save(sid, &history{Turns: slices.Clone(h.Turns), Preset: mode})
		res := map[string]any{"sessionId": sid}
		configState(res)
		reply(m.ID, res)
	case "session/load", "session/resume":
		if needAuth {
			replyErr(m.ID, -32000, "Authentication required")
			return
		}
		h, err := load(p.SessionID)
		if err != nil {
			replyErr(m.ID, -32002, "Resource not found: session "+p.SessionID)
			return
		}
		cwd = p.Cwd
		if presets {
			mode = h.Preset
		}
		if m.Method == "session/load" { // replay the conversation
			for _, t := range h.Turns {
				update(p.SessionID, map[string]any{"sessionUpdate": "user_message_chunk", "content": map[string]any{"type": "text", "text": t}})
				update(p.SessionID, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "replayed " + t}})
				update(p.SessionID, map[string]any{"sessionUpdate": "tool_call", "toolCallId": "old", "title": "old", "kind": "edit", "status": "completed"})
			}
		}
		res := map[string]any{}
		if curModel == "" && os.Getenv("FAKE_ACP_CONFIG") == "1" { // a new process: its first model, as a new session
			curModel = strings.Split(fakeModels(), ",")[0]
			if ps := providers(); len(ps) > 0 {
				curModel = ps[0].Groups[0].Models[0].Value
			}
		}
		configState(res)
		reply(m.ID, res)
	case "session/set_config_option":
		if os.Getenv("FAKE_ACP_CONFIG") == "1" {
			switch {
			case providerOffers(p.ConfigID, p.Value):
				curModel, effort = p.Value, ""
			case p.ConfigID == "llm" && slices.Contains(strings.Split(fakeModels(), ","), p.Value):
				curModel, effort = p.Value, "" // the model's efforts differ
			case p.ConfigID == "reasoning_effort" && slices.Contains(efforts(), p.Value):
				effort = p.Value
			case p.ConfigID == "mode" && slices.Contains(strings.Split(os.Getenv("FAKE_ACP_MODES"), ","), p.Value):
				mode = p.Value
			default:
				replyErr(m.ID, -32602, "unknown config option or value "+p.ConfigID+"="+p.Value)
				return
			}
			res := map[string]any{}
			configState(res)
			reply(m.ID, res)
			if options := os.Getenv("FAKE_ACP_EAGER_UPDATE"); options != "" && p.ConfigID == "llm" {
				update(p.SessionID, map[string]any{"sessionUpdate": "config_option_update", "configOptions": json.RawMessage(options)})
			}
			return
		}
		replyErr(m.ID, -32602, "unknown config option "+p.ConfigID)
	case "session/set_model":
		if os.Getenv("FAKE_ACP_CONFIG") == "1" {
			replyErr(m.ID, -32601, "Method not found")
			return
		}
		for _, x := range strings.Split(fakeModels(), ",") {
			if x != "" && x == p.ModelID {
				curModel = x
				reply(m.ID, map[string]any{})
				return
			}
		}
		replyErr(m.ID, -32602, "unknown model "+p.ModelID)
	case "session/prompt":
		if os.Getenv("FAKE_ACP_REQUIRE_MODE") == "1" && mode != "default" {
			replyErr(m.ID, -32602, "permission mode was not reset")
			return
		}
		select { // drop a stale cancel
		case <-cancelled:
		default:
		}
		var images, files []string
		for _, b := range p.Prompt {
			if b.Type == "image" && b.Data != "" {
				images = append(images, b.MimeType)
			}
			switch b.Type {
			case "image", "audio":
				data, _ := base64.StdEncoding.DecodeString(b.Data)
				files = append(files, b.Type+" "+b.MimeType+" "+shaOf(data))
			case "resource_link":
				files = append(files, "link "+b.Name+" "+b.MimeType+" "+linked(b.URI))
			}
		}
		if strings.TrimSpace(p.Prompt[0].Text) == "/usage" && os.Getenv("FAKE_ACP_USAGE") != "" {
			// Answered by the server itself, as Antigravity's (工单 #185).
			update(p.SessionID, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text",
				"text": strings.ReplaceAll(os.Getenv("FAKE_ACP_USAGE"), `\n`, "\n")}})
			reply(m.ID, map[string]any{"stopReason": "end_turn"})
			return
		}
		go prompt(m.ID, p.SessionID, p.Prompt[0].Text, images, files)
	case "session/close":
		select {
		case cancelled <- struct{}{}:
		default:
		}
		f, err := os.OpenFile(filepath.Join(stateDir, "closed.log"), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
		if err == nil {
			fmt.Fprintln(f, p.SessionID)
			f.Close()
		}
		reply(m.ID, map[string]any{})
	case "session/cancel":
		select {
		case cancelled <- struct{}{}:
		default:
		}
	default:
		if m.ID != nil {
			replyErr(m.ID, -32601, "method not found")
		}
	}
}

var callN int

// What the session runs with (one session per process).
var curModel, effort string

// efforts are the current model's reasoning efforts (FAKE_ACP_EFFORTS).
func efforts() []string {
	for _, e := range strings.Split(os.Getenv("FAKE_ACP_EFFORTS"), ";") {
		if m, list, ok := strings.Cut(e, "="); ok && m == curModel && list != "" {
			return strings.Split(list, "|")
		}
	}
	return nil
}

// configState adds the session's configuration to a session/new, /load,
// /resume or /set_config_option result: config options with
// FAKE_ACP_CONFIG, else the older modes (FAKE_ACP_MODES).
func configState(res map[string]any) {
	modes := os.Getenv("FAKE_ACP_MODES")
	if os.Getenv("FAKE_ACP_CONFIG") != "1" {
		if modes != "" {
			var available []any
			for _, x := range strings.Split(modes, ",") {
				available = append(available, map[string]any{"id": x, "name": "Mode " + x})
			}
			res["modes"] = map[string]any{"currentModeId": mode, "availableModes": available}
		}
		return
	}
	if os.Getenv("FAKE_ACP_CONFIG_FILE") != "" {
		res["configOptions"] = modelConfig("")
		return
	}
	if ps := providers(); len(ps) > 0 { // DSH's: no modes over ACP
		var opts []any
		for _, o := range ps {
			current, groups := "", []any{}
			for _, g := range o.Groups {
				var models []any
				for _, m := range g.Models {
					models = append(models, map[string]any{"value": m.Value, "name": m.Name})
					if m.Value == curModel {
						current = curModel
					}
				}
				groups = append(groups, map[string]any{"group": strings.ToLower(g.Name), "name": g.Name, "options": models})
			}
			opts = append(opts, map[string]any{"id": o.ID, "category": "model", "type": "select", "currentValue": current, "options": groups})
		}
		if e := efforts(); e != nil {
			levels := []any{map[string]any{"value": "", "name": "Provider default"}}
			for _, x := range e {
				levels = append(levels, map[string]any{"value": x, "name": "Effort " + x})
			}
			opts = append(opts, map[string]any{"id": "reasoning_effort", "category": "thought_level", "type": "select", "currentValue": effort, "options": levels})
		}
		res["configOptions"] = opts
		return
	}
	var models, modeOpts []any
	for _, x := range strings.Split(fakeModels(), ",") {
		models = append(models, map[string]any{"value": x, "name": strings.ToUpper(x)})
	}
	for _, x := range strings.Split(cmp.Or(modes, "ask"), ",") {
		modeOpts = append(modeOpts, map[string]any{"value": x, "name": "Mode " + x})
	}
	// Mode first: the model is found by its category, not its place.
	opts := []any{
		map[string]any{"id": "mode", "category": "mode", "type": "select", "currentValue": cmp.Or(mode, "ask"), "options": modeOpts},
		map[string]any{"id": "llm", "category": "model", "type": "select", "currentValue": curModel,
			"options": []any{map[string]any{"group": "g", "name": "Models", "options": models}}},
	}
	if presets { // DSH offers no modes over ACP
		opts = opts[1:]
	}
	if e := efforts(); e != nil {
		levels := []any{map[string]any{"value": "", "name": "Provider default"}}
		for _, x := range e {
			levels = append(levels, map[string]any{"value": x, "name": "Effort " + x})
		}
		opts = append(opts, map[string]any{"id": "reasoning_effort", "category": "thought_level", "type": "select", "currentValue": effort, "options": levels})
	}
	res["configOptions"] = opts
}

// canElicit: the client takes form elicitations.
var canElicit bool

// clientName is the name the client gave itself at initialize.
var clientName string

// fakeModels are the models it offers (FAKE_ACP_MODELS); a client that names
// itself t3-code is offered FAKE_ACP_T3_MODELS too, as Antigravity's server
// offers its models other than Gemini to the clients it knows (工单 #187).
func fakeModels() string {
	m := os.Getenv("FAKE_ACP_MODELS")
	if extra := os.Getenv("FAKE_ACP_T3_MODELS"); extra != "" && clientName == "t3-code" {
		m += "," + extra
	}
	return m
}

// shaOf is the first 12 hex digits of data's SHA-256.
func shaOf(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])[:12]
}

// linked is shaOf the file a file:// URI names, read as an agent would.
func linked(uri string) string {
	u, err := url.Parse(uri)
	if err != nil || u.Scheme != "file" {
		return "not-a-file"
	}
	path := u.Path
	if runtime.GOOS == "windows" {
		path = filepath.FromSlash(strings.TrimPrefix(path, "/"))
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return "unreadable"
	}
	return shaOf(data)
}

func prompt(id json.RawMessage, sid, text string, images, files []string) {
	h, err := load(sid)
	if err != nil {
		replyErr(id, -32002, "unknown session")
		return
	}
	if id != nil { // a turn, not the agent going on by itself (wake)
		h.Turns = append(h.Turns, text)
		save(sid, h)
	}
	usage := map[string]any{"inputTokens": 100, "outputTokens": 20, "cachedReadTokens": 5}
	for _, line := range strings.Split(text, "\n") {
		cmd, arg, _ := strings.Cut(strings.TrimSpace(line), " ")
		switch cmd {
		case "tokens":
			fields := strings.Fields(arg)
			var inTok, outTok, cacheRead, cacheWrite, thinking uint64
			if len(fields) > 0 {
				inTok, _ = strconv.ParseUint(fields[0], 10, 64)
			}
			if len(fields) > 1 {
				outTok, _ = strconv.ParseUint(fields[1], 10, 64)
			}
			if len(fields) > 2 {
				cacheRead, _ = strconv.ParseUint(fields[2], 10, 64)
			}
			if len(fields) > 3 {
				cacheWrite, _ = strconv.ParseUint(fields[3], 10, 64)
			}
			if len(fields) > 4 {
				thinking, _ = strconv.ParseUint(fields[4], 10, 64)
			}
			usage = map[string]any{
				"inputTokens":       inTok,
				"outputTokens":      outTok,
				"cachedReadTokens":  cacheRead,
				"cachedWriteTokens": cacheWrite,
			}
			if thinking > 0 {
				usage["thinkingTokens"] = thinking
			}
		case "context-size": // ACP usage_update: how large the context is, how full (工单 #287)
			size, _ := strconv.ParseUint(arg, 10, 64)
			update(sid, map[string]any{"sessionUpdate": "usage_update", "used": 1200, "size": size})
		case "compact":
			update(sid, map[string]any{"sessionUpdate": "usage_update", "used": 90000, "size": 131072})
			if home := os.Getenv("DSH_HOME"); home != "" {
				dshCompaction(home, sid, cwd)
			}
			update(sid, map[string]any{"sessionUpdate": "usage_update", "used": 9000, "size": 131072})
		case "model-options":
			update(sid, map[string]any{"sessionUpdate": "config_option_update", "configOptions": json.RawMessage(arg)})
		case "say":
			r := []rune(strings.ReplaceAll(arg, `\n`, "\n")) // split between characters, as agents stream
			half := len(r) / 2
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": string(r[:half])}})
			update(sid, map[string]any{"sessionUpdate": "agent_thought_chunk", "content": map[string]any{"type": "text", "text": "thinking"}})
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": string(r[half:])}})
		case "stream":
			r := []rune(strings.ReplaceAll(arg, `\n`, "\n"))
			for i := 0; i < len(r); i += 4 {
				update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": string(r[i:min(i+4, len(r))])}})
				select {
				case <-time.After(50 * time.Millisecond):
				case <-cancelled:
					reply(id, map[string]any{"stopReason": "cancelled"})
					return
				}
			}
		case "images":
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "images: " + strings.Join(images, ",")}})
		case "files":
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "files: " + strings.Join(files, "; ")}})
		case "ask":
			title, opts, _ := strings.Cut(arg, "|")
			if !canElicit {
				update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "no elicitation"}})
				break
			}
			var oneOf []any
			for _, o := range strings.Split(opts, ",") {
				oneOf = append(oneOf, map[string]any{"const": "v-" + strings.ToLower(o), "title": o})
			}
			r := ask("elicitation/create", map[string]any{"sessionId": sid, "mode": "form", "message": title, "requestedSchema": map[string]any{
				"type": "object", "required": []string{"choice"}, "properties": map[string]any{
					"choice": map[string]any{"type": "string", "title": "Choice", "oneOf": oneOf},
					"note":   map[string]any{"type": "string", "title": "Note", "description": "Anything else"}}}})
			var res struct {
				Action  string         `json:"action"`
				Content map[string]any `json:"content"`
			}
			json.Unmarshal(r.Result, &res)
			text := "declined: " + res.Action
			if res.Action == "accept" {
				text = fmt.Sprintf("answer: %v %v", res.Content["choice"], res.Content["note"])
			}
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": text}})
		case "config":
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": fmt.Sprintf("config: %s %s %s", curModel, effort, mode)}})
		case "Reply": // Test's fixed prompt (machine.TestAgent): answered as a model would
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "ready"}})
		case "history":
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": fmt.Sprintf("history: %d turns", len(h.Turns))}})
		case "env":
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "env: " + arg + "=" + os.Getenv(arg)}})
		case "cwd":
			wd, _ := os.Getwd()
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "cwd: " + cwd + " " + wd}})
		case "args":
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "args: " + strings.Join(os.Args[1:], " ")}})
		case "prompt-has":
			cleaned := strings.ReplaceAll(text, "prompt-has "+arg, "")
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": fmt.Sprintf("prompt-has %s: %v\n", arg, strings.Contains(cleaned, arg))}})
		case "ask-read":
			abs := arg
			if !filepath.IsAbs(abs) {
				abs = filepath.Join(cwd, arg)
			}
			tool(sid, "read", "Read "+arg, map[string]any{"path": abs}, abs, func() (string, error) {
				b, err := os.ReadFile(abs)
				return string(b), err
			})
		case "mcp-tools":
			names := listMCPTools()
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": "mcp-tools: " + strings.Join(names, ",")}})
		case "mcp-call":
			name, js, _ := strings.Cut(arg, " ")
			var args map[string]any
			_ = json.Unmarshal([]byte(js), &args)
			callN++
			cid := fmt.Sprintf("call-%d", callN)
			update(sid, map[string]any{"sessionUpdate": "tool_call", "toolCallId": cid, "title": name, "kind": "other", "status": "in_progress", "rawInput": args})
			res, isErr := callMCPTool(name, args)
			status := "completed"
			if isErr {
				status = "failed"
			}
			update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": cid, "status": status,
				"content": []any{map[string]any{"type": "content", "content": map[string]any{"type": "text", "text": res}}}})
			update(sid, map[string]any{"sessionUpdate": "agent_message_chunk", "content": map[string]any{"type": "text", "text": res}})
		case "write":
			path, body, _ := strings.Cut(arg, " ")
			abs := path
			if !filepath.IsAbs(abs) {
				abs = filepath.Join(cwd, path)
			}
			if presets && mode == "read-only" { // DSH's sandbox: no permission asked
				callN++
				id := fmt.Sprintf("call-%d", callN)
				update(sid, map[string]any{"sessionUpdate": "tool_call", "toolCallId": id, "title": "write", "kind": "other", "status": "in_progress", "rawInput": map[string]any{"file_path": abs}})
				update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "failed",
					"content": []any{map[string]any{"type": "content", "content": map[string]any{"type": "text", "text": "Error: [sandbox: file access denied under read-only mode]"}}}})
				break
			}
			tool(sid, "edit", "Write "+path, map[string]any{"path": abs, "content": body}, abs, func() (string, error) {
				os.MkdirAll(filepath.Dir(abs), 0o755)
				return "wrote " + path, os.WriteFile(abs, []byte(body+"\n"), 0o644)
			})
		case "patch":
			kind, ops, _ := strings.Cut(arg, " ")
			tool(sid, kind, "apply_patch", map[string]any{"patch": ops}, "", func() (string, error) {
				return applyPatch(cwd, ops)
			})
		case "read":
			abs := arg
			if !filepath.IsAbs(abs) {
				abs = filepath.Join(cwd, arg)
			}
			if os.Getenv("FAKE_ACP_ASK_ALL") == "1" {
				tool(sid, "read", "Read "+arg, map[string]any{"path": abs}, abs, func() (string, error) {
					b, err := os.ReadFile(abs)
					return string(b), err
				})
				break
			}
			callN++
			id := fmt.Sprintf("call-%d", callN)
			update(sid, map[string]any{"sessionUpdate": "tool_call", "toolCallId": id, "title": "Read File", "kind": "read", "status": "pending", "rawInput": map[string]any{}})
			update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id, "title": "Read " + arg, "locations": []any{map[string]any{"path": abs}}})
			b, _ := os.ReadFile(abs)
			update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": string(b)})
		case "search":
			pat, pathArg, _ := strings.Cut(arg, " ")
			abs := ""
			in := map[string]any{"pattern": pat}
			if pathArg != "" {
				abs = pathArg
				if !filepath.IsAbs(abs) {
					abs = filepath.Join(cwd, pathArg)
				}
				in["path"] = abs
			}
			tool(sid, "search", "Search "+pat, in, abs, func() (string, error) {
				return "matched " + pat, nil
			})
		case "unasked":
			callN++
			id2 := fmt.Sprintf("call-%d", callN)
			update(sid, map[string]any{"sessionUpdate": "tool_call", "toolCallId": id2, "title": arg, "kind": "execute", "status": "pending", "rawInput": map[string]any{"command": arg}})
			update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id2, "status": "in_progress"})
			update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id2, "status": "completed", "rawOutput": "ran"})
			select {
			case <-cancelled:
				reply(id, map[string]any{"stopReason": "cancelled"})
				return
			case <-time.After(5 * time.Second):
			}
		case "shell":
			tool(sid, "execute", arg, map[string]any{"command": arg}, "", func() (string, error) {
				c := shellCommand(arg)
				c.Dir = cwd
				b, err := c.CombinedOutput()
				return string(b), err
			})
		case "sleep":
			d, _ := time.ParseDuration(arg)
			select {
			case <-time.After(d):
			case <-cancelled:
				reply(id, map[string]any{"stopReason": "cancelled"})
				return
			}
		case "tool-sleep":
			stopped := false
			tool(sid, "execute", "sleep "+arg, map[string]any{"command": "sleep " + arg}, "", func() (string, error) {
				d, _ := time.ParseDuration(arg)
				select {
				case <-time.After(d):
					return "", nil
				case <-cancelled:
					stopped = true
					return "", fmt.Errorf("cancelled")
				}
			})
			if stopped {
				reply(id, map[string]any{"stopReason": "cancelled"})
				return
			}
		case "bg":
			name, command, _ := strings.Cut(arg, " ")
			tool(sid, "execute", "run_command", map[string]any{"CommandLine": command, "WaitMsBeforeAsync": 500}, "", func() (string, error) {
				log := taskLog(name)
				os.MkdirAll(filepath.Dir(log), 0o755)
				os.WriteFile(log, []byte("started "+name+"\n"), 0o644)
				return "Tool is running as a background task with task id: conv/" + name + "\nTask logs are available at: " + fileURI(log) +
					"\n\nLog output:\nstarted " + name + "\n\nYOU MUST TAKE ONE OF THE FOLLOWING TWO ACTIONS: wait for the task, or go on with other work.", nil
			})
		case "log":
			name, text, _ := strings.Cut(arg, " ")
			appendLog(name, text)
		case "done":
			name, rest, _ := strings.Cut(arg, " ")
			code, text, _ := strings.Cut(rest, " ")
			appendLog(name, text)
			taskMessage(name, "finished with result:\nCommand exited with code "+code+".\n")
		case "still":
			taskMessage(arg, "is still running after 60s.")
		case "kill":
			tool(sid, "other", "manage_task", map[string]any{"Action": "kill", "TaskId": "conv/" + arg}, "", func() (string, error) {
				return "killed", nil
			})
		case "wake":
			gate, script, _ := strings.Cut(arg, " ")
			go func() {
				for i := 0; i < 1500; i++ {
					if _, err := os.Stat(filepath.Join(stateDir, gate)); err == nil {
						prompt(nil, sid, strings.ReplaceAll(script, " ;; ", "\n"), nil, nil)
						return
					}
					time.Sleep(20 * time.Millisecond)
				}
			}()
		case "crash":
			os.Exit(1)
		case "fail":
			replyErr(id, -32603, arg)
			return
		case "fail-code":
			code, text, _ := strings.Cut(arg, " ")
			n, _ := strconv.Atoi(code)
			replyErr(id, n, text)
			return
		case "quota":
			in, text, _ := strings.Cut(arg, " ")
			data := map[string]any{"poolId": "plan", "meterId": "five_hour", "errorKind": "rate_limit"}
			if d, err := time.ParseDuration(in); err == nil {
				data["resetsAt"] = time.Now().Add(d).UTC().Format(time.RFC3339)
			}
			replyErrData(id, -32003, cmp.Or(text, "Quota exceeded"), data)
			return
		}
	}
	if id != nil {
		reply(id, map[string]any{"stopReason": "end_turn", "usage": usage})
	}
}

// taskLog is where background task name logs, as Antigravity keeps them.
func taskLog(name string) string {
	return filepath.Join(stateDir, "brain", ".system_generated", "tasks", name+".log")
}

func appendLog(name, text string) {
	f, err := os.OpenFile(taskLog(name), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err == nil {
		fmt.Fprintln(f, text)
		f.Close()
	}
}

// taskMessage writes what Antigravity tells the agent of task name.
func taskMessage(name, text string) {
	dir := filepath.Join(stateDir, "brain", ".system_generated", "messages")
	os.MkdirAll(dir, 0o755)
	b, _ := json.Marshal(map[string]any{"sender": "conv/" + name, "content": "Task id \"conv/" + name + "\" " + text})
	n := time.Now().UnixNano()
	tmp := filepath.Join(dir, fmt.Sprintf(".%d.tmp", n))
	os.WriteFile(tmp, b, 0o644)
	os.Rename(tmp, filepath.Join(dir, fmt.Sprintf("%d.json", n)))
}

func fileURI(path string) string {
	p := filepath.ToSlash(path)
	if !strings.HasPrefix(p, "/") {
		p = "/" + p
	}
	return (&url.URL{Scheme: "file", Path: p}).String()
}

// fakeProvider is a model option of FAKE_ACP_PROVIDERS.
type fakeProvider struct {
	ID     string `json:"id"`
	Groups []struct {
		Name   string `json:"name"`
		Models []struct {
			Value string `json:"value"`
			Name  string `json:"name"`
		} `json:"models"`
	} `json:"groups"`
}

func providers() []fakeProvider {
	var ps []fakeProvider
	json.Unmarshal([]byte(os.Getenv("FAKE_ACP_PROVIDERS")), &ps)
	return ps
}

// providerOffers: model option id of FAKE_ACP_PROVIDERS has value.
func providerOffers(id, value string) bool {
	for _, o := range providers() {
		for _, g := range o.Groups {
			for _, m := range g.Models {
				if o.ID == id && m.Value == value {
					return true
				}
			}
		}
	}
	return false
}

func modelConfig(current string) any {
	if file := os.Getenv("FAKE_ACP_CONFIG_FILE"); file != "" {
		b, _ := os.ReadFile(file)
		return json.RawMessage(b)
	}
	opts := []any{}
	for _, x := range strings.Split(fakeModels(), ",") {
		if x == "" {
			continue
		}
		opts = append(opts, map[string]any{"value": x, "name": x})
		if current == "" {
			current = x
		}
	}
	return []any{
		map[string]any{"id": "mode", "category": "mode", "type": "select", "currentValue": "ask", "options": []any{map[string]any{"value": "ask"}}},
		map[string]any{"id": "llm", "category": "model", "type": "select", "currentValue": current,
			"options": []any{map[string]any{"group": "g", "name": "Models", "options": opts}}},
	}
}

// applyPatch applies patch's ops (" ;; " between them) in dir: add and
// update write a file (as write does), delete removes one, move renames one.
func applyPatch(dir, patch string) (string, error) {
	var done []string
	for _, op := range strings.Split(patch, " ;; ") {
		verb, rest, _ := strings.Cut(strings.TrimSpace(op), " ")
		path, text, _ := strings.Cut(rest, " ")
		abs := filepath.Join(dir, path)
		var err error
		switch verb {
		case "add":
			if _, err = os.Stat(abs); err == nil {
				err = fmt.Errorf("add %s: the file exists", path)
				break
			}
			os.MkdirAll(filepath.Dir(abs), 0o755)
			err = os.WriteFile(abs, []byte(text+"\n"), 0o644)
		case "update":
			if _, err = os.Stat(abs); err == nil {
				err = os.WriteFile(abs, []byte(text+"\n"), 0o644)
			}
		case "delete":
			err = os.Remove(abs)
		case "move":
			to := filepath.Join(dir, text)
			os.MkdirAll(filepath.Dir(to), 0o755)
			err = os.Rename(abs, to)
		default:
			err = fmt.Errorf("unknown patch op %q", verb)
		}
		if err != nil {
			return strings.Join(done, "\n"), err
		}
		done = append(done, verb+" "+rest)
	}
	return strings.Join(done, "\n"), nil
}

func tool(sid, kind, title string, input map[string]any, path string, run func() (string, error)) {
	callN++
	id := fmt.Sprintf("call-%d", callN)
	// Announce the call first, then fill in its input, as real agents do.
	update(sid, map[string]any{"sessionUpdate": "tool_call", "toolCallId": id, "title": "Preparing…", "kind": kind, "status": "pending", "rawInput": map[string]any{}})
	tc := map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id, "title": title, "rawInput": input}
	if path != "" {
		tc["locations"] = []any{map[string]any{"path": path}}
	}
	update(sid, tc)
	options := []any{
		map[string]any{"optionId": "allow-once", "name": "Allow", "kind": "allow_once"},
		map[string]any{"optionId": "allow-always", "name": "Always allow", "kind": "allow_always"},
		map[string]any{"optionId": "reject-once", "name": "Reject", "kind": "reject_once"},
	}
	if os.Getenv("FAKE_ACP_ALLOW_ALWAYS_ONLY") == "1" {
		options = []any{options[1], options[2]}
	}
	r := ask("session/request_permission", map[string]any{"sessionId": sid, "toolCall": map[string]any{"toolCallId": id, "title": title, "kind": kind}, "options": options})
	var res struct {
		Outcome struct {
			Outcome  string `json:"outcome"`
			OptionID string `json:"optionId"`
		} `json:"outcome"`
	}
	json.Unmarshal(r.Result, &res)
	if r.Error != nil || res.Outcome.OptionID != "allow-once" {
		update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "failed",
			"content": []any{map[string]any{"type": "content", "content": map[string]any{"type": "text", "text": "rejected"}}}})
		return
	}
	update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "in_progress"})
	text, err := run()
	status := "completed"
	if err != nil {
		status, text = "failed", text+err.Error()
	}
	update(sid, map[string]any{"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status,
		"content": []any{map[string]any{"type": "content", "content": map[string]any{"type": "text", "text": text}}}})
}

// authHome: the sign-in is kept in GEMINI_HOME (FAKE_ACP_AUTH_HOME), as
// Antigravity's server keeps its own.
func authHome() bool { return os.Getenv("FAKE_ACP_AUTH_HOME") == "1" && os.Getenv("GEMINI_HOME") != "" }

func signInFile() string {
	return filepath.Join(os.Getenv("GEMINI_HOME"), "antigravity-acp", "settings.json")
}

func homeSignedIn() bool {
	var s struct {
		Auth struct {
			Type string `json:"type"`
		} `json:"auth"`
	}
	b, err := os.ReadFile(signInFile())
	return err == nil && json.Unmarshal(b, &s) == nil && s.Auth.Type != ""
}

func keepSignIn(method string) {
	os.MkdirAll(filepath.Dir(signInFile()), 0o700)
	b, _ := json.Marshal(map[string]any{"auth": map[string]any{"type": method}})
	os.WriteFile(signInFile(), b, 0o600)
}

func connectMCP(ctx context.Context) (*mcp.ClientSession, error) {
	if len(mcpServers) == 0 {
		return nil, fmt.Errorf("no mcpServers configured")
	}
	srv := mcpServers[0]
	cmd := exec.CommandContext(ctx, srv.Command, srv.Args...)
	cmd.Env = os.Environ()
	for _, kv := range srv.Env {
		cmd.Env = append(cmd.Env, kv.Name+"="+kv.Value)
	}
	return mcp.NewClient(&mcp.Implementation{Name: "fakeacp", Version: "1"}, nil).Connect(ctx, &mcp.CommandTransport{Command: cmd}, nil)
}

func listMCPTools() []string {
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	cs, err := connectMCP(ctx)
	if err != nil {
		return []string{"error:" + err.Error()}
	}
	defer cs.Close()
	res, err := cs.ListTools(ctx, nil)
	if err != nil {
		return []string{"error:" + err.Error()}
	}
	var names []string
	for _, t := range res.Tools {
		names = append(names, t.Name)
	}
	slices.Sort(names)
	return names
}

func callMCPTool(name string, args map[string]any) (string, bool) {
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	cs, err := connectMCP(ctx)
	if err != nil {
		return "error: " + err.Error(), true
	}
	defer cs.Close()
	res, err := cs.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: args})
	if err != nil {
		return "error: " + err.Error(), true
	}
	var parts []string
	for _, c := range res.Content {
		if tc, ok := c.(*mcp.TextContent); ok {
			parts = append(parts, tc.Text)
		}
	}
	return strings.Join(parts, "\n"), res.IsError
}
