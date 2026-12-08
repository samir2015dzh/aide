package owner

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

const (
	kWorkflows          = "workflows_v1"
	kWorkflowRuns       = "workflow_runs_v1"
	kWorkflowWatchFires = "workflow_watch_fires_v1"
	maxWorkflowRuns     = 50
)

// Team work visual workflow canvas engine (工单 #260 Phase 1 & Phase 2).
// All cross-machine session dispatch and monitoring runs strictly over Aide's self-hosted relay.

func (o *Owner) loadWorkflowsLocked() []*localv1.Workflow {
	raw, err := o.st.get(kWorkflows)
	if err != nil || len(raw) == 0 {
		return nil
	}
	var encoded [][]byte
	if json.Unmarshal(raw, &encoded) != nil {
		return nil
	}
	out := make([]*localv1.Workflow, 0, len(encoded))
	for _, b := range encoded {
		w := &localv1.Workflow{}
		if proto.Unmarshal(b, w) == nil && w.WorkflowId != "" {
			out = append(out, w)
		}
	}
	return out
}

func (o *Owner) saveWorkflowsLocked(list []*localv1.Workflow) error {
	encoded := make([][]byte, 0, len(list))
	for _, w := range list {
		b, err := proto.Marshal(w)
		if err != nil {
			return err
		}
		encoded = append(encoded, b)
	}
	raw, err := json.Marshal(encoded)
	if err != nil {
		return err
	}
	return o.st.set(kWorkflows, raw)
}

func (o *Owner) loadWorkflowRunsLocked() []*localv1.WorkflowRun {
	raw, err := o.st.get(kWorkflowRuns)
	if err != nil || len(raw) == 0 {
		return nil
	}
	var encoded [][]byte
	if json.Unmarshal(raw, &encoded) != nil {
		return nil
	}
	out := make([]*localv1.WorkflowRun, 0, len(encoded))
	for _, b := range encoded {
		r := &localv1.WorkflowRun{}
		if proto.Unmarshal(b, r) == nil && r.RunId != "" {
			out = append(out, r)
		}
	}
	return out
}

func (o *Owner) saveWorkflowRunsLocked(list []*localv1.WorkflowRun) error {
	if len(list) > maxWorkflowRuns {
		list = list[len(list)-maxWorkflowRuns:]
	}
	encoded := make([][]byte, 0, len(list))
	for _, r := range list {
		b, err := proto.Marshal(r)
		if err != nil {
			return err
		}
		encoded = append(encoded, b)
	}
	raw, err := json.Marshal(encoded)
	if err != nil {
		return err
	}
	return o.st.set(kWorkflowRuns, raw)
}

func (o *Owner) upsertWorkflowRunLocked(run *localv1.WorkflowRun) {
	all := o.loadWorkflowRunsLocked()
	cp := proto.Clone(run).(*localv1.WorkflowRun)
	found := false
	for i, r := range all {
		if r.RunId == cp.RunId {
			all[i] = cp
			found = true
			break
		}
	}
	if !found {
		all = append(all, cp)
	}
	_ = o.saveWorkflowRunsLocked(all)
}

func (o *Owner) ListWorkflows() (*localv1.ListWorkflowsResponse, error) {
	o.wfMu.Lock()
	all := o.loadWorkflowsLocked()
	o.wfMu.Unlock()
	slices.SortFunc(all, func(a, b *localv1.Workflow) int {
		return b.UpdatedAt.AsTime().Compare(a.UpdatedAt.AsTime())
	})
	return &localv1.ListWorkflowsResponse{Workflows: all}, nil
}

func (o *Owner) GetWorkflow(id string) (*localv1.Workflow, error) {
	o.wfMu.Lock()
	all := o.loadWorkflowsLocked()
	o.wfMu.Unlock()
	for _, w := range all {
		if w.WorkflowId == id {
			return w, nil
		}
	}
	return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("workflow %q not found", id))
}

