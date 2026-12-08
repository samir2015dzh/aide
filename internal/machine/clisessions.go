package machine

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// ListCLISessions discovers terminal CLI sessions for Claude Code (bare CLI
// JSONL under ~/.claude/projects/*/*.jsonl) and Codex CLI (~/.codex/sessions/
// YYYY/MM/DD/rollout-*.jsonl) so the owner can import them into Aide (工单 #266).
func (n *Machine) ListCLISessions(req *machinev1.ListCLISessionsRequest) (*machinev1.ListCLISessionsResponse, error) {
	filter := strings.ToLower(strings.TrimSpace(req.GetAgent()))
	projects, _ := n.st.Projects()
	byRef := map[string]string{}
	_ = n.st.EachSession("1", nil, func(r *sessionRow) bool {
		if r.ProviderRef != "" {
			byRef[r.Agent+":"+r.ProviderRef] = r.ID
		}
		return true
	})

	var out []*machinev1.CLISession
	if filter == "" || filter == "claude" {
		out = append(out, scanClaudeCLISessions(projects, byRef)...)
	}
	if filter == "" || filter == "codex" {
		out = append(out, scanCodexCLISessions(projects, byRef)...)
	}
	slices.SortFunc(out, func(a, b *machinev1.CLISession) int {
		return b.UpdatedAt.AsTime().Compare(a.UpdatedAt.AsTime())
	})
	if len(out) > 200 {
		out = out[:200]
	}
	return &machinev1.ListCLISessionsResponse{Sessions: out}, nil
}

