package machine

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/localipc"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
	"github.com/samir2015dzh/aide/internal/reason"
)

// fakeBridge speaks the Aide bridge plugin's protocol (apps/dsh-bridge)
// for a DSH home, as the plugin in DSH Desktop would.
type fakeBridge struct {
	mu        sync.Mutex
	ln        net.Listener
	live      map[string]bool
	status    map[string]string // DSH's word for a live Agent ("running", "idle"); "" as an older DSH says
	prompts   []map[string]any
	cancels   []string
	hang      bool   // never answers a prompt; set under mu
	refuse    string // answers a prompt with this error code; set under mu
	protocol  int
	features  []string // as the plugin's hello lists them; nil: an older plugin
	attached  []map[string]any
	attachErr map[string]string // session → the code attach answers it with
	archived  []map[string]any
	archErr   map[string]string // session → the code archive answers it with
	discarded []string
	discErr   map[string]string // session → the code discard answers it with
}

func startFakeBridge(t *testing.T, home string) *fakeBridge {
	t.Helper()
	dir := dshnative.BridgeDir(home)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	// A Unix socket, or on Windows a named pipe, as the plugin listens on.
	at := filepath.Join(dir, "bridge.sock")
	ln, err := localipc.Listen(at)
	if err != nil {
		t.Fatal(err)
	}
	endpoint := at
	if runtime.GOOS == "windows" { // the file holds the pipe's name
		b, _ := os.ReadFile(at)
		endpoint = strings.TrimSpace(string(b))
	}
	f := &fakeBridge{ln: ln, live: map[string]bool{}, status: map[string]string{}, protocol: 1, features: []string{"options", "selections"}}
	t.Cleanup(func() { ln.Close() })
	rv, _ := json.Marshal(map[string]any{"protocol": 1, "endpoint": endpoint, "token": "tok", "pid": 1, "version": "0.1.0"})
	if err := os.WriteFile(filepath.Join(dir, "bridge.json"), rv, 0o600); err != nil {
		t.Fatal(err)
	}
	go func() {
		for {
			c, err := ln.Accept()
			if err != nil {
				return
			}
			go f.serve(c)
		}
	}()
	return f
}

func (f *fakeBridge) serve(c net.Conn) {
	defer c.Close()
	r := bufio.NewReader(c)
	for {
		line, err := r.ReadBytes('\n')
		if err != nil {
			return
		}
		var req struct {
			ID     int            `json:"id"`
			Token  string         `json:"token"`
			Method string         `json:"method"`
			Params map[string]any `json:"params"`
		}
		json.Unmarshal(line, &req)
		reply := func(body map[string]any) {
			body["id"] = req.ID
			b, _ := json.Marshal(body)
			c.Write(append(b, '\n'))
		}
		if req.Token != "tok" {
			reply(map[string]any{"error": map[string]string{"code": "unauthorized", "message": "wrong token"}})
			return
		}
		f.mu.Lock()
		switch req.Method {
		case "hello":
			reply(map[string]any{"result": map[string]any{"protocol": f.protocol, "version": "0.1.0", "services": map[string]bool{"sessionController": true, "agents": true}, "features": f.features}})
		case "state":
			reply(map[string]any{"result": map[string]any{"live": f.live[req.Params["sessionId"].(string)], "status": f.status[req.Params["sessionId"].(string)]}})
		case "options":
			reply(map[string]any{"result": map[string]any{
				"models":      []any{map[string]any{"provider": "deepseek", "providerName": "DeepSeek", "model": "v4", "modelName": "V4", "efforts": []string{"high"}}},
				"permissions": []any{map[string]any{"id": "ask", "name": "Ask", "description": ""}, map[string]any{"id": "auto", "name": "Auto", "description": "reviewed"}},
				"current":     map[string]any{"model": map[string]any{"provider": "deepseek", "model": "v4"}, "permission": "ask"},
			}})
		case "prompt":
			switch {
			case f.hang:
			case f.refuse != "":
				reply(map[string]any{"error": map[string]string{"code": f.refuse, "message": "session/agent-busy"}})
			default:
				f.prompts = append(f.prompts, req.Params)
				reply(map[string]any{"result": map[string]any{"accepted": true}})
			}
		case "attach":
			id, _ := req.Params["sessionId"].(string)
			if code := f.attachErr[id]; code != "" {
				reply(map[string]any{"error": map[string]string{"code": code, "message": code}})
				break
			}
			f.attached = append(f.attached, req.Params)
			reply(map[string]any{"result": map[string]any{"workspaceId": "w_" + id, "path": "/work", "title": "", "created": true, "added": true}})
		case "outbox":
			f.mu.Unlock()
			time.Sleep(time.Duration(req.Params["waitMs"].(float64)) * time.Millisecond)
			f.mu.Lock()
			reply(map[string]any{"result": map[string]any{"sends": []any{}}})
		case "archive":
			id, _ := req.Params["sessionId"].(string)
			if code := f.archErr[id]; code != "" {
				reply(map[string]any{"error": map[string]string{"code": code, "message": code}})
				break
			}
			f.archived = append(f.archived, req.Params)
			reply(map[string]any{"result": map[string]any{"archived": req.Params["archived"], "changed": true}})
		case "discard":
			id, _ := req.Params["sessionId"].(string)
			if code := f.discErr[id]; code != "" {
				reply(map[string]any{"error": map[string]string{"code": code, "message": code}})
				break
			}
			f.discarded = append(f.discarded, id)
			reply(map[string]any{"result": map[string]any{"discarded": true}})
		case "cancel":
			id, _ := req.Params["sessionId"].(string)
			ok := f.live[id]
			if ok {
				f.cancels = append(f.cancels, id)
			}
			reply(map[string]any{"result": map[string]any{"cancelled": ok}})
		}
		f.mu.Unlock()
	}
}