func (o *Owner) SaveWorkflow(req *localv1.SaveWorkflowRequest) (*localv1.Workflow, error) {
	if req == nil || req.Workflow == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("workflow is required"))
	}
	wf := proto.Clone(req.Workflow).(*localv1.Workflow)
	wf.Name = strings.TrimSpace(wf.Name)
	if wf.Name == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("workflow name is required"))
	}
	now := timestamppb.Now()
	if wf.WorkflowId == "" {
		wf.WorkflowId = "wf_" + strings.ToLower(ulid.Make().String())
		wf.CreatedAt = now
	}
	wf.UpdatedAt = now
	for i, n := range wf.Nodes {
		if n.NodeId == "" {
			n.NodeId = fmt.Sprintf("node_%d_%s", i+1, strings.ToLower(ulid.Make().String())[:6])
		}
		if n.BotKey == "" && n.MachineId != "" && n.Agent != "" {
			n.BotKey = "m:" + n.MachineId + "/" + n.Agent
		}
	}
	for i, e := range wf.Edges {
		if e.EdgeId == "" {
			e.EdgeId = fmt.Sprintf("edge_%d_%s", i+1, strings.ToLower(ulid.Make().String())[:6])
		}
		if e.Kind == localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_UNSPECIFIED {
			e.Kind = localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_HANDOFF
		}
		if e.TriggerMode == localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_UNSPECIFIED {
			e.TriggerMode = localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_MANUAL
		}
		if e.Kind == localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_MERGE && e.MergePolicy == localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_UNSPECIFIED {
			e.MergePolicy = localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ALL
		}
		if e.Kind == localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_REVIEW_LOOP && e.MaxIterations == 0 {
			e.MaxIterations = 3
		}
	}

	o.wfMu.Lock()
	defer o.wfMu.Unlock()
	all := o.loadWorkflowsLocked()
	replaced := false
	for i, existing := range all {
		if existing.WorkflowId == wf.WorkflowId {
			if wf.CreatedAt == nil {
				wf.CreatedAt = existing.CreatedAt
			}
			if wf.LastRunId == "" {
				wf.LastRunId = existing.LastRunId
			}
			all[i] = wf
			replaced = true
			break
		}
	}
	if !replaced {
		all = append(all, wf)
	}
	if err := o.saveWorkflowsLocked(all); err != nil {
		return nil, err
	}
	return wf, nil
}

func (o *Owner) DeleteWorkflow(id string) error {
	o.wfMu.Lock()
	defer o.wfMu.Unlock()
	all := o.loadWorkflowsLocked()
	kept := slices.DeleteFunc(all, func(w *localv1.Workflow) bool { return w.WorkflowId == id })
	return o.saveWorkflowsLocked(kept)
}

func (o *Owner) ListWorkflowRuns(req *localv1.ListWorkflowRunsRequest) (*localv1.ListWorkflowRunsResponse, error) {
	o.wfMu.Lock()
	all := o.loadWorkflowRunsLocked()
	o.wfMu.Unlock()

	wfID := strings.TrimSpace(req.GetWorkflowId())
	var out []*localv1.WorkflowRun
	for _, r := range all {
		if wfID != "" && r.WorkflowId != wfID {
			continue
		}
		out = append(out, r)
	}
	slices.SortFunc(out, func(a, b *localv1.WorkflowRun) int {
		return b.StartedAt.AsTime().Compare(a.StartedAt.AsTime())
	})
	limit := int(req.GetLimit())
	if limit > 0 && len(out) > limit {
		out = out[:limit]
	}
	return &localv1.ListWorkflowRunsResponse{Runs: out}, nil
}

func (o *Owner) SetWorkflowWatch(req *localv1.SetWorkflowWatchRequest) (*localv1.Workflow, error) {
	o.wfMu.Lock()
	defer o.wfMu.Unlock()
	all := o.loadWorkflowsLocked()
	for i, w := range all {
		if w.WorkflowId == req.GetWorkflowId() {
			w.WatchActive = req.GetActive()
			w.UpdatedAt = timestamppb.Now()
			all[i] = w
			if err := o.saveWorkflowsLocked(all); err != nil {
				return nil, err
			}
			return proto.Clone(w).(*localv1.Workflow), nil
		}
	}
	return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("workflow %q not found", req.GetWorkflowId()))
}

