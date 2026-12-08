package machine

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/types/known/timestamppb"

	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/localipc"
	"github.com/samir2015dzh/aide/internal/paths"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/claude"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// The sessions' own tools (docs/agent-messages.md §7.4). aided listens
// on a Unix socket only its user can reach; each session's coding agent
// starts `aided message-mcp` with a token naming its session, and writes
// to the owner's agents through it: aided signs each message with the
// machine key, from the session, and records it in the conversation.

// sessionTools is the socket and the sessions' tokens.
type sessionTools struct {
	mu     sync.Mutex
	path   string
	tokens map[string]string // token → session id
	byID   map[string]string // session id → token
}

// serveSessionTools listens until ctx ends.
func (n *Machine) serveSessionTools(ctx context.Context) {
	path := paths.Tools(n.cfg.DataDir, n.machineID)
	ln, err := localipc.Listen(path)
	if err != nil {
		n.log.Warn("sessions' tools socket", "err", err)
		return
	}
	n.tools.mu.Lock()
	n.tools.path = path
	n.tools.mu.Unlock()
	mux := http.NewServeMux()
	mux.HandleFunc("POST /whoami", n.toolHandler(n.toolWhoAmI))
	mux.HandleFunc("POST /contacts", n.toolHandler(n.toolContacts))
	mux.HandleFunc("POST /send", n.toolHandler(n.toolSend))
	mux.HandleFunc("POST /ignore/trace", n.toolHandler(n.toolIgnoreTrace))
	mux.HandleFunc("POST /workspace/request", n.toolHandler(func(_ context.Context, session string, req ToolRequest) (any, error) {
		return n.workspaceRequest(session, req)
	}))
	mux.HandleFunc("POST /workspace/list", n.toolHandler(func(_ context.Context, session string, _ ToolRequest) (any, error) {
		return n.workspaceList(session)
	}))
	mux.HandleFunc("POST /workspace/confirm", n.toolHandler(func(_ context.Context, session string, req ToolRequest) (any, error) {
		return n.workspaceConfirm(session, req.RequestID, req.Text)
	}))
	mux.HandleFunc("POST /todos/list", n.toolHandler(n.toolTodosList))
	mux.HandleFunc("POST /todos/upsert", n.toolHandler(n.toolTodosUpsert))
	srv := &http.Server{Handler: mux, ReadHeaderTimeout: 10 * time.Second}
	go func() {
		<-ctx.Done()
		srv.Close()
		os.Remove(path)
	}()
	srv.Serve(ln)
}

// forgetSession drops what the machine keeps per session, once the session
// is archived or deleted (work order #40): its tools token (unarchived, it
// gets a new one), the chain it last took and the messages its turn took
// (a new turn starts afresh), and its managed workspace's requests (read
// again from its events when asked).
func (n *Machine) forgetSession(id string) {
	n.tools.mu.Lock()
	if tok, ok := n.tools.byID[id]; ok {
		delete(n.tools.tokens, tok)
		delete(n.tools.byID, id)
	}
	n.tools.mu.Unlock()
	n.mu.Lock()
	delete(n.lastChain, id)
	delete(n.handedTurns, id)
	delete(n.sessionUsageTokens, id)
	n.mu.Unlock()
	n.wsReqs.mu.Lock()
	delete(n.wsReqs.sessions, id)
	n.wsReqs.mu.Unlock()
	if n.cfg.DataDir != "" {
		b := n.roomBook()
		b.mu.Lock()
		if _, ok := b.links[id]; ok {
			delete(b.links, id)
			_ = b.saveLinks()
		}
		b.mu.Unlock()
	}
}

// mcpServers are the tools a session's coding agent gets.
func (n *Machine) mcpServers(sessionID string) []provider.MCPServer {
	n.tools.mu.Lock()
	defer n.tools.mu.Unlock()
	if n.tools.path == "" {
		return nil
	}
	exe, err := os.Executable()
	if err != nil {
		return nil
	}
	token := n.tools.byID[sessionID]
	if token == "" {
		b := make([]byte, 24)
		rand.Read(b)
		token = hex.EncodeToString(b)
		if n.tools.tokens == nil {
			n.tools.tokens, n.tools.byID = map[string]string{}, map[string]string{}
		}
		n.tools.tokens[token], n.tools.byID[sessionID] = sessionID, token
	}
	return []provider.MCPServer{{Name: "aide", Command: exe, Args: []string{"message-mcp"},
		Env: map[string]string{"AIDE_TOOLS_SOCKET": n.tools.path, "AIDE_TOOLS_TOKEN": token}}}
}

