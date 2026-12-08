package machine

import (
	"encoding/json"
	"slices"
	"strings"
	"sync"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

const kAgentTodosKey = "agent_todos_v1"

type agentTodoStore struct {
	mu sync.Mutex
}

func (s *Sessions) loadAgentTodosLocked() []*sessionv1.AgentTodo {
	if s == nil || s.st == nil {
		return nil
	}
	raw, err := s.st.Get(kAgentTodosKey)
	if err != nil || len(raw) == 0 {
		return nil
	}
	var encoded [][]byte
	if json.Unmarshal(raw, &encoded) != nil {
		return nil
	}
	out := make([]*sessionv1.AgentTodo, 0, len(encoded))
	for _, b := range encoded {
		t := &sessionv1.AgentTodo{}
		if proto.Unmarshal(b, t) == nil && t.TodoId != "" {
			out = append(out, t)
		}
	}
	return out
}

func (s *Sessions) saveAgentTodosLocked(list []*sessionv1.AgentTodo) error {
	encoded := make([][]byte, 0, len(list))
	for _, t := range list {
		b, err := proto.Marshal(t)
		if err != nil {
			return err
		}
		encoded = append(encoded, b)
	}
	raw, err := json.Marshal(encoded)
	if err != nil {
		return err
	}
	return s.st.Set(kAgentTodosKey, raw)
}

// ListAgentTodos returns agent-created follow-up todos on this machine,
// optionally filtered by session_id and completion state (工单 #268).
func (s *Sessions) ListAgentTodos(p *Principal, req *sessionv1.ListAgentTodosRequest) (*sessionv1.ListAgentTodosResponse, error) {
	s.todos.mu.Lock()
	all := s.loadAgentTodosLocked()
	s.todos.mu.Unlock()

	filterSession := strings.TrimSpace(req.GetSessionId())
	includeDone := req.GetIncludeDone()
	var out []*sessionv1.AgentTodo
	for _, t := range all {
		if filterSession != "" && t.SessionId != filterSession {
			continue
		}
		if !includeDone && t.Done {
			continue
		}
		if t.SessionId != "" && p != nil && p.Kind == PrincipalClient {
			if r, err := s.st.Session(t.SessionId); err != nil || r == nil || !s.canRead(p, r) {
				continue
			}
		}
		cp := proto.Clone(t).(*sessionv1.AgentTodo)
		cp.MachineId = s.machineID
		out = append(out, cp)
	}
	slices.SortFunc(out, func(a, b *sessionv1.AgentTodo) int {
		if a.Done != b.Done {
			if a.Done {
				return 1
			}
			return -1
		}
		return b.CreatedAt.AsTime().Compare(a.CreatedAt.AsTime())
	})
	return &sessionv1.ListAgentTodosResponse{Todos: out}, nil
}

// UpsertAgentTodo creates or updates a follow-up todo and emits an in-place
// AgentTodoEvent on the source session so the owner sees it immediately (工单 #268).
func (s *Sessions) UpsertAgentTodo(p *Principal, req *sessionv1.UpsertAgentTodoRequest) (*sessionv1.UpsertAgentTodoResponse, error) {
	if req == nil {
		return nil, cerr(connect.CodeInvalidArgument, "todo request is required")
	}
	s.todos.mu.Lock()
	all := s.loadAgentTodosLocked()

	var target *sessionv1.AgentTodo
	action := "created"
	if id := strings.TrimSpace(req.TodoId); id != "" {
		for _, item := range all {
			if item.TodoId == id {
				target = item
				break
			}
		}
	}
	if target == nil {
		title := strings.TrimSpace(req.Title)
		if title == "" {
			s.todos.mu.Unlock()
			return nil, cerr(connect.CodeInvalidArgument, "todo title is required")
		}
		sessionTitle := ""
		if req.SessionId != "" {
			if r, err := s.st.Session(req.SessionId); err == nil && r != nil {
				sessionTitle = r.Title
			}
		}
		createdBy := strings.TrimSpace(req.CreatedBy)
		if createdBy == "" && p != nil {
			createdBy = p.ID()
		}
		target = &sessionv1.AgentTodo{
			TodoId:       newID("todo_"),
			SessionId:    strings.TrimSpace(req.SessionId),
			MachineId:    s.machineID,
			SessionTitle: sessionTitle,
			Title:        title,
			Note:         strings.TrimSpace(req.Note),
			CreatedBy:    createdBy,
			CreatedAt:    timestamppb.Now(),
		}
		if req.Done != nil && *req.Done {
			target.Done = true
			target.DoneAt = timestamppb.Now()
		}
		all = append(all, target)
	} else {
		if t := strings.TrimSpace(req.Title); t != "" {
			target.Title = t
		}
		if req.Note != "" {
			target.Note = strings.TrimSpace(req.Note)
		}
		if req.Done != nil {
			if *req.Done && !target.Done {
				target.Done = true
				target.DoneAt = timestamppb.Now()
				action = "completed"
			} else if !*req.Done && target.Done {
				target.Done = false
				target.DoneAt = nil
				action = "reopened"
			} else {
				action = "updated"
			}
		} else {
			action = "updated"
		}
	}
	if err := s.saveAgentTodosLocked(all); err != nil {
		s.todos.mu.Unlock()
		return nil, err
	}
	cp := proto.Clone(target).(*sessionv1.AgentTodo)
	s.todos.mu.Unlock()

	if cp.SessionId != "" {
		s.record(cp.SessionId, &sessionv1.SessionEvent{
			Kind: &sessionv1.SessionEvent_AgentTodo{
				AgentTodo: &sessionv1.AgentTodoEvent{
					Action: action,
					Todo:   cp,
				},
			},
		})
	}
	return &sessionv1.UpsertAgentTodoResponse{Todo: cp}, nil
}

// DeleteAgentTodo removes a todo item and records a deletion event on its source session (工单 #268).
func (s *Sessions) DeleteAgentTodo(p *Principal, id string) error {
	id = strings.TrimSpace(id)
	if id == "" {
		return cerr(connect.CodeInvalidArgument, "todo_id is required")
	}
	s.todos.mu.Lock()
	all := s.loadAgentTodosLocked()
	var removed *sessionv1.AgentTodo
	kept := make([]*sessionv1.AgentTodo, 0, len(all))
	for _, item := range all {
		if item.TodoId == id {
			removed = item
			continue
		}
		kept = append(kept, item)
	}
	if removed == nil {
		s.todos.mu.Unlock()
		return cerr(connect.CodeNotFound, "todo %s not found", id)
	}
	err := s.saveAgentTodosLocked(kept)
	s.todos.mu.Unlock()
	if err != nil {
		return err
	}
	if removed.SessionId != "" {
		s.record(removed.SessionId, &sessionv1.SessionEvent{
			Kind: &sessionv1.SessionEvent_AgentTodo{
				AgentTodo: &sessionv1.AgentTodoEvent{
					Action: "deleted",
					Todo:   removed,
				},
			},
		})
	}
	return nil
}