func (o *Owner) workflowNodeBotKey(ctx context.Context, n *localv1.WorkflowNode) string {
	if n == nil {
		return ""
	}
	if k := strings.TrimSpace(n.BotKey); k != "" {
		return identity.NormalizeBotKey(k)
	}
	if n.MachineId != "" && n.Agent != "" {
		return identity.NormalizeBotKey("m:" + n.MachineId + "/" + n.Agent)
	}
	if n.SessionId != "" {
		if s, err := o.getSession(ctx, n.SessionId); err == nil && s != nil && s.MachineId != "" && s.Agent != "" {
			return identity.NormalizeBotKey("m:" + s.MachineId + "/" + s.Agent)
		}
	}
	return ""
}

// CheckWorkflowPermissions verifies every workflow edge against #257 directional
// permissions and returns any disabled edges so the canvas can offer inline 1-click enable (工单 #260).
func (o *Owner) CheckWorkflowPermissions(ctx context.Context, req *localv1.CheckWorkflowPermissionsRequest) (*localv1.CheckWorkflowPermissionsResponse, error) {
	wf := req.GetWorkflow()
	if wf == nil && req.GetWorkflowId() != "" {
		var err error
		wf, err = o.GetWorkflow(req.GetWorkflowId())
		if err != nil {
			return nil, err
		}
	}
	if wf == nil {
		return &localv1.CheckWorkflowPermissionsResponse{}, nil
	}
	pol := o.loadBotDirections(ctx)
	nodeByID := map[string]*localv1.WorkflowNode{}
	for _, n := range wf.Nodes {
		nodeByID[n.NodeId] = n
	}
	var issues []*localv1.WorkflowPermissionIssue
	for _, e := range wf.Edges {
		fromKey := o.workflowNodeBotKey(ctx, nodeByID[e.FromNodeId])
		toKey := o.workflowNodeBotKey(ctx, nodeByID[e.ToNodeId])
		if fromKey != "" && toKey != "" && !identity.IsBotDirectionAllowed(pol, fromKey, toKey) {
			issues = append(issues, &localv1.WorkflowPermissionIssue{
				EdgeId:     e.EdgeId,
				FromNodeId: e.FromNodeId,
				ToNodeId:   e.ToNodeId,
				FromBotKey: fromKey,
				ToBotKey:   toKey,
			})
		}
	}
	return &localv1.CheckWorkflowPermissionsResponse{Missing: issues}, nil
}

// StartWorkflowRun executes a workflow graph across machines over the relay (工单 #260).
func (o *Owner) StartWorkflowRun(ctx context.Context, req *localv1.StartWorkflowRunRequest) (*localv1.WorkflowRun, error) {
	wf, err := o.GetWorkflow(req.GetWorkflowId())
	if err != nil {
		return nil, err
	}
	if len(wf.Nodes) == 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("workflow has no nodes"))
	}

	run := &localv1.WorkflowRun{
		RunId:      "wfrun_" + strings.ToLower(ulid.Make().String()),
		WorkflowId: wf.WorkflowId,
		Brief:      strings.TrimSpace(req.GetBrief()),
		State:      localv1.WorkflowRunState_WORKFLOW_RUN_STATE_RUNNING,
		StartedAt:  timestamppb.Now(),
	}
	for _, n := range wf.Nodes {
		run.Nodes = append(run.Nodes, &localv1.WorkflowNodeRun{
			NodeId:    n.NodeId,
			SessionId: n.SessionId,
			MachineId: n.MachineId,
			State:     localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_WAITING,
		})
	}
	for _, e := range wf.Edges {
		run.Edges = append(run.Edges, &localv1.WorkflowEdgeRun{
			EdgeId: e.EdgeId,
			State:  "idle",
		})
	}

	baseCtx := context.Background()
	o.mu.Lock()
	if o.runCtx != nil {
		baseCtx = o.runCtx
	}
	o.mu.Unlock()
	runCtx, cancel := context.WithCancel(baseCtx)

	o.wfMu.Lock()
	if o.wfRuns == nil {
		o.wfRuns = map[string]context.CancelFunc{}
	}
	o.wfRuns[run.RunId] = cancel
	o.upsertWorkflowRunLocked(run)
	allWF := o.loadWorkflowsLocked()
	for i, w := range allWF {
		if w.WorkflowId == wf.WorkflowId {
			w.LastRunId = run.RunId
			w.UpdatedAt = timestamppb.Now()
			allWF[i] = w
			break
		}
	}
	_ = o.saveWorkflowsLocked(allWF)
	o.wfMu.Unlock()
	o.kickScreens()

	go o.executeWorkflowRun(runCtx, wf, run)
	return proto.Clone(run).(*localv1.WorkflowRun), nil
}