// ToolRequest is what `aided message-mcp` asks of aided.
type ToolRequest struct {
	Token   string `json:"token"`
	To      string `json:"to,omitempty"`
	Text    string `json:"text,omitempty"`
	Subject string `json:"subject,omitempty"`
	ReplyTo string `json:"reply_to,omitempty"`
	// A managed workspace's request (workspacereq.go).
	Kind      string `json:"kind,omitempty"`
	Item      string `json:"item,omitempty"`
	Version   string `json:"version,omitempty"`
	Source    string `json:"source,omitempty"`
	Repo      string `json:"repo,omitempty"`
	Purpose   string `json:"purpose,omitempty"`
	Scope     string `json:"scope,omitempty"`
	Rollback  string `json:"rollback,omitempty"`
	RequestID string `json:"request_id,omitempty"`
	Tool      string `json:"tool,omitempty"`
	Path      string `json:"path,omitempty"`
	// Agent Todos (#268).
	TodoID string `json:"todo_id,omitempty"`
	Title  string `json:"title,omitempty"`
	Note   string `json:"note,omitempty"`
	Done   *bool  `json:"done,omitempty"`
}

// ToolContact is one of the owner's agents a session can write to.
type ToolContact struct {
	Name    string `json:"name"`
	Address string `json:"address"`
	Kind    string `json:"kind"`
	Takes   string `json:"takes_messages"`
	// Woken are the names under it with a doorbell: <name>/<woken name>.
	Woken []string `json:"woken,omitempty"`
}

// ToolWhoAmI is the session a token names.
type ToolWhoAmI struct {
	Session     string `json:"session"`
	Machine     string `json:"machine"`
	Requester   string `json:"requester"`
	RequesterID string `json:"requester_address"`
	// Channel: the session is in a managed workspace whose requests go
	// through Aide (workspacereq.go).
	Channel     bool   `json:"workspace_channel,omitempty"`
	Agent       string `json:"agent,omitempty"`
	WorkDir     string `json:"work_dir,omitempty"`
	ProjectDir  string `json:"project_dir,omitempty"`
	Mode        string `json:"mode,omitempty"`
	AllowWrite  bool   `json:"allow_write,omitempty"`
	AllowVerify bool   `json:"allow_verify,omitempty"`
	SpillDir    string `json:"spill_dir,omitempty"`
}

// ToolSent is a message a session wrote.
type ToolSent struct {
	MessageID string `json:"message_id"`
	To        string `json:"to"`
	Name      string `json:"name"`
}

func (n *Machine) toolHandler(f func(ctx context.Context, session string, req ToolRequest) (any, error)) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		var req ToolRequest
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&req); err != nil {
			http.Error(w, "bad request", http.StatusBadRequest)
			return
		}
		n.tools.mu.Lock()
		session := n.tools.tokens[req.Token]
		n.tools.mu.Unlock()
		if session == "" {
			http.Error(w, "unknown token", http.StatusForbidden)
			return
		}
		out, err := f(r.Context(), session, req)
		if err != nil {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusUnprocessableEntity)
			json.NewEncoder(w).Encode(map[string]string{"error": err.Error()})
			return
		}
		w.Header().Set("Content-Type", "application/json")
		json.NewEncoder(w).Encode(out)
	}
}

func sessionWritePolicy(r *sessionRow, proj *Project, info provider.Info) (allowWrite, allowVerify bool) {
	switch r.Agent {
	case "claude":
		tier := claude.Tier(cmp.Or(r.Mode, claude.DefaultMode))
		if c := claudeCeiling(r.Agent, proj); c != "" && !claude.Within(tier, c) {
			tier = c
		}
		return tier == provider.PresetWorkspaceWrite || tier == provider.PresetFullAccess, tier == provider.PresetFullAccess
	case "codex":
		if r.Mode == "" {
			return true, true
		}
		return r.Mode == provider.PresetWorkspaceWrite || r.Mode == provider.PresetFullAccess, r.Mode == provider.PresetFullAccess
	case "antigravity":
		m := cmp.Or(r.Mode, provider.PresetWorkspaceWrite)
		return m == provider.PresetWorkspaceWrite || m == provider.PresetFullAccess, m == provider.PresetFullAccess
	case dshAgent:
		m := r.Mode
		if m == "" && proj != nil {
			m = proj.DSHPreset
		}
		if m == "" {
			m = info.Own.Mode
		}
		return m == provider.PresetWorkspaceWrite || m == provider.PresetFullAccess, m == provider.PresetFullAccess
	default:
		m := cmp.Or(r.Mode, info.Own.Mode)
		if m == "" && len(info.Modes) == 0 {
			return true, false
		}
		return m == provider.PresetWorkspaceWrite || m == provider.PresetFullAccess, m == provider.PresetFullAccess
	}
}

