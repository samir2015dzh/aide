package owner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"sync"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/peer"
	"github.com/samir2015dzh/aide/internal/reason"
)

const (
	kChatCommands = "chat_commands_v1"
	maxPinnedCmds = 3
)

// ListAgentTodos aggregates follow-up todos across all online machines (or a specific
// machine/session) for both the in-session view and the Overview board (工单 #268).
func (o *Owner) ListAgentTodos(ctx context.Context, req *localv1.ListAgentTodosRequest) (*localv1.ListAgentTodosResponse, error) {
	ask := &sessionv1.ListAgentTodosRequest{
		SessionId:   req.GetSessionId(),
		IncludeDone: req.GetIncludeDone(),
	}
	if mid := strings.TrimSpace(req.GetMachineId()); mid != "" {
		res, err := o.machineAgentTodos(ctx, mid, ask)
		if err != nil {
			return &localv1.ListAgentTodosResponse{
				Unreachable: []*localv1.Unreachable{{MachineId: mid, Error: err.Error()}},
			}, nil
		}
		return &localv1.ListAgentTodosResponse{Todos: res.GetTodos()}, nil
	}

	machines, err := o.ListMachines(ctx)
	if err != nil {
		return nil, err
	}
	var mu sync.Mutex
	var out []*sessionv1.AgentTodo
	var unreach []*localv1.Unreachable
	var wg sync.WaitGroup
	for _, m := range machines {
		if !m.Online {
			continue
		}
		wg.Add(1)
		go func(m *localv1.Machine) {
			defer wg.Done()
			res, err := o.machineAgentTodos(ctx, m.MachineId, ask)
			mu.Lock()
			defer mu.Unlock()
			if err != nil {
				unreach = append(unreach, &localv1.Unreachable{
					MachineId:   m.MachineId,
					MachineName: m.MachineName,
					Error:       err.Error(),
				})
				return
			}
			out = append(out, res.GetTodos()...)
		}(m)
	}
	wg.Wait()
	slices.SortFunc(out, func(a, b *sessionv1.AgentTodo) int {
		if a.Done != b.Done {
			if a.Done {
				return 1
			}
			return -1
		}
		return b.CreatedAt.AsTime().Compare(a.CreatedAt.AsTime())
	})
	return &localv1.ListAgentTodosResponse{Todos: out, Unreachable: unreach}, nil
}

func (o *Owner) machineAgentTodos(ctx context.Context, machineID string, ask *sessionv1.ListAgentTodosRequest) (*sessionv1.ListAgentTodosResponse, error) {
	if l := o.local(); l != nil && l.MachineID() == machineID {
		return l.ListAgentTodos(ask)
	}
	n, err := o.machineClient(ctx, machineID)
	if err != nil {
		return nil, err
	}
	return n.Session.ListAgentTodos(ctx, ask)
}

func (o *Owner) UpsertAgentTodo(ctx context.Context, req *localv1.UpsertAgentTodoRequest) (*sessionv1.UpsertAgentTodoResponse, error) {
	if req == nil || req.Todo == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("todo is required"))
	}
	mid := strings.TrimSpace(req.MachineId)
	if mid == "" && req.Todo.SessionId != "" {
		if s, err := o.getSession(ctx, req.Todo.SessionId); err == nil && s != nil {
			mid = s.MachineId
		}
	}
	if mid == "" {
		if l := o.local(); l != nil {
			mid = l.MachineID()
		}
	}
	if mid == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("machine_id is required"))
	}
	if l := o.local(); l != nil && l.MachineID() == mid {
		return l.UpsertAgentTodo(req.Todo)
	}
	n, err := o.machineClient(ctx, mid)
	if err != nil {
		return nil, err
	}
	return n.Session.UpsertAgentTodo(ctx, req.Todo)
}

func (o *Owner) DeleteAgentTodo(ctx context.Context, req *localv1.DeleteAgentTodoRequest) (*sessionv1.DeleteAgentTodoResponse, error) {
	mid := strings.TrimSpace(req.GetMachineId())
	if mid == "" {
		if l := o.local(); l != nil {
			mid = l.MachineID()
		}
	}
	if mid == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("machine_id is required"))
	}
	if l := o.local(); l != nil && l.MachineID() == mid {
		return l.DeleteAgentTodo(req.GetTodoId())
	}
	n, err := o.machineClient(ctx, mid)
	if err != nil {
		return nil, err
	}
	return n.Session.DeleteAgentTodo(ctx, &sessionv1.DeleteAgentTodoRequest{TodoId: req.GetTodoId()})
}