func codeOf(err error) connect.Code { return connect.CodeOf(err) }

// Taking over a DSH session: off until the owner turns it on; then the
// message goes to the bridge in queue mode under an aide- request id;
// every way it can't go says so, with nothing sent.
func TestDSHTakeover(t *testing.T) {
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	h := newHarness(t, Limits{})
	writeDSHSession(t, home, "owners", "/home/alex/app", 1)
	ctx := context.Background()
	send := func(text, reqID string) (*machinev1.SendDSHMessageResponse, error) {
		return h.n.SendDSHMessage(ctx, &machinev1.SendDSHMessageRequest{SessionId: "owners", Text: text, RequestId: reqID})
	}

	// Off by default, for each session, and in the list.
	if _, err := send("hi", ""); codeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "turn on takeover") {
		t.Fatalf("before takeover: %v", err)
	}
	list, err := h.n.DSHSessions(ctx)
	if err != nil || list.Sessions[0].Takeover {
		t.Fatalf("listed: %v %v", list, err)
	}
	if list.Bridge.GetState() != machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_INSTALLED {
		t.Fatalf("bridge before it ran: %v", list.Bridge)
	}
	res, err := h.n.SetDSHTakeover(&machinev1.SetDSHTakeoverRequest{SessionId: "owners", On: true})
	if err != nil || !res.Session.Takeover {
		t.Fatalf("turning on: %v %v", res, err)
	}
	if _, err := h.n.SetDSHTakeover(&machinev1.SetDSHTakeoverRequest{SessionId: "nope", On: true}); codeOf(err) != connect.CodeNotFound {
		t.Fatalf("an unknown session: %v", err)
	}

	// No bridge yet: what to do.
	if _, err := send("hi", ""); codeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "install it") {
		t.Fatalf("not installed: %v", err)
	}

	b := startFakeBridge(t, home)
	if l, _ := h.n.DSHSessions(ctx); l.Bridge.GetState() != machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING || l.Bridge.Version != "0.1.0" || !l.Sessions[0].Takeover {
		t.Fatalf("listed with the bridge: %v", l)
	}
	r, err := send("继续", "")
	if err != nil || !strings.HasPrefix(r.RequestId, "aide-") {
		t.Fatalf("sent: %v %v", r, err)
	}
	if len(b.prompts) != 1 || b.prompts[0]["text"] != "继续" || b.prompts[0]["requestId"] != r.RequestId || b.prompts[0]["sessionId"] != "owners" || b.prompts[0]["model"] != nil {
		t.Fatalf("the bridge got %v", b.prompts)
	}
	// A retry names the same message.
	if r2, err := send("继续", r.RequestId); err != nil || r2.RequestId != r.RequestId {
		t.Fatalf("retry: %v %v", r2, err)
	}
	for _, bad := range []string{"other-1", "aide-UPPER", "aide-" + strings.Repeat("a", 65)} {
		if _, err := send("x", bad); codeOf(err) != connect.CodeInvalidArgument {
			t.Errorf("request id %q: %v", bad, err)
		}
	}
	if _, err := send("  ", ""); codeOf(err) != connect.CodeInvalidArgument {
		t.Errorf("empty: %v", err)
	}
	if _, err := send(strings.Repeat("x", 100<<10+1), ""); codeOf(err) != connect.CodeInvalidArgument {
		t.Errorf("too long: %v", err)
	}

	// DSH's refusal, and a DSH that never takes it: said, not left pending.
	b.mu.Lock()
	b.refuse = "busy"
	b.mu.Unlock()
	if _, err := send("x", ""); codeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "not taking messages") {
		t.Errorf("busy: %v", err)
	}
	b.mu.Lock()
	b.refuse, b.hang = "", true
	b.mu.Unlock()
	dshPromptWait = 300 * time.Millisecond
	t.Cleanup(func() { dshPromptWait = 25 * time.Second })
	t0 := time.Now()
	if _, err := send("x", ""); codeOf(err) != connect.CodeDeadlineExceeded || !strings.Contains(err.Error(), "not sent twice") {
		t.Errorf("hanging: %v", err)
	}
	if time.Since(t0) > 3*time.Second {
		t.Errorf("waited %v", time.Since(t0))
	}
	b.mu.Lock()
	b.hang = false
	b.mu.Unlock()

	// Interrupt: only a turn running in DSH Desktop.
	if ir, err := h.n.InterruptDSHSession(ctx, &machinev1.InterruptDSHSessionRequest{SessionId: "owners"}); err != nil || ir.Interrupted {
		t.Fatalf("interrupting a session DSH Desktop doesn't run: %v %v", ir, err)
	}
	b.mu.Lock()
	b.live["owners"] = true
	b.mu.Unlock()
	if ir, err := h.n.InterruptDSHSession(ctx, &machinev1.InterruptDSHSessionRequest{SessionId: "owners"}); err != nil || !ir.Interrupted || len(b.cancels) != 1 {
		t.Fatalf("interrupting: %v %v %v", ir, err, b.cancels)
	}
	// Its turn already ended (stopped in DSH, 工单 #171): not stopped again, and said so.
	b.mu.Lock()
	b.status["owners"] = "idle"
	b.mu.Unlock()
	if ir, err := h.n.InterruptDSHSession(ctx, &machinev1.InterruptDSHSessionRequest{SessionId: "owners"}); err != nil || ir.Interrupted || len(b.cancels) != 1 {
		t.Fatalf("interrupting a turn that ended: %v %v %v", ir, err, b.cancels)
	}
	b.mu.Lock()
	b.status["owners"] = "running"
	b.mu.Unlock()
	if ir, err := h.n.InterruptDSHSession(ctx, &machinev1.InterruptDSHSessionRequest{SessionId: "owners"}); err != nil || !ir.Interrupted || len(b.cancels) != 2 {
		t.Fatalf("interrupting a running turn: %v %v %v", ir, err, b.cancels)
	}

	// Off again: refused, the bridge untouched.
	h.n.SetDSHTakeover(&machinev1.SetDSHTakeoverRequest{SessionId: "owners", On: false})
	before := len(b.prompts)
	if _, err := send("x", ""); codeOf(err) != connect.CodeFailedPrecondition || len(b.prompts) != before {
		t.Fatalf("after turning off: %v", err)
	}

	// The bridge closed (DSH Desktop quit): not running.
	b.ln.Close()
	if l, _ := h.n.DSHSessions(ctx); l.Bridge.GetState() != machinev1.DSHBridgeState_DSH_BRIDGE_STATE_NOT_RUNNING {
		t.Fatalf("after the bridge went: %v", l.Bridge)
	}
}

