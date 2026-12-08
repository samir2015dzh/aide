package owner

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/proto"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// AssistWorkflowEdit (工单 #260 Phase 2): asks a Bot to propose edits to a workflow's
// cards and edges based on a natural-language instruction.
// Strictly modifies proposed cards/edges ONLY and NEVER auto-runs the workflow.
func (o *Owner) AssistWorkflowEdit(ctx context.Context, req *localv1.AssistWorkflowEditRequest) (*localv1.AssistWorkflowEditResponse, error) {
	if req == nil || strings.TrimSpace(req.Instruction) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("instruction is required"))
	}
	var current *localv1.Workflow
	if req.Current != nil {
		current = proto.Clone(req.Current).(*localv1.Workflow)
	} else if req.WorkflowId != "" {
		var err error
		current, err = o.GetWorkflow(req.WorkflowId)
		if err != nil {
			return nil, err
		}
	} else {
		current = &localv1.Workflow{Name: "Untitled Workflow"}
	}

	type wfNodeJSON struct {
		NodeID       string  `json:"node_id"`
		Label        string  `json:"label"`
		RoleTemplate string  `json:"role_template,omitempty"`
		MachineID    string  `json:"machine_id,omitempty"`
		Agent        string  `json:"agent,omitempty"`
		Model        string  `json:"model,omitempty"`
		ProjectID    string  `json:"project_id,omitempty"`
		SessionID    string  `json:"session_id,omitempty"`
		PromptPrefix string  `json:"prompt_prefix,omitempty"`
		X            float64 `json:"x"`
		Y            float64 `json:"y"`
	}
	type wfEdgeJSON struct {
		EdgeID        string `json:"edge_id"`
		FromNodeID    string `json:"from_node_id"`
		ToNodeID      string `json:"to_node_id"`
		Kind          string `json:"kind"`
		MergePolicy   string `json:"merge_policy,omitempty"`
		HandoffPrompt string `json:"handoff_prompt,omitempty"`
		MaxIterations uint32 `json:"max_iterations,omitempty"`
		TriggerMode   string `json:"trigger_mode,omitempty"`
		PassKeyword   string `json:"pass_keyword,omitempty"`
	}
	type wfDoc struct {
		Name        string       `json:"name"`
		Description string       `json:"description,omitempty"`
		Nodes       []wfNodeJSON `json:"nodes"`
		Edges       []wfEdgeJSON `json:"edges"`
		Explanation string       `json:"explanation,omitempty"`
	}

	doc := wfDoc{Name: current.Name, Description: current.Description}
	for _, n := range current.Nodes {
		doc.Nodes = append(doc.Nodes, wfNodeJSON{
			NodeID: n.NodeId, Label: n.Label, RoleTemplate: n.RoleTemplate,
			MachineID: n.MachineId, Agent: n.Agent, Model: n.Model,
			ProjectID: n.ProjectId, SessionID: n.SessionId,
			PromptPrefix: n.PromptPrefix, X: n.X, Y: n.Y,
		})
	}
	for _, e := range current.Edges {
		doc.Edges = append(doc.Edges, wfEdgeJSON{
			EdgeID: e.EdgeId, FromNodeID: e.FromNodeId, ToNodeID: e.ToNodeId,
			Kind: edgeKindToStr(e.Kind), MergePolicy: mergePolicyToStr(e.MergePolicy),
			HandoffPrompt: e.HandoffPrompt, MaxIterations: e.MaxIterations,
			TriggerMode: triggerModeToStr(e.TriggerMode), PassKeyword: e.PassKeyword,
		})
	}
	curJSON, _ := json.MarshalIndent(doc, "", "  ")

	prompt := fmt.Sprintf(
		"You are editing an Aide Team Work workflow graph. Modify ONLY cards (nodes) and edges as requested; NEVER trigger or execute any workflow.\n"+
			"Return a single JSON block ```json ... ``` matching the schema {name, description, nodes, edges, explanation}.\n"+
			"Current workflow:\n```json\n%s\n```\n\nOwner instruction:\n%s",
		string(curJSON), strings.TrimSpace(req.Instruction))

	mid := strings.TrimSpace(req.MachineId)
	if mid == "" {
		if l := o.local(); l != nil {
			mid = l.MachineID()
		} else if machines, err := o.roomMachines(ctx); err == nil && len(machines) > 0 {
			mid = machines[0].MachineId
		}
	}
	var rawReply string
	if mid != "" {
		miniRes, err := o.RunMiniAssistant(ctx, &localv1.RunMiniAssistantRequest{
			MachineId:      mid,
			Action:         "explain",
			SelectedText:   prompt,
			ContextExcerpt: "workflow_edit",
		})
		if err == nil && miniRes != nil {
			rawReply = miniRes.Result
		}
	}

	proposed := proto.Clone(current).(*localv1.Workflow)
	explanation := ""
	if extracted := extractJSONBlock(rawReply); extracted != "" {
		var parsed wfDoc
		if json.Unmarshal([]byte(extracted), &parsed) == nil && (len(parsed.Nodes) > 0 || len(parsed.Edges) > 0) {
			if parsed.Name != "" {
				proposed.Name = parsed.Name
			}
			if parsed.Description != "" {
				proposed.Description = parsed.Description
			}
			proposed.Nodes = nil
			for i, n := range parsed.Nodes {
				nid := cmp.Or(n.NodeID, fmt.Sprintf("node_%d_%s", i+1, strings.ToLower(ulid.Make().String())[:6]))
				botKey := ""
				if n.MachineID != "" && n.Agent != "" {
					botKey = "m:" + n.MachineID + "/" + n.Agent
				}
				proposed.Nodes = append(proposed.Nodes, &localv1.WorkflowNode{
					NodeId: nid, Label: cmp.Or(n.Label, nid), RoleTemplate: n.RoleTemplate,
					MachineId: n.MachineID, BotKey: botKey, Agent: n.Agent, Model: n.Model,
					ProjectId: n.ProjectID, SessionId: n.SessionID,
					PromptPrefix: n.PromptPrefix, X: n.X, Y: n.Y,
				})
			}
			proposed.Edges = nil
			for i, e := range parsed.Edges {
				eid := cmp.Or(e.EdgeID, fmt.Sprintf("edge_%d_%s", i+1, strings.ToLower(ulid.Make().String())[:6]))
				proposed.Edges = append(proposed.Edges, &localv1.WorkflowEdge{
					EdgeId: eid, FromNodeId: e.FromNodeID, ToNodeId: e.ToNodeID,
					Kind: strToEdgeKind(e.Kind), MergePolicy: strToMergePolicy(e.MergePolicy),
					HandoffPrompt: e.HandoffPrompt, MaxIterations: e.MaxIterations,
					TriggerMode: strToTriggerMode(e.TriggerMode), PassKeyword: e.PassKeyword,
				})
			}
			explanation = cmp.Or(parsed.Explanation, "Proposed workflow graph update (not saved or executed yet).")
			return &localv1.AssistWorkflowEditResponse{Proposed: proposed, Explanation: explanation}, nil
		}
	}

	// Deterministic local fallback when the assistant returns prose without a JSON block
	// (e.g. "add reviewer" / "watch"): applies the structural card/edge change without running.
	explanation = applyDeterministicWorkflowPatch(proposed, req.Instruction, req.MachineId, req.Agent, req.ProjectId)
	if rawReply != "" && explanation == "" {
		explanation = rawReply
	}
	return &localv1.AssistWorkflowEditResponse{
		Proposed:    proposed,
		Explanation: cmp.Or(explanation, "Prepared workflow draft edits (not run)."),
	}, nil
}