// ImportCLISession imports a terminal Claude Code or Codex CLI session into Aide
// preserving its native provider_session_ref and prior transcript events (工单 #266).
func (n *Machine) ImportCLISession(ctx context.Context, p *Principal, req *machinev1.ImportCLISessionRequest) (*machinev1.ImportCLISessionResponse, error) {
	agent := strings.ToLower(strings.TrimSpace(req.GetAgent()))
	if agent != "claude" && agent != "codex" {
		return nil, cerr(connect.CodeInvalidArgument, "CLI session import supports claude or codex (got %q)", agent)
	}
	sid := strings.TrimSpace(req.GetSessionId())
	if sid == "" {
		return nil, cerr(connect.CodeInvalidArgument, "session_id is required")
	}
	listed, err := n.ListCLISessions(&machinev1.ListCLISessionsRequest{Agent: agent})
	if err != nil {
		return nil, err
	}
	var found *machinev1.CLISession
	for _, s := range listed.Sessions {
		if s.SessionId == sid {
			found = s
			break
		}
	}
	if found == nil {
		return nil, cerr(connect.CodeNotFound, "%s CLI session %q not found on this machine", agent, sid)
	}
	if found.ImportedSessionId != "" {
		if existing, err := n.sessions.Get(p, found.ImportedSessionId); err == nil {
			return &machinev1.ImportCLISessionResponse{Session: existing, Existed: true}, nil
		}
	}

	projectID := strings.TrimSpace(req.GetProjectId())
	if projectID == "" {
		projectID = found.ProjectId
	}
	if projectID == "" && found.Cwd != "" {
		// Ensure an in-place project exists or match existing project.
		projects, _ := n.st.Projects()
		for _, pr := range projects {
			if samePath(pr.Path, found.Cwd) {
				projectID = pr.ID
				break
			}
		}
		if projectID == "" {
			// Register a temporary/in-place project for the imported CLI folder.
			baseName := filepath.Base(found.Cwd)
			if baseName == "" || baseName == "." || baseName == "/" {
				baseName = "cli-import"
			}
			pid := uniqueProjectID(projects, baseName)
			pr := Project{
				ID:        pid,
				Path:      found.Cwd,
				Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE,
				Name:      baseName,
			}
			if err := n.st.PutProject(pr); err == nil {
				projectID = pid
			}
		}
	}
	if projectID == "" {
		return nil, cerr(connect.CodeFailedPrecondition, "select a project for imported CLI session %s", sid)
	}

	// Read prior transcript messages from the CLI JSONL file so history is continuous in Aide.
	priorEvents := readCLITranscriptEvents(agent, found.SourcePath)

	id := newID("s_" + n.machineID + "_")
	now := time.Now()
	worktree := found.Cwd
	if pr, err := n.st.Project(projectID); err == nil && pr != nil && worktree == "" {
		worktree = pr.Path
	}
	row := &sessionRow{
		ID:          id,
		ProjectID:   projectID,
		Agent:       agent,
		Status:      sessionv1.SessionStatus_SESSION_STATUS_IDLE,
		CreatedBy:   p.ID(),
		ProviderRef: sid,
		Title:       cmpOr(found.Title, fmt.Sprintf("%s CLI (%s)", agent, sid[:min(8, len(sid))])),
		Worktree:    worktree,
		Workspace:   identityv1.Workspace_WORKSPACE_IN_PLACE,
		CreatedAt:   now,
		UpdatedAt:   now,
		Progress: &sessionv1.SessionProgress{
			TurnCount: found.TurnCount,
		},
	}
	if err := n.sessions.w.sync(writeOp{row: cloneRow(row)}); err != nil {
		return nil, err
	}
	l := &live{
		id:        id,
		row:       row,
		turn:      found.TurnCount,
		idleSince: now,
		subs:      map[chan *sessionv1.SessionEvent]bool{},
		followers: map[chan *sessionv1.SessionEvent]string{},
		tools:     map[string]string{},
	}
	n.sessions.mu.Lock()
	n.sessions.live[id] = l
	n.sessions.mu.Unlock()
	n.sessions.count(row.Status, 1)

	for _, ev := range priorEvents {
		n.sessions.emit(l, ev)
	}
	_ = n.sessions.w.sync(writeOp{})
	n.sessions.changed(id)

	if prompt := strings.TrimSpace(req.GetPrompt()); prompt != "" {
		sess, err := n.sessions.Send(ctx, p, id, prompt, nil)
		if err != nil {
			return nil, err
		}
		return &machinev1.ImportCLISessionResponse{Session: sess, Existed: false}, nil
	}
	sess, err := n.sessions.Get(p, id)
	if err != nil {
		return nil, err
	}
	return &machinev1.ImportCLISessionResponse{Session: sess, Existed: false}, nil
}

func scanClaudeCLISessions(projects []Project, byRef map[string]string) []*machinev1.CLISession {
	root := strings.TrimSpace(os.Getenv("CLAUDE_CONFIG_DIR"))
	if root == "" {
		home, _ := os.UserHomeDir()
		if home == "" {
			return nil
		}
		root = filepath.Join(home, ".claude")
	}
	projDir := filepath.Join(root, "projects")
	dirs, err := os.ReadDir(projDir)
	if err != nil {
		return nil
	}
	var out []*machinev1.CLISession
	for _, d := range dirs {
		if !d.IsDir() {
			continue
		}
		entries, err := os.ReadDir(filepath.Join(projDir, d.Name()))
		if err != nil {
			continue
		}
		for _, f := range entries {
			if f.IsDir() || !strings.HasSuffix(f.Name(), ".jsonl") {
				continue
			}
			full := filepath.Join(projDir, d.Name(), f.Name())
			fi, err := f.Info()
			if err != nil {
				continue
			}
			sid := strings.TrimSuffix(f.Name(), ".jsonl")
			title, cwd, turns := parseClaudeJSONLMeta(full)
			if turns == 0 && title == "" {
				continue
			}
			out = append(out, &machinev1.CLISession{
				SessionId:         sid,
				Agent:             "claude",
				Title:             cmpOr(title, sid),
				Cwd:               cwd,
				ProjectId:         matchProjectID(projects, cwd),
				UpdatedAt:         timestamppb.New(fi.ModTime()),
				TurnCount:         turns,
				SourcePath:        full,
				ImportedSessionId: byRef["claude:"+sid],
			})
		}
	}
	return out
}