// A session Aide started is not taken over: it takes messages as any
// of Aide's sessions do.
func TestDSHTakeoverNotOfAideSessions(t *testing.T) {
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	h := newHarness(t, Limits{})
	id := h.start("hello")
	ref := h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_IDLE).ProviderSessionRef
	writeDSHSession(t, home, ref, "/somewhere", 1)
	if _, err := h.n.SetDSHTakeover(&machinev1.SetDSHTakeoverRequest{SessionId: ref, On: true}); codeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("taking over Aide's own: %v", err)
	}
}

// Only the owner takes over.
func TestDSHTakeoverOwnerOnly(t *testing.T) {
	ctx := context.WithValue(context.Background(), principalKey{}, &Principal{Kind: PrincipalClient, ClientID: "c_bot"})
	s := &adminService{}
	if _, err := s.SetDSHTakeover(ctx, &machinev1.SetDSHTakeoverRequest{SessionId: "x", On: true}); codeOf(err) != connect.CodePermissionDenied {
		t.Errorf("takeover by an agent: %v", err)
	}
	if _, err := s.SendDSHMessage(ctx, &machinev1.SendDSHMessageRequest{SessionId: "x", Text: "x"}); codeOf(err) != connect.CodePermissionDenied {
		t.Errorf("send by an agent: %v", err)
	}
	if _, err := s.InterruptDSHSession(ctx, &machinev1.InterruptDSHSessionRequest{SessionId: "x"}); codeOf(err) != connect.CodePermissionDenied {
		t.Errorf("interrupt by an agent: %v", err)
	}
}