func applyDeterministicWorkflowPatch(wf *localv1.Workflow, instruction, machineID, agent, projectID string) string {
	low := strings.ToLower(instruction)
	if strings.Contains(low, "review") || strings.Contains(instruction, "评审") || strings.Contains(instruction, "审阅") {
		revID := "node_rev_" + strings.ToLower(ulid.Make().String())[:6]
		x := float64(len(wf.Nodes)*260 + 80)
		rev := &localv1.WorkflowNode{
			NodeId:       revID,
			Label:        "Reviewer",
			RoleTemplate: "reviewer",
			MachineId:    machineID,
			Agent:        cmp.Or(agent, "claude"),
			ProjectId:    projectID,
			X:            x,
			Y:            120,
		}
		if rev.MachineId != "" && rev.Agent != "" {
			rev.BotKey = "m:" + rev.MachineId + "/" + rev.Agent
		}
		var prevID string
		if len(wf.Nodes) > 0 {
			prevID = wf.Nodes[len(wf.Nodes)-1].NodeId
		}
		wf.Nodes = append(wf.Nodes, rev)
		if prevID != "" {
			wf.Edges = append(wf.Edges,
				&localv1.WorkflowEdge{
					EdgeId:        "edge_" + strings.ToLower(ulid.Make().String())[:6],
					FromNodeId:    prevID,
					ToNodeId:      revID,
					Kind:          localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_HANDOFF,
					HandoffPrompt: "Review the upstream output and reply APPROVED if ready, or list required fixes.",
					TriggerMode:   localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_MANUAL,
				},
				&localv1.WorkflowEdge{
					EdgeId:        "edge_loop_" + strings.ToLower(ulid.Make().String())[:6],
					FromNodeId:    revID,
					ToNodeId:      prevID,
					Kind:          localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_REVIEW_LOOP,
					HandoffPrompt: "Address the reviewer feedback and resubmit.",
					MaxIterations: 3,
					PassKeyword:   "APPROVED",
					TriggerMode:   localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_MANUAL,
				},
			)
		}
		return "Added a Reviewer node and bounded review loop (max 3 rounds). Draft only — not executed."
	}
	if strings.Contains(low, "watch") || strings.Contains(instruction, "监听") {
		for _, e := range wf.Edges {
			e.TriggerMode = localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_WATCH
		}
		return "Switched workflow edges to Watch trigger mode. Draft only — not executed."
	}
	// Default: add a new downstream step card connected to the last node.
	newID := "node_" + strings.ToLower(ulid.Make().String())[:6]
	n := &localv1.WorkflowNode{
		NodeId:       newID,
		Label:        truncateStr(instruction, 32),
		MachineId:    machineID,
		Agent:        cmp.Or(agent, "claude"),
		ProjectId:    projectID,
		PromptPrefix: strings.TrimSpace(instruction),
		X:            float64(len(wf.Nodes)*260 + 80),
		Y:            120,
	}
	if n.MachineId != "" && n.Agent != "" {
		n.BotKey = "m:" + n.MachineId + "/" + n.Agent
	}
	var prevID string
	if len(wf.Nodes) > 0 {
		prevID = wf.Nodes[len(wf.Nodes)-1].NodeId
	}
	wf.Nodes = append(wf.Nodes, n)
	if prevID != "" {
		wf.Edges = append(wf.Edges, &localv1.WorkflowEdge{
			EdgeId:      "edge_" + strings.ToLower(ulid.Make().String())[:6],
			FromNodeId:  prevID,
			ToNodeId:    newID,
			Kind:        localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_HANDOFF,
			TriggerMode: localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_MANUAL,
		})
	}
	return "Added downstream step card based on instruction. Draft only — not executed."
}

