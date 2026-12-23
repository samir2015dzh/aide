package dshnative

import (
	"encoding/json"
	"github.com/samir2015dzh/aide/internal/legacy"
	"strings"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// inlineOutput is how much of a tool's output an event carries, as for
// Aide's own sessions (EVENT_VIEW_FULL).
const inlineOutput = 16 << 10

// message is the part of a DSH message (@deepseek-ai/dsh-llm) shown.
type message struct {
	Content []struct {
		Type string `json:"type"`
		Text string `json:"text"`
	} `json:"content"`
	Source struct {
		Kind  string `json:"kind"`
		RPCID string `json:"rpcId"`
	} `json:"source"`
	ToolCallID string `json:"toolCallId"`
	IsError    bool   `json:"isError"`
}

// text is the message's text blocks; with files, those it carries are
// named too.
func (m message) text(files bool) string {
	var parts []string
	for _, c := range m.Content {
		switch {
		case c.Type == "text":
			parts = append(parts, c.Text)
		case files && (c.Type == "image" || c.Type == "file"):
			parts = append(parts, "["+c.Type+"]")
		}
	}
	return strings.Join(parts, "\n")
}

// appended: the event entered the conversation where it stands. DSH also
// logs copies that replace a stretch of it for the model (a compaction's
// summary): those are not what was said.
func appended(e event) bool { return string(e.SurfaceOp) == `"append"` }

// RequestPrefix starts the request id of every message Aide sends into a
// DSH session (through the bridge); DSH keeps it as the message's rpcId.
// The messages sent before the rename have the old prefix (internal/legacy).
const RequestPrefix = "aide-"

// userText is what was written, when e is a prompt (DSH also logs as user
// messages the context it adds itself); rpcID: the id it came with, when
// sent from Aide (one Aide made), else "".
func userText(e event) (text, rpcID string, ok bool) {
	var m message
	if e.Type != "user/message" || !appended(e) || json.Unmarshal(e.Data, &m) != nil || m.Source.Kind != "user" {
		return "", "", false
	}
	text = m.text(true)
	if words := m.text(false); len(provider.AttachedFiles(words)) > 0 {
		text = words // the pictures Aide sent with it are in its list
	}
	if strings.HasPrefix(m.Source.RPCID, RequestPrefix) || strings.HasPrefix(m.Source.RPCID, legacy.DSHRequest) {
		rpcID = m.Source.RPCID
		// An agent's message, which the bridge prefaced for the model with
		// who wrote it: shown as the agent's (Sender), without it.
		if strings.HasPrefix(text, fromPreface) {
			if _, rest, ok := strings.Cut(text, "\n\n"); ok {
				text = rest
			}
		}
	}
	return text, rpcID, true
}

// fromPreface starts what the bridge puts before an agent's message for the
// session's model (apps/dsh-bridge, "from").
const fromPreface = "[Aide] A message "

// Sender is who sent the message Aide sent under rpcID: an agent's
// client id and name, as the machine recorded them; "" for the owner (and
// any message it has no record of: only the owner sent before agents
// could).
type Sender func(rpcID string) (from, name string)

// transcript is the conversation as Aide's session events: turns
// started and completed, the owner's prompts, DSH's replies, tool calls
// and results, and its compactions (a StatusChanged, reason "compacted").
func (p *parsed) transcript(who Sender) []*sessionv1.SessionEvent {
	var out []*sessionv1.SessionEvent
	for _, e := range p.events {
		ev := &sessionv1.SessionEvent{Seq: e.Seq + 1, Ts: timestamppb.New(time.UnixMilli(e.Time))}
		switch e.Type {
		case "turn/start":
			var d struct{ Turn uint32 }
			json.Unmarshal(e.Data, &d)
			ev.Kind = &sessionv1.SessionEvent_TurnStarted{TurnStarted: &sessionv1.TurnStarted{Turn: d.Turn}}
		case "user/message":
			text, rpcID, ok := userText(e)
			if !ok {
				continue
			}
			um := &sessionv1.UserMessage{Text: text}
			if rpcID != "" { // sent from Aide: the owner, or an agent the machine recorded
				um.From, um.Attachments = "owner", provider.AttachedFiles(text)
				if who != nil {
					if from, name := who(rpcID); from != "" {
						um.From, um.FromName = from, name
					}
				}
			}
			ev.Kind = &sessionv1.SessionEvent_UserMessage{UserMessage: um}
		case "assistant/message":
			var d struct{ Message message }
			if !appended(e) || json.Unmarshal(e.Data, &d) != nil || d.Message.text(false) == "" {
				continue
			}
			ev.Kind = &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: d.Message.text(false)}}
		case "tool/call":
			var d struct{ CallID, Name, Arguments string }
			json.Unmarshal(e.Data, &d)
			args, _ := provider.Truncate(d.Arguments, 500)
			ev.Kind = &sessionv1.SessionEvent_ToolCall{ToolCall: &sessionv1.ToolCall{CallId: d.CallID, Kind: string(provider.ToolOther), Name: d.Name, Summary: args,
				Title: provider.ToolTitle(d.Name, []byte(d.Arguments))}}
		case "tool/result":
			var d struct{ Message message }
			if json.Unmarshal(e.Data, &d) != nil {
				continue
			}
			text, cut := provider.Truncate(d.Message.text(false), inlineOutput)
			ev.Kind = &sessionv1.SessionEvent_ToolResult{ToolResult: &sessionv1.ToolResult{CallId: d.Message.ToolCallID, Summary: text, IsError: d.Message.IsError, Truncated: cut}}
		case "turn/end":
			var d struct {
				Turn   uint32
				Reason struct {
					Kind  string
					Error struct{ Message string }
				}
			}
			json.Unmarshal(e.Data, &d)
			ev.Kind = &sessionv1.SessionEvent_TurnCompleted{TurnCompleted: turnEnd(d.Turn, d.Reason.Kind, d.Reason.Error.Message)}
		case "compaction/end":
			st := compaction(e)
			if st == nil {
				continue
			}
			ev.Kind = &sessionv1.SessionEvent_Status{Status: st}
		default:
			continue
		}
		out = append(out, ev)
	}
	return out
}