// An agent sends to a DSH session only one it may read that the owner took
// over; its message is recorded as its own, and read back so. A message
// may set the session's model and permission preset first (the bridge's
// options say which), and an older plugin that can't is refused before
// anything goes.
func TestDSHTakeoverByAgentAndSelections(t *testing.T) {
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	h := newHarness(t, Limits{})
	writeDSHSession(t, home, "owners", "/home/alex/app", 1)
	b := startFakeBridge(t, home)
	ctx := context.Background()
	agent := func(vis identityv1.TaskVisibility) (context.Context, *machineService) {
		p := &Principal{Kind: PrincipalClient, ClientID: "c_muse", Grant: &identityv1.Grant{ClientId: "c_muse", ClientLabel: "Muse", TaskVisibility: vis, ProjectIds: []string{"*"}, Agents: []string{"*"}}}
		return context.WithValue(ctx, principalKey{}, p), &machineService{n: h.n}
	}
	actx, svc := agent(identityv1.TaskVisibility_TASK_VISIBILITY_ALL)
	send := func(req *machinev1.SendDSHMessageRequest) (*machinev1.SendDSHMessageResponse, error) {
		req.SessionId = "owners"
		return svc.SendDSHMessage(actx, req)
	}

	// Not taken over: read only, for the agent too.
	if _, err := send(&machinev1.SendDSHMessageRequest{Text: "hi"}); codeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "has not taken over") {
		t.Fatalf("before takeover: %v", err)
	}
	if _, err := h.n.SetDSHTakeover(&machinev1.SetDSHTakeoverRequest{SessionId: "owners", On: true}); err != nil {
		t.Fatal(err)
	}
	// An agent that sees only its own sessions sees no DSH session.
	octx, own := agent(identityv1.TaskVisibility_TASK_VISIBILITY_OWN)
	if _, err := own.SendDSHMessage(octx, &machinev1.SendDSHMessageRequest{SessionId: "owners", Text: "hi"}); codeOf(err) != connect.CodeNotFound {
		t.Fatalf("an agent that can't read it: %v", err)
	}

	// Its options, then an agent message that sets the model (permission override is owner-only).
	o, err := svc.DSHSessionOptions(actx, &machinev1.DSHSessionOptionsRequest{SessionId: "owners"})
	if err != nil || len(o.Models) != 1 || o.Models[0].Model != "v4" || len(o.Permissions) != 2 || o.CurrentPermission != "ask" || o.CurrentModel.GetModel() != "v4" {
		t.Fatalf("options: %v %v", o, err)
	}
	if _, err := send(&machinev1.SendDSHMessageRequest{Text: "escalate", Permission: "auto"}); codeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("agent changing permission: %v, want permission_denied", err)
	}
	r, err := send(&machinev1.SendDSHMessageRequest{Text: "接着做", Model: &machinev1.DSHModel{Provider: "deepseek", Model: "v4", Effort: "high"}})
	if err != nil {
		t.Fatal(err)
	}
	got := b.prompts[len(b.prompts)-1]
	if got["requestId"] != r.RequestId || fmt.Sprint(got["model"]) != "map[effort:high model:v4 provider:deepseek]" {
		t.Fatalf("the bridge got %v", got)
	}
	// Half a model: refused here.
	if _, err := send(&machinev1.SendDSHMessageRequest{Text: "x", Model: &machinev1.DSHModel{Model: "v4"}}); codeOf(err) != connect.CodeInvalidArgument {
		t.Errorf("a model without its provider: %v", err)
	}
	// Another agent can't reuse its request id.
	other := &Principal{Kind: PrincipalClient, ClientID: "c_other", Grant: &identityv1.Grant{ClientId: "c_other", TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL, ProjectIds: []string{"*"}, Agents: []string{"*"}}}
	if _, err := svc.SendDSHMessage(context.WithValue(ctx, principalKey{}, other), &machinev1.SendDSHMessageRequest{SessionId: "owners", Text: "x", RequestId: r.RequestId}); codeOf(err) != connect.CodeInvalidArgument {
		t.Errorf("another's request id: %v", err)
	}

	// DSH writes the messages with their request ids: the agent's reads as its own, the owner's as the owner's.
	// The owner may also change the permission preset.
	owner, err := h.n.SendDSHMessage(ctx, &machinev1.SendDSHMessageRequest{SessionId: "owners", Text: "我也说一句", Permission: "auto"})
	if err != nil {
		t.Fatal(err)
	}
	if gotOwner := b.prompts[len(b.prompts)-1]; gotOwner["permission"] != "auto" {
		t.Fatalf("owner permission not forwarded: %v", gotOwner)
	}
	appendDSHPrompts(t, home, "owners", "/home/alex/app", [][2]string{{r.RequestId, "接着做"}, {owner.RequestId, "我也说一句"}, {"", "在 DSH 里打的"}})
	res, err := h.n.ReadDSHSession(&machinev1.ReadDSHSessionRequest{SessionId: "owners", Limit: 100})
	if err != nil {
		t.Fatal(err)
	}
	var who []string
	for _, e := range res.Events {
		if um := e.GetUserMessage(); um != nil {
			who = append(who, um.Text+" ← "+um.From+"/"+um.FromName)
		}
	}
	if want := "接着做 ← c_muse/Muse; 我也说一句 ← owner/; 在 DSH 里打的 ← /"; strings.Join(who, "; ") != want {
		t.Fatalf("senders: %s, want %s", strings.Join(who, "; "), want)
	}

	// An older plugin: options and selections refused, nothing sent; a plain message still goes.
	b.features = nil
	before := len(b.prompts)
	if _, err := h.n.SendDSHMessage(ctx, &machinev1.SendDSHMessageRequest{SessionId: "owners", Text: "x", Permission: "auto"}); codeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "older") || len(b.prompts) != before {
		t.Fatalf("selections to an older plugin: %v", err)
	}
	if _, err := svc.DSHSessionOptions(actx, &machinev1.DSHSessionOptionsRequest{SessionId: "owners"}); codeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("options from an older plugin: %v", err)
	}
	if _, err := send(&machinev1.SendDSHMessageRequest{Text: "plain"}); err != nil {
		t.Fatalf("a plain message to an older plugin: %v", err)
	}
}