func extractJSONBlock(s string) string {
	s = strings.TrimSpace(s)
	if s == "" {
		return ""
	}
	if i := strings.Index(s, "```json"); i >= 0 {
		rest := s[i+7:]
		if j := strings.Index(rest, "```"); j >= 0 {
			return strings.TrimSpace(rest[:j])
		}
	}
	if i := strings.Index(s, "{"); i >= 0 {
		if j := strings.LastIndex(s, "}"); j > i {
			return strings.TrimSpace(s[i : j+1])
		}
	}
	return ""
}

func edgeKindToStr(k localv1.WorkflowEdgeKind) string {
	switch k {
	case localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_BROADCAST:
		return "broadcast"
	case localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_MERGE:
		return "merge"
	case localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_REVIEW_LOOP:
		return "review_loop"
	default:
		return "handoff"
	}
}

func strToEdgeKind(s string) localv1.WorkflowEdgeKind {
	switch strings.ToLower(strings.TrimSpace(s)) {
	case "broadcast":
		return localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_BROADCAST
	case "merge":
		return localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_MERGE
	case "review_loop", "review-loop", "loop":
		return localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_REVIEW_LOOP
	default:
		return localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_HANDOFF
	}
}

func mergePolicyToStr(p localv1.WorkflowMergePolicy) string {
	if p == localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ANY {
		return "any"
	}
	if p == localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ALL {
		return "all"
	}
	return ""
}

func strToMergePolicy(s string) localv1.WorkflowMergePolicy {
	switch strings.ToLower(strings.TrimSpace(s)) {
	case "any":
		return localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ANY
	case "all":
		return localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ALL
	default:
		return localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_UNSPECIFIED
	}
}

func triggerModeToStr(m localv1.WorkflowTriggerMode) string {
	if m == localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_WATCH {
		return "watch"
	}
	return "manual"
}

func strToTriggerMode(s string) localv1.WorkflowTriggerMode {
	if strings.EqualFold(strings.TrimSpace(s), "watch") {
		return localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_WATCH
	}
	return localv1.WorkflowTriggerMode_WORKFLOW_TRIGGER_MODE_MANUAL
}

var _ *machinev1.RunMiniAssistantResponse