// compaction is e as Aide's event, when it is a compaction DSH finished
// (one that failed changed nothing): a StatusChanged, reason "compacted".
func compaction(e event) *sessionv1.StatusChanged {
	var d struct{ Error string }
	if e.Type != "compaction/end" || json.Unmarshal(e.Data, &d) != nil || d.Error != "" {
		return nil
	}
	return &sessionv1.StatusChanged{Reason: "compacted"}
}

// turnEnd is a turn ended for reason (DSH's TurnEndReason kind).
func turnEnd(turn uint32, reason, message string) *sessionv1.TurnCompleted {
	t := &sessionv1.TurnCompleted{Turn: turn}
	fail := func(kind sessionv1.FailureKind, msg string) {
		t.IsError, t.Failure = true, &sessionv1.Failure{Kind: kind, Message: msg}
	}
	switch reason {
	case "completed", "forked":
	case "aborted":
		fail(sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED, "interrupted")
	case "interrupted": // DSH stopped mid-turn, and closed it when it opened the session again
		fail(sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED, "DSH stopped before the turn ended")
	case "max-tokens":
		fail(sessionv1.FailureKind_FAILURE_KIND_LIMIT_REACHED, "the model reached its output limit")
	case "blocked":
		fail(sessionv1.FailureKind_FAILURE_KIND_REFUSED, "blocked")
	case "error":
		// Classified as Aide's own sessions' failures, so the apps say what it was (工单 #105).
		t.IsError, t.Failure = true, (&provider.Failure{Kind: provider.Classify(message), Message: message}).Proto()
	default:
		fail(sessionv1.FailureKind_FAILURE_KIND_UNKNOWN, reason)
	}
	return t
}