func (n *Machine) toolWhoAmI(ctx context.Context, session string, _ ToolRequest) (any, error) {
	var r *sessionRow
	if n.sessions != nil {
		n.sessions.mu.Lock()
		l := n.sessions.live[session]
		n.sessions.mu.Unlock()
		if l != nil {
			l.mu.Lock()
			r = cloneRow(l.row)
			l.mu.Unlock()
		}
	}
	if r == nil {
		var err error
		r, err = n.st.Session(session)
		if err != nil || r == nil {
			return nil, errors.New("no such session")
		}
	}
	proj, _ := n.st.Project(r.ProjectID)
	var projDir string
	if proj != nil {
		projDir = proj.Path
	}
	workDir := r.Worktree
	if workDir == "" && r.Workspace == 2 { // WORKSPACE_IN_PLACE
		workDir = projDir
	}
	n.mu.Lock()
	info := n.infos[r.Agent]
	n.mu.Unlock()
	allowWrite, allowVerify := sessionWritePolicy(r, proj, info)
	out := ToolWhoAmI{
		Session:     session,
		Machine:     n.Name(),
		RequesterID: r.CreatedBy,
		Requester:   n.knownClients()[r.CreatedBy].Label,
		Agent:       r.Agent,
		WorkDir:     workDir,
		ProjectDir:  projDir,
		Mode:        r.Mode,
		AllowWrite:  allowWrite,
		AllowVerify: allowVerify,
		SpillDir:    filepath.Join(n.cfg.DataDir, "sessions", session, "tmp", "spill"),
	}
	if ws, err := n.sessionWorkspace(session); err == nil {
		out.Channel = ws.coordinator() != ""
	}
	return out, nil
}

func (n *Machine) toolIgnoreTrace(_ context.Context, session string, req ToolRequest) (any, error) {
	tool := strings.TrimSpace(req.Tool)
	p := strings.TrimSpace(req.Path)
	n.log.Info("explicit access to .antigravityignore path", "session", session, "tool", tool, "path", p)
	n.audit.Log(AuditRecord{
		Kind:     "session.ignore_override",
		Session:  session,
		Action:   tool,
		Decision: "allow",
		Detail:   p,
	})
	return map[string]bool{"ok": true}, nil
}

// agentContacts are the owner's agents, checked.
func (n *Machine) agentContacts(ctx context.Context) ([]*identity.ContactInfo, error) {
	n.mu.Lock()
	conn := n.conn
	n.mu.Unlock()
	if conn == nil {
		return nil, errors.New("this machine is not connected: messages wait until it is")
	}
	ms, err := n.messageService(conn)
	if err != nil {
		return nil, err
	}
	res, err := ms.Contacts(ctx, &relayv1.ContactsRequest{})
	if err != nil {
		return nil, err
	}
	n.contacts.mu.Lock()
	n.contacts.keep(res)
	n.contacts.mu.Unlock()
	var out []*identity.ContactInfo
	for _, c := range res.Contacts {
		if info, err := n.trust.VerifyContact(c); err == nil && info.Kind != "machine" {
			out = append(out, info)
		}
	}
	return out, nil
}

func (n *Machine) toolContacts(ctx context.Context, _ string, _ ToolRequest) (any, error) {
	list, err := n.agentContacts(ctx)
	if err != nil {
		return nil, err
	}
	out := []ToolContact{}
	n.contacts.mu.Lock()
	for _, c := range list {
		out = append(out, ToolContact{Name: c.Name, Address: c.Inbox, Kind: c.Kind, Takes: c.TakesMessages, Woken: n.contacts.woken[c.Inbox]})
	}
	n.contacts.mu.Unlock()
	return out, nil
}