func (o *Owner) StopWorkflowRun(ctx context.Context, runID string) (*localv1.WorkflowRun, error) {
	o.wfMu.Lock()
	if cancel, ok := o.wfRuns[runID]; ok {
		cancel()
		delete(o.wfRuns, runID)
	}
	all := o.loadWorkflowRunsLocked()
	var found *localv1.WorkflowRun
	for i, r := range all {
		if r.RunId == runID {
			if r.State == localv1.WorkflowRunState_WORKFLOW_RUN_STATE_RUNNING {
				r.State = localv1.WorkflowRunState_WORKFLOW_RUN_STATE_STOPPED
				r.EndedAt = timestamppb.Now()
			}
			for _, nr := range r.Nodes {
				if nr.State == localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_RUNNING && nr.SessionId != "" {
					go func(sid string) {
						_, _ = o.InterruptSession(context.Background(), sid)
					}(nr.SessionId)
				}
			}
			all[i] = r
			found = proto.Clone(r).(*localv1.WorkflowRun)
			break
		}
	}
	if found != nil {
		_ = o.saveWorkflowRunsLocked(all)
	}
	o.wfMu.Unlock()
	if found == nil {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("workflow run %q not found", runID))
	}
	o.kickScreens()
	return found, nil
}

func (o *Owner) executeWorkflowRun(ctx context.Context, wf *localv1.Workflow, run *localv1.WorkflowRun) {
	defer func() {
		o.wfMu.Lock()
		delete(o.wfRuns, run.RunId)
		o.wfMu.Unlock()
		o.kickScreens()
	}()

	var mu sync.Mutex
	nodeByID := map[string]*localv1.WorkflowNode{}
	nodeRunByID := map[string]*localv1.WorkflowNodeRun{}
	edgeRunByID := map[string]*localv1.WorkflowEdgeRun{}
	inEdges := map[string][]*localv1.WorkflowEdge{}
	outEdges := map[string][]*localv1.WorkflowEdge{}
	for _, n := range wf.Nodes {
		nodeByID[n.NodeId] = n
	}
	for _, nr := range run.Nodes {
		nodeRunByID[nr.NodeId] = nr
	}
	for _, er := range run.Edges {
		edgeRunByID[er.EdgeId] = er
	}
	for _, e := range wf.Edges {
		// REVIEW_LOOP back-edges are not prerequisites for initial entry nodes.
		outEdges[e.FromNodeId] = append(outEdges[e.FromNodeId], e)
		if e.Kind != localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_REVIEW_LOOP {
			inEdges[e.ToNodeId] = append(inEdges[e.ToNodeId], e)
		}
	}

	saveProgress := func() {
		o.wfMu.Lock()
		o.upsertWorkflowRunLocked(run)
		o.wfMu.Unlock()
		o.kickScreens()
	}

	// Track upstream outputs arriving at each node for MERGE / HANDOFF / BROADCAST.
	nodeInputs := map[string]map[string]string{} // toNodeID -> fromNodeID -> output
	nodeTriggered := map[string]bool{}
	reviewLoops := map[string]uint32{} // edgeID -> iterations executed

	var wg sync.WaitGroup
	var runNode func(nodeID, prompt string)

	runNode = func(nodeID, prompt string) {
		defer wg.Done()
		if ctx.Err() != nil {
			return
		}
		node := nodeByID[nodeID]
		if node == nil {
			return
		}

		mu.Lock()
		nr := nodeRunByID[nodeID]
		nr.State = localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_RUNNING
		nr.Iteration++
		nr.StartedAt = timestamppb.Now()
		nr.Error = ""
		existingSID := cmp.Or(nr.SessionId, node.SessionId)
		mu.Unlock()
		saveProgress()

		fullPrompt := prompt
		if p := strings.TrimSpace(node.PromptPrefix); p != "" {
			fullPrompt = p + "\n\n" + fullPrompt
		}
		sid, output, nerr, disconnected := o.dispatchWorkflowNode(ctx, node, existingSID, fullPrompt)

		mu.Lock()
		if sid != "" {
			nr.SessionId = sid
		}
		nr.EndedAt = timestamppb.Now()
		if nerr != nil {
			if disconnected {
				nr.State = localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_DISCONNECTED
			} else {
				nr.State = localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_FAILED
			}
			nr.Error = nerr.Error()
			mu.Unlock()
			saveProgress()
			return
		}
		nr.State = localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_DONE
		nr.OutputExcerpt = truncateStr(output, 1200)
		mu.Unlock()
		saveProgress()

		// Evaluate outgoing edges.
		pol := o.loadBotDirections(ctx)
		fromKey := o.workflowNodeBotKey(ctx, node)
		for _, e := range outEdges[nodeID] {
			if ctx.Err() != nil {
				return
			}
			target := nodeByID[e.ToNodeId]
			if target == nil {
				continue
			}
			toKey := o.workflowNodeBotKey(ctx, target)

			mu.Lock()
			er := edgeRunByID[e.EdgeId]
			er.FromBotKey = fromKey
			er.ToBotKey = toKey
			if fromKey != "" && toKey != "" && !identity.IsBotDirectionAllowed(pol, fromKey, toKey) {
				er.State = "blocked"
				er.MissingPermission = true
				er.Error = fmt.Sprintf("direction_disabled: %s -> %s", fromKey, toKey)
				if tr := nodeRunByID[target.NodeId]; tr != nil && tr.State == localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_WAITING {
					tr.State = localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_BLOCKED
					tr.Error = er.Error
				}
				mu.Unlock()
				saveProgress()
				continue
			}

			switch e.Kind {
			case localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_REVIEW_LOOP:
				maxIter := e.MaxIterations
				if maxIter == 0 {
					maxIter = 3
				}
				if maxIter > 10 {
					maxIter = 10
				}
				if reviewPassed(output, e.PassKeyword) || reviewLoops[e.EdgeId] >= maxIter {
					er.State = "done"
					mu.Unlock()
					saveProgress()
					continue
				}
				reviewLoops[e.EdgeId]++
				er.TriggeredCount++
				er.State = "active"
				er.LastTriggeredAt = timestamppb.Now()
				nextPrompt := composeEdgePrompt(e, run.Brief, map[string]string{node.Label: output})
				mu.Unlock()
				saveProgress()
				wg.Add(1)
				go runNode(target.NodeId, nextPrompt)

			case localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_MERGE:
				if nodeInputs[target.NodeId] == nil {
					nodeInputs[target.NodeId] = map[string]string{}
				}
				nodeInputs[target.NodeId][nodeID] = output
				er.TriggeredCount++
				er.State = "done"
				er.LastTriggeredAt = timestamppb.Now()
				incoming := inEdges[target.NodeId]
				ready := false
				if e.MergePolicy == localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ANY {
					ready = !nodeTriggered[target.NodeId]
				} else {
					ready = !nodeTriggered[target.NodeId] && len(nodeInputs[target.NodeId]) >= len(incoming)
				}
				if ready {
					nodeTriggered[target.NodeId] = true
					labeled := map[string]string{}
					for fid, outText := range nodeInputs[target.NodeId] {
						lbl := fid
						if fn := nodeByID[fid]; fn != nil && fn.Label != "" {
							lbl = fn.Label
						}
						labeled[lbl] = outText
					}
					nextPrompt := composeEdgePrompt(e, run.Brief, labeled)
					mu.Unlock()
					saveProgress()
					wg.Add(1)
					go runNode(target.NodeId, nextPrompt)
				} else {
					mu.Unlock()
					saveProgress()
				}

			default: // HANDOFF or BROADCAST
				er.TriggeredCount++
				er.State = "done"
				er.LastTriggeredAt = timestamppb.Now()
				nextPrompt := composeEdgePrompt(e, run.Brief, map[string]string{cmp.Or(node.Label, node.NodeId): output})
				mu.Unlock()
				saveProgress()
				wg.Add(1)
				go runNode(target.NodeId, nextPrompt)
			}
		}
	}

	// Entry nodes = nodes with zero non-loop incoming edges.
	var roots []*localv1.WorkflowNode
	for _, n := range wf.Nodes {
		if len(inEdges[n.NodeId]) == 0 {
			roots = append(roots, n)
		}
	}
	if len(roots) == 0 {
		roots = []*localv1.WorkflowNode{wf.Nodes[0]}
	}
	for _, r := range roots {
		wg.Add(1)
		go runNode(r.NodeId, cmp.Or(run.Brief, "Begin workflow step: "+r.Label))
	}
	wg.Wait()

	mu.Lock()
	defer mu.Unlock()
	if run.State == localv1.WorkflowRunState_WORKFLOW_RUN_STATE_RUNNING {
		failed := false
		for _, nr := range run.Nodes {
			if nr.State == localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_FAILED ||
				nr.State == localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_DISCONNECTED ||
				nr.State == localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_BLOCKED {
				failed = true
				if run.Error == "" && nr.Error != "" {
					run.Error = nr.Error
				}
			}
		}
		if ctx.Err() != nil {
			run.State = localv1.WorkflowRunState_WORKFLOW_RUN_STATE_STOPPED
		} else if failed {
			run.State = localv1.WorkflowRunState_WORKFLOW_RUN_STATE_FAILED
		} else {
			run.State = localv1.WorkflowRunState_WORKFLOW_RUN_STATE_DONE
		}
		run.EndedAt = timestamppb.Now()
	}
	saveProgress()
}