func scanCodexCLISessions(projects []Project, byRef map[string]string) []*machinev1.CLISession {
	root := strings.TrimSpace(os.Getenv("CODEX_HOME"))
	if root == "" {
		home, _ := os.UserHomeDir()
		if home == "" {
			return nil
		}
		root = filepath.Join(home, ".codex")
	}
	titles := readCodexSessionIndex(filepath.Join(root, "session_index.jsonl"))
	sessionsRoot := filepath.Join(root, "sessions")
	var out []*machinev1.CLISession
	_ = filepath.WalkDir(sessionsRoot, func(p string, d os.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return nil
		}
		name := d.Name()
		if !strings.HasPrefix(name, "rollout-") || !strings.HasSuffix(name, ".jsonl") {
			return nil
		}
		fi, err := d.Info()
		if err != nil {
			return nil
		}
		sid, cwd, title, turns := parseCodexJSONLMeta(p)
		if sid == "" {
			return nil
		}
		if idxTitle := titles[sid]; idxTitle != "" {
			title = idxTitle
		}
		out = append(out, &machinev1.CLISession{
			SessionId:         sid,
			Agent:             "codex",
			Title:             cmpOr(title, sid),
			Cwd:               cwd,
			ProjectId:         matchProjectID(projects, cwd),
			UpdatedAt:         timestamppb.New(fi.ModTime()),
			TurnCount:         turns,
			SourcePath:        p,
			ImportedSessionId: byRef["codex:"+sid],
		})
		return nil
	})
	return out
}

func parseClaudeJSONLMeta(path string) (title, cwd string, turns uint32) {
	f, err := os.Open(path)
	if err != nil {
		return "", "", 0
	}
	defer f.Close()
	sc := bufio.NewScanner(f)
	sc.Buffer(make([]byte, 64<<10), 4<<20)
	for sc.Scan() {
		var rec map[string]any
		if json.Unmarshal(sc.Bytes(), &rec) != nil {
			continue
		}
		if cwd == "" {
			if c, ok := rec["cwd"].(string); ok && c != "" {
				cwd = c
			}
		}
		typ, _ := rec["type"].(string)
		switch typ {
		case "custom-title", "ai-title", "summary":
			if t := cliFirstStr(rec, "customTitle", "title", "summary"); t != "" {
				title = t
			}
		case "user":
			turns++
			if title == "" {
				if msg, ok := rec["message"].(map[string]any); ok {
					title = clipLine(extractMessageContentText(msg["content"]), 80)
				}
			}
		}
	}
	return title, cwd, turns
}

func parseCodexJSONLMeta(path string) (sid, cwd, title string, turns uint32) {
	f, err := os.Open(path)
	if err != nil {
		return "", "", "", 0
	}
	defer f.Close()
	sc := bufio.NewScanner(f)
	sc.Buffer(make([]byte, 64<<10), 4<<20)
	for sc.Scan() {
		var rec struct {
			Type    string         `json:"type"`
			Payload map[string]any `json:"payload"`
		}
		if json.Unmarshal(sc.Bytes(), &rec) != nil {
			continue
		}
		switch rec.Type {
		case "session_meta":
			if id, _ := rec.Payload["id"].(string); id != "" {
				sid = id
			}
			if c, _ := rec.Payload["cwd"].(string); c != "" {
				cwd = c
			}
		case "event_msg", "response_item":
			role, _ := rec.Payload["role"].(string)
			msgType, _ := rec.Payload["type"].(string)
			if role == "user" || msgType == "user_message" {
				turns++
				if title == "" {
					if txt := extractMessageContentText(rec.Payload["content"]); txt != "" {
						title = clipLine(txt, 80)
					} else if txt, _ := rec.Payload["message"].(string); txt != "" {
						title = clipLine(txt, 80)
					}
				}
			}
		}
	}
	return sid, cwd, title, turns
}