// appendDSHPrompts adds a turn per prompt ({request id, text}) to a
// session's log, as DSH logs them: the request id as the source's rpcId
// ("" for one typed in DSH).
func appendDSHPrompts(t *testing.T, home, id, cwd string, prompts [][2]string) {
	t.Helper()
	dir := filepath.Join(home, "sessions", "--"+strings.Trim(strings.NewReplacer("/", "-", `\`, "-", ":", "-").Replace(cwd), "-")+"--", id)
	f, err := os.OpenFile(filepath.Join(dir, "session.v4.jsonl"), os.O_APPEND|os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	seq := 100
	for _, p := range prompts {
		src := map[string]any{"kind": "user"}
		if p[0] != "" {
			src["rpcId"] = p[0]
		}
		for _, l := range []map[string]any{
			{"type": "turn/start", "seq": seq, "time": 10, "data": map[string]any{"turn": seq}},
			{"type": "user/message", "seq": seq + 1, "time": 10, "surfaceOp": "append", "data": map[string]any{"id": fmt.Sprint("m", seq), "role": "user", "content": []any{map[string]any{"type": "text", "text": p[1]}}, "source": src}},
			{"type": "turn/end", "seq": seq + 2, "time": 10, "data": map[string]any{"turn": seq, "reason": map[string]any{"kind": "completed"}}},
		} {
			j, _ := json.Marshal(l)
			f.Write(append(j, '\n'))
		}
		seq += 3
	}
}

// Files with a message to a taken-over session (工单 #315): saved on this
// machine and listed by path after the words, the pictures handed to the
// plugin for the model to see; a retry is the same message. What does not go
// leaves nothing, and an older plugin is refused whole, before the words go.
func TestDSHTakeoverAttachments(t *testing.T) {
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	h := newHarness(t, Limits{})
	writeDSHSession(t, home, "owners", "/home/alex/app", 1)
	b := startFakeBridge(t, home)
	ctx := context.Background()
	if _, err := h.n.SetDSHTakeover(&machinev1.SetDSHTakeoverRequest{SessionId: "owners", On: true}); err != nil {
		t.Fatal(err)
	}
	set := func(f func()) { b.mu.Lock(); defer b.mu.Unlock(); f() }
	files := []*sessionv1.Attachment{{Name: "截图 1.png", MediaType: "image/png", Data: pngBytes(t)}, {Name: "notes.txt", Data: []byte("two")}, {Name: "fake.png", MediaType: "image/png", Data: []byte("no picture")}}
	send := func(text, reqID string, atts []*sessionv1.Attachment) (*machinev1.SendDSHMessageResponse, error) {
		return h.n.SendDSHMessage(ctx, &machinev1.SendDSHMessageRequest{SessionId: "owners", Text: text, RequestId: reqID, Attachments: atts})
	}
	root := filepath.Join(h.n.cfg.DataDir, "dsh-attachments")
	saved := func() (n int) {
		filepath.Walk(root, func(_ string, fi os.FileInfo, err error) error {
			if err == nil && !fi.IsDir() {
				n++
			}
			return nil
		})
		return n
	}

	// The plugin of before: said, with the reason the apps know, and not even the words go.
	if l, _ := h.n.DSHSessions(ctx); l.Bridge.Attachments {
		t.Fatal("an older plugin said to take files")
	}
	if _, err := send("看看", "", files); reason.Of(err) != "dsh_attachments_unsupported" || codeOf(err) != connect.CodeFailedPrecondition || len(b.prompts) != 0 || saved() != 0 {
		t.Fatalf("to an older plugin: %v; it got %v; %d files left", err, b.prompts, saved())
	}
	set(func() { b.features = []string{"options", "selections", "from", "images"} })
	if l, _ := h.n.DSHSessions(ctx); !l.Bridge.Attachments {
		t.Fatal("the plugin takes files, and the list does not say so")
	}

	res, err := send("看看", "", files)
	if err != nil {
		t.Fatal(err)
	}
	got := b.prompts[0]
	text := got["text"].(string)
	infos := provider.AttachedFiles(text)
	if len(infos) != 3 || !strings.HasPrefix(text, "看看\n\n"+provider.AttachedList) || infos[0].Name != "截图 1.png" || !infos[0].Image || infos[1].Image || infos[2].Image {
		t.Fatalf("the session was sent %q (%v)", text, infos)
	}
	for i, f := range infos {
		if data, err := os.ReadFile(f.Path); err != nil || string(data) != string(files[i].Data) {
			t.Errorf("%s: %v", f.Path, err)
		}
	}
	if imgs, _ := got["images"].([]any); len(imgs) != 1 || fmt.Sprint(imgs[0]) != "map[mediaType:image/png path:"+infos[0].Path+"]" {
		t.Fatalf("pictures handed to the plugin: %v", got["images"])
	}

	// The same message again: the same words, and no second copy of the files.
	if _, err := send("看看", res.RequestId, files); err != nil || b.prompts[1]["text"] != text || saved() != 3 {
		t.Fatalf("a retry: %v; %d files", err, saved())
	}
	// Refused on a retry: the first may be in, so its files stay. Refused outright: nothing stays.
	set(func() { b.refuse = "busy" })
	if _, err := send("看看", res.RequestId, files); err == nil || saved() != 3 {
		t.Fatalf("a refused retry: %v; %d files", err, saved())
	}
	if _, err := send("再看", "", files[1:2]); err == nil || saved() != 3 {
		t.Fatalf("a refused message: %v; %d files", err, saved())
	}
	// Out of time, DSH may have it yet: its files stay for it.
	set(func() { b.refuse, b.hang = "", true })
	dshPromptWait = 300 * time.Millisecond
	t.Cleanup(func() { dshPromptWait = 25 * time.Second })
	if _, err := send("还在吗", "aide-slow", files[1:2]); codeOf(err) != connect.CodeDeadlineExceeded || saved() != 4 {
		t.Fatalf("a message DSH was slow to take: %v; %d files", err, saved())
	}
	set(func() { b.hang = false })
	os.RemoveAll(filepath.Join(root, "owners", "aide-slow"))
	dshPromptWait = 25 * time.Second

	// Files alone; and the limits of any message, said before anything is saved.
	if _, err := send("", "", files[1:2]); err != nil || !strings.HasPrefix(b.prompts[2]["text"].(string), provider.AttachedList) {
		t.Fatalf("files alone: %v", err)
	}
	for _, atts := range [][]*sessionv1.Attachment{make([]*sessionv1.Attachment, maxAttachments+1), {{Name: "big.bin", Data: make([]byte, maxAttachmentBytes+1)}}} {
		for i := range atts {
			if atts[i] == nil {
				atts[i] = &sessionv1.Attachment{Name: "f", Data: []byte("x")}
			}
		}
		if _, err := send("x", "", atts); codeOf(err) != connect.CodeInvalidArgument || saved() != 4 {
			t.Errorf("over the limits: %v; %d files", err, saved())
		}
	}

	// Read back: the words with their files, not the list of them, as any session's.
	appendDSHPrompts(t, home, "owners", "/home/alex/app", [][2]string{{res.RequestId, text}})
	read, err := h.n.ReadDSHSession(&machinev1.ReadDSHSessionRequest{SessionId: "owners", Limit: 100})
	if err != nil {
		t.Fatal(err)
	}
	var last *sessionv1.UserMessage
	for _, e := range read.Events {
		if um := e.GetUserMessage(); um != nil {
			last = um
		}
	}
	if len(last.GetAttachments()) != 3 || last.Attachments[1].Name != "notes.txt" || last.Attachments[1].Size != 3 || last.Attachments[1].MediaType != "text/plain" {
		t.Fatalf("read back: %v", last)
	}

	// Kept while DSH has the session; gone a while after it has it no more.
	old := time.Now().Add(-dshFilesKept - time.Hour)
	for _, id := range []string{"owners", "gone"} {
		if err := os.MkdirAll(filepath.Join(root, id), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.Chtimes(filepath.Join(root, id), old, old); err != nil {
			t.Fatal(err)
		}
	}
	pruneDSHFiles(root, home)
	if dirExists(filepath.Join(root, "gone")) || saved() != 4 {
		t.Errorf("after pruning: gone kept %v, %d files", dirExists(filepath.Join(root, "gone")), saved())
	}
}