// dispatchWorkflowNode sends a turn to an existing session or launches a fresh session
// on the node's target machine strictly over the relay, then waits for turn completion.
func (o *Owner) dispatchWorkflowNode(ctx context.Context, node *localv1.WorkflowNode, existingSID, prompt string) (sessionID, output string, err error, disconnected bool) {
	if existingSID != "" {
		beforeTurns := uint32(0)
		if cur, gerr := o.getSession(ctx, existingSID); gerr == nil && cur != nil {
			beforeTurns = cur.GetProgress().GetTurnCount()
		}
		s, serr := o.SendMessage(ctx, existingSID, prompt, nil)
		if serr != nil {
			return existingSID, "", serr, isOfflineErr(serr)
		}
		out, werr, disc := o.waitForSessionTurn(ctx, s.SessionId, beforeTurns)
		return s.SessionId, out, werr, disc
	}

	machineID := strings.TrimSpace(node.MachineId)
	agent := strings.TrimSpace(node.Agent)
	model := strings.TrimSpace(node.Model)
	projectID := strings.TrimSpace(node.ProjectId)
	var rolePrompt string
	var skills, mcpServers []string

	if node.SavedAgentId != "" {
		sa, lerr := o.lookupSavedAgent(ctx, node.SavedAgentId)
		if lerr != nil {
			return "", "", lerr, false
		}
		if machineID == "" {
			machineID = sa.MachineId
		}
		if agent == "" {
			agent = sa.Agent
		}
		if model == "" {
			model = sa.Model
		}
		if projectID == "" {
			projectID = sa.ProjectId
		}
		rolePrompt = sa.RolePrompt
		skills = sa.Skills
		mcpServers = sa.McpServers
	}
	if machineID == "" || agent == "" {
		return "", "", errors.New("workflow node requires session_id or machine_id + agent"), false
	}

	s, serr := o.StartSession(ctx, machineID, &sessionv1.StartSessionRequest{
		ProjectId:    projectID,
		Agent:        agent,
		Model:        model,
		Prompt:       prompt,
		SavedAgentId: node.SavedAgentId,
		SystemPrompt: rolePrompt,
		Skills:       skills,
		McpServers:   mcpServers,
	})
	if serr != nil {
		return "", "", serr, isOfflineErr(serr)
	}
	out, werr, disc := o.waitForSessionTurn(ctx, s.SessionId, 0)
	return s.SessionId, out, werr, disc
}