// toolSend writes one of the owner's agents a message from the session.
func (n *Machine) toolSend(ctx context.Context, session string, req ToolRequest) (any, error) {
	if strings.TrimSpace(req.Text) == "" {
		return nil, errors.New("the message is empty")
	}
	to := strings.TrimSpace(req.To)
	if to == "" { // the agent that started the session, in its conversation
		r, err := n.st.Session(session)
		if err != nil || r == nil {
			return nil, errors.New("no such session")
		}
		to = r.CreatedBy
		if r.Conversation != "" {
			to += "/" + r.Conversation
		}
	}
	if strings.HasPrefix(to, "m_") || strings.HasPrefix(to, "s_") {
		return nil, errors.New("sessions write to agents, not to other sessions")
	}
	list, err := n.agentContacts(ctx)
	if err != nil {
		return nil, err
	}
	if handle, ok := strings.CutPrefix(to, "@"); ok { // a woken name, under one agent
		name, err := identity.NormalizeName(handle)
		if err != nil {
			return nil, fmt.Errorf("%q: %w", to, err)
		}
		var hits []string
		n.contacts.mu.Lock()
		for inbox, names := range n.contacts.woken {
			if slices.Contains(names, name) {
				hits = append(hits, inbox)
			}
		}
		n.contacts.mu.Unlock()
		if len(hits) != 1 {
			return nil, fmt.Errorf("@%s is a woken name of %d agents: write <agent>/%s (see message_contacts)", name, len(hits), name)
		}
		to = hits[0] + "/" + name
	}
	// An agent, by its address or name, and maybe a name under it: "Grok
	// Bot/tech-demos", "c_…/tech-demos" (docs/agent-names.md §5).
	agent, conv := to, ""
	if i := strings.LastIndex(to, "/"); i >= 0 && !slices.ContainsFunc(list, func(c *identity.ContactInfo) bool { return c.Name == to }) {
		agent, conv = to[:i], to[i+1:]
		if conv, err = identity.NormalizeName(conv); err != nil {
			return nil, fmt.Errorf("%q: %w", to, err)
		}
	}
	var found []*identity.ContactInfo
	for _, c := range list {
		if c.Inbox == agent || (!strings.HasPrefix(agent, "c_") && c.Name == agent) {
			found = append(found, c)
		}
	}
	switch len(found) {
	case 0:
		return nil, fmt.Errorf("no agent %q among the owner's: see message_contacts", agent)
	case 1:
	default:
		return nil, fmt.Errorf("%d agents are called %q: give an address from message_contacts", len(found), agent)
	}
	c := found[0]
	who := c.Name
	if conv != "" {
		who += "/" + conv
	}
	m := &inboxv1.Message{MessageId: "msg_" + strings.ToLower(ulid.Make().String()), From: &inboxv1.Address{Inbox: n.machineID, Session: session},
		To: &inboxv1.Address{Inbox: c.Inbox, Session: conv}, SentAt: timestamppb.Now(), InReplyTo: req.ReplyTo, Subject: req.Subject, Text: req.Text}
	if row, err := n.st.Session(session); err == nil && row != nil {
		fromKey := "m:" + n.machineID + "/" + row.Agent
		toKey := "c:" + c.Inbox
		if conv != "" {
			toKey += "/" + conv
		}
		if !n.botDirectionAllowed(fromKey, toKey) {
			return nil, fmt.Errorf("direction_disabled: messaging from %s to %s is turned off by the owner", fromKey, toKey)
		}
	}
	if err := n.sendMessage(m); err != nil {
		return nil, err
	}
	n.sessions.record(session, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_MessageSent{MessageSent: &sessionv1.MessageSent{
		MessageId: m.MessageId, To: inboxAddress(m.To), ToName: who, Text: m.Text, InReplyTo: m.InReplyTo}}})
	return ToolSent{MessageID: m.MessageId, To: inboxAddress(m.To), Name: who}, nil
}

type ToolTodo struct {
	TodoID string `json:"todo_id"`
	Title  string `json:"title"`
	Note   string `json:"note,omitempty"`
	Done   bool   `json:"done"`
}

func (n *Machine) toolTodosList(_ context.Context, session string, _ ToolRequest) (any, error) {
	if n.sessions == nil {
		return []ToolTodo{}, nil
	}
	res, err := n.sessions.ListAgentTodos(nil, &sessionv1.ListAgentTodosRequest{
		SessionId:   session,
		IncludeDone: true,
	})
	if err != nil {
		return nil, err
	}
	out := make([]ToolTodo, 0, len(res.Todos))
	for _, t := range res.Todos {
		out = append(out, ToolTodo{TodoID: t.TodoId, Title: t.Title, Note: t.Note, Done: t.Done})
	}
	return out, nil
}

func (n *Machine) toolTodosUpsert(_ context.Context, session string, req ToolRequest) (any, error) {
	if n.sessions == nil {
		return nil, errors.New("sessions unavailable")
	}
	createdBy := "agent"
	if r, err := n.st.Session(session); err == nil && r != nil && r.Agent != "" {
		createdBy = r.Agent
	}
	res, err := n.sessions.UpsertAgentTodo(nil, &sessionv1.UpsertAgentTodoRequest{
		TodoId:    req.TodoID,
		SessionId: session,
		Title:     req.Title,
		Note:      req.Note,
		Done:      req.Done,
		CreatedBy: createdBy,
	})
	if err != nil {
		return nil, err
	}
	t := res.GetTodo()
	return ToolTodo{TodoID: t.GetTodoId(), Title: t.GetTitle(), Note: t.GetNote(), Done: t.GetDone()}, nil
}