// RunMiniAssistant runs an out-of-band lightweight Explain/Translate turn on the
// target machine without mutating the main session (工单 #268).
func (o *Owner) RunMiniAssistant(ctx context.Context, req *localv1.RunMiniAssistantRequest) (*machinev1.RunMiniAssistantResponse, error) {
	mid := strings.TrimSpace(req.GetMachineId())
	if mid == "" && req.GetSessionId() != "" {
		if s, err := o.getSession(ctx, req.GetSessionId()); err == nil && s != nil {
			mid = s.MachineId
		}
	}
	if mid == "" {
		if l := o.local(); l != nil {
			mid = l.MachineID()
		} else if machines, err := o.roomMachines(ctx); err == nil && len(machines) > 0 {
			mid = machines[0].MachineId
		}
	}
	if mid == "" {
		return nil, reason.New(connect.CodeUnavailable, "no_machine_online", "no online machine available for mini assistant")
	}
	ask := &machinev1.RunMiniAssistantRequest{
		SessionId:      req.GetSessionId(),
		Action:         req.GetAction(),
		SelectedText:   req.GetSelectedText(),
		TargetLanguage: req.GetTargetLanguage(),
		ContextExcerpt: req.GetContextExcerpt(),
	}
	return onDSHMachine(ctx, o, mid,
		func(l *machine.Local) (*machinev1.RunMiniAssistantResponse, error) {
			return l.RunMiniAssistant(ctx, ask)
		},
		func(n *peer.Machine) (*machinev1.RunMiniAssistantResponse, error) {
			return n.Admin.RunMiniAssistant(ctx, ask)
		})
}

// Chat Commands: named prompt presets searchable in the composer, with up to 3 pinned (工单 #268).
func (o *Owner) loadChatCommandsLocked() []*localv1.ChatCommand {
	raw, err := o.st.get(kChatCommands)
	if err != nil || len(raw) == 0 {
		return nil
	}
	var encoded [][]byte
	if json.Unmarshal(raw, &encoded) != nil {
		return nil
	}
	out := make([]*localv1.ChatCommand, 0, len(encoded))
	for _, b := range encoded {
		c := &localv1.ChatCommand{}
		if proto.Unmarshal(b, c) == nil && c.CommandId != "" {
			out = append(out, c)
		}
	}
	return out
}

func (o *Owner) saveChatCommandsLocked(list []*localv1.ChatCommand) error {
	encoded := make([][]byte, 0, len(list))
	for _, c := range list {
		b, err := proto.Marshal(c)
		if err != nil {
			return err
		}
		encoded = append(encoded, b)
	}
	raw, err := json.Marshal(encoded)
	if err != nil {
		return err
	}
	return o.st.set(kChatCommands, raw)
}

func (o *Owner) ListChatCommands(req *localv1.ListChatCommandsRequest) (*localv1.ListChatCommandsResponse, error) {
	o.cmdMu.Lock()
	all := o.loadChatCommandsLocked()
	o.cmdMu.Unlock()

	projectID := strings.TrimSpace(req.GetProjectId())
	var out []*localv1.ChatCommand
	for _, c := range all {
		if projectID != "" && c.ProjectId != "" && c.ProjectId != projectID {
			continue
		}
		out = append(out, proto.Clone(c).(*localv1.ChatCommand))
	}
	slices.SortFunc(out, func(a, b *localv1.ChatCommand) int {
		if a.Pinned != b.Pinned {
			if a.Pinned {
				return -1
			}
			return 1
		}
		if a.Pinned && a.PinOrder != b.PinOrder {
			if a.PinOrder < b.PinOrder {
				return -1
			}
			return 1
		}
		return strings.Compare(strings.ToLower(a.Name), strings.ToLower(b.Name))
	})
	return &localv1.ListChatCommandsResponse{Commands: out}, nil
}

func (o *Owner) SaveChatCommand(req *localv1.SaveChatCommandRequest) (*localv1.ChatCommand, error) {
	if req == nil || req.Command == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("command is required"))
	}
	cmd := proto.Clone(req.Command).(*localv1.ChatCommand)
	cmd.Name = strings.TrimSpace(strings.TrimPrefix(cmd.Name, "/"))
	cmd.Prompt = strings.TrimSpace(cmd.Prompt)
	if cmd.Name == "" || cmd.Prompt == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("command name and prompt are required"))
	}
	cmd.UpdatedAt = timestamppb.Now()

	o.cmdMu.Lock()
	defer o.cmdMu.Unlock()
	all := o.loadChatCommandsLocked()

	if cmd.CommandId == "" {
		cmd.CommandId = "cmd_" + strings.ToLower(ulid.Make().String())
	}

	// Enforce maximum of 3 pinned commands (工单 #268).
	if cmd.Pinned {
		pinnedCount := 0
		for _, c := range all {
			if c.CommandId != cmd.CommandId && c.Pinned {
				pinnedCount++
			}
		}
		if pinnedCount >= maxPinnedCmds {
			return nil, reason.New(connect.CodeFailedPrecondition, "chat_command_pin_limit",
				fmt.Sprintf("at most %d chat commands can be pinned above the composer; unpin one first", maxPinnedCmds))
		}
		if cmd.PinOrder == 0 {
			cmd.PinOrder = uint32(pinnedCount + 1)
		}
	}

	replaced := false
	for i, c := range all {
		if c.CommandId == cmd.CommandId {
			all[i] = cmd
			replaced = true
			break
		}
	}
	if !replaced {
		all = append(all, cmd)
	}
	if err := o.saveChatCommandsLocked(all); err != nil {
		return nil, err
	}
	return cmd, nil
}

func (o *Owner) DeleteChatCommand(id string) error {
	id = strings.TrimSpace(id)
	if id == "" {
		return connect.NewError(connect.CodeInvalidArgument, errors.New("command_id is required"))
	}
	o.cmdMu.Lock()
	defer o.cmdMu.Unlock()
	all := o.loadChatCommandsLocked()
	kept := slices.DeleteFunc(all, func(c *localv1.ChatCommand) bool { return c.CommandId == id })
	return o.saveChatCommandsLocked(kept)
}