func (o *Owner) waitForSessionTurn(ctx context.Context, sessionID string, minTurns uint32) (output string, err error, disconnected bool) {
	ticker := time.NewTicker(200 * time.Millisecond)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return "", ctx.Err(), false
		case <-ticker.C:
		}
		s, gerr := o.getSession(ctx, sessionID)
		if gerr != nil {
			if isOfflineErr(gerr) {
				return "", gerr, true
			}
			return "", gerr, false
		}
		switch s.Status {
		case sessionv1.SessionStatus_SESSION_STATUS_IDLE:
			if f := s.GetProgress().GetLastFailure(); f != nil && f.Message != "" && s.GetProgress().GetTurnCount() >= minTurns {
				return "", errors.New(f.Message), false
			}
			if s.GetProgress().GetTurnCount() > minTurns {
				return o.lastSessionOutput(ctx, sessionID), nil, false
			}
		case sessionv1.SessionStatus_SESSION_STATUS_CRASHED:
			msg := "session crashed"
			if f := s.GetProgress().GetLastFailure(); f != nil && f.Message != "" {
				msg = f.Message
			}
			return "", errors.New(msg), false
		}
	}
}

func (o *Owner) lastSessionOutput(ctx context.Context, sessionID string) string {
	res, err := o.ListSessionEvents(ctx, &sessionv1.ListEventsRequest{SessionId: sessionID, Limit: 100})
	if err != nil {
		return ""
	}
	var last string
	for _, ev := range res.GetEvents() {
		if a := ev.GetAgentMessage(); a != nil && strings.TrimSpace(a.Text) != "" {
			last = strings.TrimSpace(a.Text)
		} else if tc := ev.GetTurnCompleted(); tc != nil && strings.TrimSpace(tc.Result) != "" {
			last = strings.TrimSpace(tc.Result)
		}
	}
	return last
}