func readCodexSessionIndex(path string) map[string]string {
	out := map[string]string{}
	f, err := os.Open(path)
	if err != nil {
		return out
	}
	defer f.Close()
	sc := bufio.NewScanner(f)
	for sc.Scan() {
		var row struct {
			ID    string `json:"id"`
			Title string `json:"title"`
		}
		if json.Unmarshal(sc.Bytes(), &row) == nil && row.ID != "" && row.Title != "" {
			out[row.ID] = row.Title
		}
	}
	return out
}

func readCLITranscriptEvents(agent, path string) []*sessionv1.SessionEvent {
	f, err := os.Open(path)
	if err != nil {
		return nil
	}
	defer f.Close()
	var events []*sessionv1.SessionEvent
	sc := bufio.NewScanner(f)
	sc.Buffer(make([]byte, 64<<10), 4<<20)
	for sc.Scan() {
		var rec map[string]any
		if json.Unmarshal(sc.Bytes(), &rec) != nil {
			continue
		}
		switch agent {
		case "claude":
			typ, _ := rec["type"].(string)
			msg, _ := rec["message"].(map[string]any)
			txt := extractMessageContentText(msg["content"])
			if txt == "" {
				continue
			}
			if typ == "user" {
				events = append(events, &sessionv1.SessionEvent{
					Kind: &sessionv1.SessionEvent_UserMessage{UserMessage: &sessionv1.UserMessage{Text: txt, From: "owner"}},
				})
			} else if typ == "assistant" {
				events = append(events, &sessionv1.SessionEvent{
					Kind: &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: txt}},
				})
			}
		case "codex":
			payload, _ := rec["payload"].(map[string]any)
			role, _ := payload["role"].(string)
			msgType, _ := payload["type"].(string)
			txt := extractMessageContentText(payload["content"])
			if txt == "" {
				txt, _ = payload["message"].(string)
			}
			txt = strings.TrimSpace(txt)
			if txt == "" {
				continue
			}
			if role == "user" || msgType == "user_message" {
				events = append(events, &sessionv1.SessionEvent{
					Kind: &sessionv1.SessionEvent_UserMessage{UserMessage: &sessionv1.UserMessage{Text: txt, From: "owner"}},
				})
			} else if role == "assistant" || msgType == "agent_message" {
				events = append(events, &sessionv1.SessionEvent{
					Kind: &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: txt}},
				})
			}
		}
	}
	return events
}

func extractMessageContentText(v any) string {
	switch c := v.(type) {
	case string:
		return strings.TrimSpace(c)
	case []any:
		var parts []string
		for _, item := range c {
			m, ok := item.(map[string]any)
			if !ok {
				continue
			}
			if t, ok := m["text"].(string); ok && strings.TrimSpace(t) != "" {
				parts = append(parts, strings.TrimSpace(t))
			}
		}
		return strings.Join(parts, "\n")
	}
	return ""
}

func cliFirstStr(m map[string]any, keys ...string) string {
	for _, k := range keys {
		if s, ok := m[k].(string); ok && strings.TrimSpace(s) != "" {
			return strings.TrimSpace(s)
		}
	}
	return ""
}

func matchProjectID(projects []Project, cwd string) string {
	if cwd == "" {
		return ""
	}
	for _, pr := range projects {
		if samePath(pr.Path, cwd) {
			return pr.ID
		}
	}
	return ""
}

func uniqueProjectID(projects []Project, base string) string {
	used := map[string]bool{}
	for _, p := range projects {
		used[p.ID] = true
	}
	if !used[base] {
		return base
	}
	for i := 2; i < 1000; i++ {
		cand := fmt.Sprintf("%s-%d", base, i)
		if !used[cand] {
			return cand
		}
	}
	return newID("proj_")
}