func composeEdgePrompt(e *localv1.WorkflowEdge, brief string, upstream map[string]string) string {
	var b strings.Builder
	if p := strings.TrimSpace(e.GetHandoffPrompt()); p != "" {
		b.WriteString(p)
		b.WriteString("\n\n")
	}
	if brief != "" {
		b.WriteString("Workflow brief:\n")
		b.WriteString(brief)
		b.WriteString("\n\n")
	}
	if len(upstream) == 1 {
		for lbl, txt := range upstream {
			b.WriteString(fmt.Sprintf("Upstream result (%s):\n%s\n", lbl, txt))
		}
	} else if len(upstream) > 1 {
		b.WriteString("Merged upstream results:\n")
		keys := make([]string, 0, len(upstream))
		for k := range upstream {
			keys = append(keys, k)
		}
		slices.Sort(keys)
		for _, k := range keys {
			b.WriteString(fmt.Sprintf("\n--- %s ---\n%s\n", k, upstream[k]))
		}
	}
	return strings.TrimSpace(b.String())
}

func reviewPassed(output, passKeyword string) bool {
	upper := strings.ToUpper(output)
	if kw := strings.TrimSpace(passKeyword); kw != "" {
		return strings.Contains(upper, strings.ToUpper(kw))
	}
	for _, kw := range []string{"APPROVED", "LGTM", "REVIEW PASSED", "通过"} {
		if strings.Contains(upper, kw) {
			return true
		}
	}
	return false
}

func isOfflineErr(err error) bool {
	if err == nil {
		return false
	}
	code := connect.CodeOf(err)
	if code == connect.CodeUnavailable || code == connect.CodeDeadlineExceeded {
		return true
	}
	msg := strings.ToLower(err.Error())
	return strings.Contains(msg, "offline") || strings.Contains(msg, "unreachable") || strings.Contains(msg, "not connected")
}

// Phase 2: Watch mode — observes upstream session turn completions and triggers
// downstream nodes ONCE per (workflow_id, edge_id, source_session_id, turn_count) (工单 #260).
func (o *Owner) watchWorkflowsLoop(ctx context.Context) {
	ticker := time.NewTicker(2 * time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			o.pollWatchedWorkflows(ctx)
		}
	}
}

func (o *Owner) pollWatchedWorkflows(ctx context.Context) {
	o.wfMu.Lock()
	all := o.loadWorkflowsLocked()
	o.wfMu.Unlock()
	for _, wf := range all {
		if !wf.WatchActive {
			continue
		}
		o.checkWatchedWorkflow(ctx, wf)
	}
}

func (o *Owner) checkWatchedWorkflow(ctx context.Context, wf *localv1.Workflow) {
	nodeByID := map[string]*localv1.WorkflowNode{}
	for _, n := range wf.Nodes {
		nodeByID[n.NodeId] = n
	}
	pol := o.loadBotDirections(ctx)
	for _, e := range wf.Edges {
		if e.TriggerMode != localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_WATCH {
			continue
		}
		fromNode := nodeByID[e.FromNodeId]
		toNode := nodeByID[e.ToNodeId]
		if fromNode == nil || toNode == nil || fromNode.SessionId == "" {
			continue
		}
		srcSess, err := o.getSession(ctx, fromNode.SessionId)
		if err != nil || srcSess == nil {
			continue
		}
		if srcSess.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE {
			continue
		}
		turns := srcSess.GetProgress().GetTurnCount()
		if turns == 0 {
			continue
		}
		fireKey := fmt.Sprintf("%s:%s:%s:%d", wf.WorkflowId, e.EdgeId, srcSess.SessionId, turns)
		if !o.claimWatchFire(fireKey) {
			continue
		}
		fromKey := o.workflowNodeBotKey(ctx, fromNode)
		toKey := o.workflowNodeBotKey(ctx, toNode)
		if fromKey != "" && toKey != "" && !identity.IsBotDirectionAllowed(pol, fromKey, toKey) {
			continue
		}
		out := o.lastSessionOutput(ctx, srcSess.SessionId)
		prompt := composeEdgePrompt(e, wf.Description, map[string]string{cmp.Or(fromNode.Label, fromNode.NodeId): out})
		go func(target *localv1.WorkflowNode, p string) {
			_, _, _, _ = o.dispatchWorkflowNode(ctx, target, target.SessionId, p)
		}(toNode, prompt)
	}
}

func (o *Owner) claimWatchFire(key string) bool {
	o.wfWatchMu.Lock()
	defer o.wfWatchMu.Unlock()
	seen := map[string]int64{}
	if b, _ := o.st.get(kWorkflowWatchFires); len(b) > 0 {
		_ = json.Unmarshal(b, &seen)
	}
	if _, exists := seen[key]; exists {
		return false
	}
	seen[key] = time.Now().Unix()
	if b, err := json.Marshal(seen); err == nil {
		_ = o.st.set(kWorkflowWatchFires, b)
	}
	return true
}
