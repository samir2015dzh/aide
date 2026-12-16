package cli

// The JSON output contract (docs/cli-output.md): every command prints one
// document, {ok, exit_code, error, <data keys>}, with lowercase values,
// numbers as numbers and every field present.

import (
	"bytes"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"strconv"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/sessionstate"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// field is one key of a JSON object, in order.
type field struct {
	key string
	val any
}

// object is a JSON object whose keys keep their order.
type object []field

func (o object) MarshalJSON() ([]byte, error) {
	var b bytes.Buffer
	b.WriteByte('{')
	for i, f := range o {
		if i > 0 {
			b.WriteByte(',')
		}
		k, _ := json.Marshal(f.key)
		b.Write(k)
		b.WriteByte(':')
		v, err := encode(f.val)
		if err != nil {
			return nil, err
		}
		b.Write(v)
	}
	b.WriteByte('}')
	return b.Bytes(), nil
}

// encode is json.Marshal without escaping <, > and &.
func encode(v any) ([]byte, error) {
	var b bytes.Buffer
	e := json.NewEncoder(&b)
	e.SetEscapeHTML(false)
	if err := e.Encode(v); err != nil {
		return nil, err
	}
	return bytes.TrimRight(b.Bytes(), "\n"), nil
}

// errorJSON is the error of a document.
type errorJSON struct {
	Kind      string `json:"kind"`
	Message   string `json:"message"`
	Hint      string `json:"hint"`
	Retryable bool   `json:"retryable"`
}

// writeDoc prints a command's document: ok, exit_code and error, then the
// data keys in order.
func writeDoc(w io.Writer, err error, data ...field) {
	var ej *errorJSON
	code := exitOK
	if err != nil {
		code, ej = exitCode(err), errorView(err)
	}
	doc := append(object{{"ok", err == nil}, {"exit_code", code}, {"error", ej}}, data...)
	b, _ := encode(doc)
	var out bytes.Buffer
	json.Indent(&out, b, "", "  ")
	fmt.Fprintln(w, out.String())
}

// report prints the document of a JSON command and returns its error
// marked as reported, so Main prints nothing more.
func (a *app) report(w io.Writer, err error, data ...field) error {
	data = append(data, a.extra...)
	data = append(data, a.asField()...)
	// Under a name, the count would include the agent's other names'
	// messages: the post office can't tell whose they are.
	if a.inboxWaiting > 0 && a.as == "" {
		data = append(data, field{"inbox", object{{"waiting", a.inboxWaiting}}})
	}
	writeDoc(w, err, data...)
	if err == nil {
		return nil
	}
	return reported(err)
}

// asField says, in every document, which name the command ran as.
func (a *app) asField() []field {
	if a.as == "" {
		return nil
	}
	return []field{{"as", a.as}}
}

func reported(err error) error {
	var ee *exitError
	if errors.As(err, &ee) {
		c := *ee
		c.reported = true
		return &c
	}
	return &exitError{code: exitCode(err), kind: errorKind(err), err: err, reported: true}
}

// errorKind is the kind of a failed command (docs/cli-output.md §2).
func errorKind(err error) string {
	var ee *exitError
	if errors.As(err, &ee) && ee.kind != "" {
		return ee.kind
	}
	switch {
	case errors.Is(err, errNotLoggedIn):
		return "not_paired"
	case errors.Is(err, errRevoked), errors.Is(err, transport.ErrAdmission):
		return "revoked"
	case errors.Is(err, context.DeadlineExceeded):
		return "wait_timeout"
	}
	switch connect.CodeOf(err) {
	case connect.CodePermissionDenied, connect.CodeUnauthenticated:
		return "denied"
	case connect.CodeUnavailable:
		return "unreachable"
	case connect.CodeInvalidArgument:
		return "usage"
	case connect.CodeNotFound:
		return "not_found"
	case connect.CodeFailedPrecondition:
		return "invalid_state"
	case connect.CodeResourceExhausted:
		return "busy"
	case connect.CodeDeadlineExceeded:
		return "wait_timeout"
	}
	switch exitCode(err) {
	case exitUsage:
		return "usage"
	case exitDenied:
		return "denied"
	case exitUnavailable:
		return "unreachable"
	case exitTimeout:
		return "wait_timeout"
	case exitNeedsInput:
		return "needs_input"
	}
	return "internal"
}

func errorView(err error) *errorJSON {
	e := &errorJSON{Kind: errorKind(err)}
	e.Retryable = exitCode(err) == exitRetryable || e.Kind == "unreachable" // it may be back later
	msg := err
	var ee *exitError
	if errors.As(err, &ee) {
		msg, e.Hint, e.Retryable = ee.err, ee.hint, e.Retryable || ee.retryable
	}
	e.Message = msg.Error()
	if ce, ok := msg.(*connect.Error); ok {
		e.Message = ce.Message() // without the code, which is the kind
	}
	return e
}

// ---------------------------------------------------------------------------
// Values.

// enumName is the contract's spelling of an enum value: "SESSION_STATUS_IDLE" → "idle".
func enumName(v fmt.Stringer, prefix string) string {
	return strings.ToLower(strings.TrimPrefix(v.String(), prefix))
}

// timeJSON is a time in the contract's format, or nil.
func timeJSON(t time.Time) *string {
	if t.IsZero() {
		return nil
	}
	s := t.UTC().Format("2006-01-02T15:04:05.000Z07:00")
	return &s
}

func tsJSON(ts *timestamppb.Timestamp) *string {
	if ts == nil {
		return nil
	}
	return timeJSON(ts.AsTime())
}

type diffStatJSON struct {
	FilesChanged uint32 `json:"files_changed"`
	Insertions   uint32 `json:"insertions"`
	Deletions    uint32 `json:"deletions"`
}

func diffStatView(d *sessionv1.DiffStat) diffStatJSON {
	return diffStatJSON{d.GetFilesChanged(), d.GetInsertions(), d.GetDeletions()}
}

type usageJSON struct {
	InputTokens   uint64  `json:"input_tokens"`
	OutputTokens  uint64  `json:"output_tokens"`
	CostUSD       float64 `json:"cost_usd"`
	CostEstimated bool    `json:"cost_estimated,omitempty"`
}

func usageView(u *sessionv1.Usage) usageJSON {
	return usageJSON{u.GetInputTokens(), u.GetOutputTokens(), u.GetCostUsd(), u.GetCostEstimated()}
}

type failureJSON struct {
	Kind              string `json:"kind"`
	Message           string `json:"message"`
	Hint              string `json:"hint"`
	Retryable         bool   `json:"retryable"`
	RetryAfterSeconds uint32 `json:"retry_after_seconds"`
}

func failureView(f *sessionv1.Failure) *failureJSON {
	if f == nil {
		return nil
	}
	return &failureJSON{failureName(f.Kind), f.Message, f.Hint, f.Retryable, f.RetryAfterSeconds}
}

type questionJSON struct {
	QuestionID string     `json:"question_id"`
	Turn       uint32     `json:"turn"`
	Items      []itemJSON `json:"items"`
	AskedAt    *string    `json:"asked_at"`
	ExpiresAt  *string    `json:"expires_at"`
}

type itemJSON struct {
	ID          string       `json:"id"`
	Header      string       `json:"header"`
	Text        string       `json:"text"`
	Options     []optionJSON `json:"options"`
	MultiSelect bool         `json:"multi_select"`
	AllowOther  bool         `json:"allow_other"`
	Secret      bool         `json:"secret"`
}

type optionJSON struct {
	Label       string `json:"label"`
	Description string `json:"description"`
}

func questionView(q *sessionv1.Question) *questionJSON {
	if q == nil {
		return nil
	}
	out := &questionJSON{QuestionID: q.QuestionId, Turn: q.Turn, Items: []itemJSON{}, AskedAt: tsJSON(q.AskedAt), ExpiresAt: tsJSON(q.ExpiresAt)}
	for _, it := range q.Items {
		i := itemJSON{ID: it.Id, Header: it.Header, Text: it.Text, Options: []optionJSON{}, MultiSelect: it.MultiSelect, AllowOther: it.AllowOther, Secret: it.Secret}
		for _, o := range it.Options {
			i.Options = append(i.Options, optionJSON{o.Label, o.Description})
		}
		out.Items = append(out.Items, i)
	}
	return out
}

// sessionJSON is a session as the contract shows it.
type sessionJSON struct {
	SessionID    string        `json:"session_id"`
	Title        string        `json:"title"`
	Project      string        `json:"project"`
	Machine      string        `json:"machine"`
	MachineID    string        `json:"machine_id"`
	ProjectID    string        `json:"project_id"`
	Agent        string        `json:"agent"`
	AgentSession string        `json:"agent_session_id"`
	Mode         string        `json:"mode"`
	Model        string        `json:"model"`
	Effort       string        `json:"effort"`
	Requested    requestedJSON `json:"requested"`
	Workspace    string        `json:"workspace"`
	Branch       string        `json:"branch"`
	Repo         string        `json:"repo"`
	RepoBranch   string        `json:"repo_branch"`
	Status       string        `json:"status"`
	Turns        uint32        `json:"turns"`
	CurrentTool  string        `json:"current_tool"`
	LastMessage  string        `json:"last_message"`
	Result       string        `json:"result"`
	Question     *questionJSON `json:"question"`
	LastFailure  *failureJSON  `json:"last_failure"`
	DiffStat     diffStatJSON  `json:"diff_stat"`
	Usage        usageJSON     `json:"usage"`
	LastEventSeq uint64        `json:"last_event_seq"`
	CreatedBy    string        `json:"created_by"`
	CreatedAt    *string       `json:"created_at"`
	UpdatedAt    *string       `json:"updated_at"`
	// What it is doing and how fresh that is (docs/session-states.md,
	// internal/sessionstate): never one folded into the other.
	State         string  `json:"state"`
	Link          string  `json:"link"`
	StateText     string  `json:"state_text"`
	Stale         bool    `json:"stale"`
	MachineOnline bool    `json:"machine_online"`
	ReadAt        *string `json:"read_at"`
	HeartbeatAt   *string `json:"heartbeat_at"`
	HeartbeatAge  *int64  `json:"heartbeat_age_seconds"`
	LastEventAt   *string `json:"last_event_at"`
	LastEventAge  *int64  `json:"last_event_age_seconds"`
	StalledFor    int64   `json:"stalled_seconds"`
	// What it was started expecting and the check of it at its last
	// turn's end (工单 #274); left out for a session that expects nothing.
	ExpectedOutputs []string         `json:"expected_outputs,omitempty"`
	OutputCheck     *outputCheckJSON `json:"output_check,omitempty"`
	// What its agent left running in the background between turns, that
	// wakes the session when it ends (工单 #276); left out when nothing is.
	BackgroundTasks []string `json:"background_tasks,omitempty"`
	// Started expecting a pull request; why its last turn is not the end
	// of its work; where its last receipt went (工单 #277). Each left out
	// when unset.
	ExpectPullRequest bool            `json:"expect_pull_request,omitempty"`
	Unfinished        *unfinishedJSON `json:"unfinished,omitempty"`
	Receipt           *receiptJSON    `json:"receipt,omitempty"`
}

// requestedJSON is the model, effort and mode the client that started a
// session asked for, "" for one it named none of; the session's model,
// effort and mode are what it runs with (工单 #280).
type requestedJSON struct {
	Model  string `json:"model"`
	Effort string `json:"effort"`
	Mode   string `json:"mode"`
}

// unfinishedJSON is why a turn that ended is not the end of its session's
// work (工单 #277): reasons, each a kind ("background", "says_unfinished",
// "outputs_missing", "no_pull_request", "background_stopped") and what.
type unfinishedJSON struct {
	Turn    uint32              `json:"turn"`
	Reasons []unfinishedWhyJSON `json:"reasons"`
	At      *string             `json:"at"`
}

type unfinishedWhyJSON struct {
	Kind   string `json:"kind"`
	Detail string `json:"detail"`
}

func unfinishedView(u *sessionv1.TurnUnfinished) *unfinishedJSON {
	if u == nil {
		return nil
	}
	v := &unfinishedJSON{Turn: u.Turn, Reasons: []unfinishedWhyJSON{}, At: tsJSON(u.At)}
	for _, r := range u.Reasons {
		v.Reasons = append(v.Reasons, unfinishedWhyJSON{strings.ToLower(strings.TrimPrefix(r.Kind.String(), "KIND_")), r.Detail})
	}
	return v
}

// receiptJSON is what became of a session's last receipt (工单 #277): per
// recipient, state "sent", "waiting" or "dropped", and why.
type receiptJSON struct {
	Turn       uint32                 `json:"turn"`
	Kind       string                 `json:"kind"`
	Recipients []receiptRecipientJSON `json:"recipients"`
}

type receiptRecipientJSON struct {
	Inbox          string  `json:"inbox"`
	As             string  `json:"as"`
	State          string  `json:"state"`
	Reason         string  `json:"reason,omitempty"`
	At             *string `json:"at"`
	MessageID      string  `json:"message_id"`
	RedirectedFrom string  `json:"redirected_from,omitempty"`
}

func receiptView(r *sessionv1.ReceiptDelivery) *receiptJSON {
	if r == nil {
		return nil
	}
	v := &receiptJSON{Turn: r.Turn, Kind: r.Kind, Recipients: []receiptRecipientJSON{}}
	for _, t := range r.Recipients {
		v.Recipients = append(v.Recipients, receiptRecipientJSON{Inbox: t.Inbox, As: t.Name, State: strings.ToLower(strings.TrimPrefix(t.State.String(), "STATE_")),
			Reason: t.Reason, At: tsJSON(t.At), MessageID: t.MessageId, RedirectedFrom: t.RedirectedFrom})
	}
	return v
}

// outputCheckJSON is a session's check of its expected outputs: state
// "complete" or "missing", and those missing.
type outputCheckJSON struct {
	State     string   `json:"state"`
	Missing   []string `json:"missing"`
	Turn      uint32   `json:"turn"`
	CheckedAt *string  `json:"checked_at"`
}

func outputCheckView(c *sessionv1.OutputCheck) *outputCheckJSON {
	if c == nil {
		return nil
	}
	return &outputCheckJSON{State: strings.ToLower(strings.TrimPrefix(c.State.String(), "STATE_")), Missing: append([]string{}, c.Missing...),
		Turn: c.Turn, CheckedAt: tsJSON(c.CheckedAt)}
}

// sessionView is s, on the machine named machine.
func sessionView(s *sessionv1.Session, machine string) *sessionJSON {
	if s == nil {
		return nil
	}
	p := s.GetProgress()
	last := "" // what the agent says during a turn; once it is over, see Result
	if turnInProgress(s.Status) {
		last = p.GetLastMessageExcerpt()
	}
	v := &sessionJSON{SessionID: s.SessionId, Title: s.Title, Project: machine + "/" + s.ProjectId, Machine: machine, MachineID: s.MachineId, ProjectID: s.ProjectId,
		Agent: s.Agent, AgentSession: s.ProviderSessionRef, Mode: s.Mode, Model: s.Model, Effort: s.Effort,
		Requested: requestedJSON{s.RequestedModel, s.RequestedEffort, s.RequestedMode}, Workspace: workspaceName(s.Workspace), Branch: s.Branch, Repo: s.Repo, RepoBranch: s.RepoBranch, Status: statusName(s.Status),
		Turns: p.GetTurnCount(), CurrentTool: p.GetCurrentTool(), LastMessage: last, Result: s.Result,
		Question: questionView(p.GetPendingQuestion()), LastFailure: failureView(p.GetLastFailure()), DiffStat: diffStatView(p.GetDiffStat()),
		Usage: usageView(p.GetUsage()), LastEventSeq: p.GetLastEventSeq(), CreatedBy: s.CreatedBy, CreatedAt: tsJSON(s.CreatedAt), UpdatedAt: tsJSON(s.UpdatedAt),
		ExpectedOutputs: s.ExpectedOutputs, OutputCheck: outputCheckView(s.OutputCheck), BackgroundTasks: s.BackgroundTasks,
		ExpectPullRequest: s.ExpectPullRequest, Unfinished: unfinishedView(s.Unfinished), Receipt: receiptView(s.Receipt)}
	// Read from its machine just now: that answer is its heartbeat.
	now := time.Now()
	v.withState(s, sessionstate.Machine{Known: true}, true, now, now, now)
	return v
}

// heldView is s as this client last read it, at readAt, from a machine it
// cannot read now (unreachable says why), last heard from at heard: last
// known, its link checking or lost.
func heldView(s *sessionv1.Session, machine, unreachable string, heard, readAt time.Time) *sessionJSON {
	v := sessionView(s, machine)
	if heard.Before(readAt) {
		heard = readAt // it answered then
	}
	v.withState(s, sessionstate.Machine{Known: true, Unreachable: cmp.Or(unreachable, "offline"), HeardAt: heard}, false, heard, readAt, time.Now())
	return v
}

// withState sets what v says of the session's state and freshness, at now.
func (v *sessionJSON) withState(s *sessionv1.Session, m sessionstate.Machine, online bool, heard, readAt, now time.Time) {
	sv := sessionstate.Of(s, m, cliLimits(), now)
	v.State, v.Link, v.StateText = sessionstate.StateName(sv.State), sessionstate.LinkName(sv.Link), sv.Text()
	v.Stale, v.MachineOnline = !sv.Live(), online
	v.ReadAt, v.HeartbeatAt, v.HeartbeatAge = timeJSON(readAt), nil, nil
	if !heard.IsZero() {
		v.HeartbeatAt, v.HeartbeatAge = timeJSON(heard), seconds(now.Sub(heard))
	}
	v.LastEventAt, v.LastEventAge = nil, nil
	if !sv.LastEventAt.IsZero() {
		v.LastEventAt, v.LastEventAge = timeJSON(sv.LastEventAt), seconds(now.Sub(sv.LastEventAt))
	}
	v.StalledFor = 0
	if sv.Link == sessionv1.SessionLink_SESSION_LINK_STALLED {
		v.StalledFor = *seconds(sv.Quiet)
	}
}

func seconds(d time.Duration) *int64 {
	n := int64(max(d, 0) / time.Second)
	return &n
}

// cliLimits are the limits states are worked out with: the defaults, or
// AIDE_LOST_AFTER and AIDE_STALL_AFTER.
var cliLimits = sync.OnceValue(sessionstate.FromEnv)

// eventView is an event as the contract shows it: common fields, then
// the fields of its type.
func eventView(e *sessionv1.SessionEvent) object {
	turnStr, _, _ := strings.Cut(e.TurnId, ".")
	turn, _ := strconv.Atoi(turnStr)
	o := object{{"seq", e.Seq}, {"ts", tsJSON(e.Ts)}, {"turn", turn}}
	typed := func(t string, fs ...field) object { return append(append(o, field{"type", t}), fs...) }
	switch k := e.Kind.(type) {
	case *sessionv1.SessionEvent_Status:
		return typed("status", field{"status", statusName(k.Status.Status)}, field{"reason", k.Status.Reason})
	case *sessionv1.SessionEvent_TurnStarted:
		return typed("turn_started", field{"asker", k.TurnStarted.Asker}, field{"woken", k.TurnStarted.Woken}, field{"woken_by", k.TurnStarted.WokenBy})
	case *sessionv1.SessionEvent_AgentControl:
		c := k.AgentControl
		return typed("agent_control", field{"action", c.Action}, field{"by", c.By}, field{"by_name", c.ByName})
	case *sessionv1.SessionEvent_BackgroundStopped:
		return typed("background_stopped", field{"tasks", append([]string{}, k.BackgroundStopped.Tasks...)}, field{"reason", k.BackgroundStopped.Reason})
	case *sessionv1.SessionEvent_MessageReceived:
		m := k.MessageReceived
		return typed("message_received", field{"message_id", m.MessageId}, field{"from", m.From}, field{"from_name", m.FromName}, field{"text", m.Text},
			field{"in_reply_to", m.InReplyTo}, field{"delivered", m.Delivered}, field{"attachments", attachmentsView(m.Attachments)})
	case *sessionv1.SessionEvent_MessageSent:
		m := k.MessageSent
		return typed("message_sent", field{"message_id", m.MessageId}, field{"to", m.To}, field{"to_name", m.ToName}, field{"text", m.Text}, field{"in_reply_to", m.InReplyTo})
	case *sessionv1.SessionEvent_WorkspaceRequest:
		return append(o, field{"type", "workspace_request"}, field{"workspace_request", workspaceRequestView(k.WorkspaceRequest)})
	case *sessionv1.SessionEvent_UserMessage:
		return typed("user_message", field{"text", k.UserMessage.Text}, field{"attachments", attachmentsView(k.UserMessage.Attachments)}, field{"from", k.UserMessage.From}, field{"from_name", k.UserMessage.FromName})
	case *sessionv1.SessionEvent_AgentMessage:
		return typed("agent_message", field{"text", k.AgentMessage.Text})
	case *sessionv1.SessionEvent_ToolCall:
		c := k.ToolCall
		return typed("tool_call", field{"call_id", c.CallId}, field{"kind", c.Kind}, field{"name", c.Name}, field{"summary", c.Summary},
			field{"decision", c.Decision}, field{"reason", c.Reason})
	case *sessionv1.SessionEvent_ToolResult:
		r := k.ToolResult
		return typed("tool_result", field{"call_id", r.CallId}, field{"summary", r.Summary}, field{"is_error", r.IsError}, field{"truncated", r.Truncated})
	case *sessionv1.SessionEvent_TurnCompleted:
		tc := k.TurnCompleted
		return typed("turn_completed", field{"result", tc.Result}, field{"is_error", tc.IsError}, field{"failure", failureView(tc.Failure)},
			field{"diff_stat", diffStatView(tc.DiffStat)}, field{"usage", usageView(tc.Usage)}, field{"commit", tc.Commit})
	case *sessionv1.SessionEvent_RolledBack:
		r := k.RolledBack
		return typed("rolled_back", field{"to_turn", r.Turn}, field{"last_turn", r.LastTurn}, field{"commit", r.Commit},
			field{"discarded_commit", r.DiscardedCommit}, field{"by", r.By})
	case *sessionv1.SessionEvent_Error:
		return typed("error", field{"message", k.Error.Message}, field{"failure", failureView(k.Error.Failure)})
	case *sessionv1.SessionEvent_QuestionAsked:
		return typed("question_asked", field{"question", questionView(k.QuestionAsked.Question)})
	case *sessionv1.SessionEvent_QuestionResolved:
		r := k.QuestionResolved
		answers := []object{}
		for _, x := range r.Answers {
			sel := x.Selected
			if sel == nil {
				sel = []string{}
			}
			answers = append(answers, object{{"item_id", x.ItemId}, {"selected", sel}, {"text", x.Text}})
		}
		return typed("question_resolved", field{"question_id", r.QuestionId}, field{"resolution", enumName(r.Resolution, "QUESTION_RESOLUTION_")},
			field{"by", r.By}, field{"answers", answers})
	}
	return typed("unknown")
}

// insightsView is a session's review (docs/cli-output.md §4, Insights).
func insightsView(in *sessionv1.SessionInsights) object {
	turns := []object{}
	for _, t := range in.Turns {
		turns = append(turns, object{{"turn", t.Turn}, {"started_at", tsJSON(t.StartedAt)}, {"ended_at", tsJSON(t.EndedAt)},
			{"duration_ms", t.DurationMs}, {"question_wait_ms", t.QuestionWaitMs}, {"tool_calls", t.ToolCalls}, {"tool_errors", t.ToolErrors},
			{"auto_retries", t.AutoRetries}, {"failure", failureName(t.Failure)}, {"diff_stat", diffStatView(t.DiffStat)}, {"usage", usageView(t.Usage)}, {"rolled_back", t.RolledBack}})
	}
	failures := []object{}
	for _, f := range in.Failures {
		failures = append(failures, object{{"kind", failureName(f.Kind)}, {"count", f.Count}})
	}
	questions := []object{}
	for _, q := range in.Questions {
		res := ""
		if q.Resolution != sessionv1.QuestionResolution_QUESTION_RESOLUTION_UNSPECIFIED {
			res = enumName(q.Resolution, "QUESTION_RESOLUTION_")
		}
		questions = append(questions, object{{"question_id", q.QuestionId}, {"turn", q.Turn}, {"asked_at", tsJSON(q.AskedAt)},
			{"resolution", res}, {"wait_ms", q.WaitMs}, {"texts", append([]string{}, q.Texts...)}})
	}
	tools := []object{}
	for _, t := range in.Tools {
		tools = append(tools, object{{"kind", t.Kind}, {"calls", t.Calls}, {"errors", t.Errors}})
	}
	findings := []object{}
	for _, f := range in.Findings {
		findings = append(findings, object{{"code", f.Code}, {"text", f.Text}})
	}
	return object{{"session_id", in.SessionId}, {"last_event_seq", in.LastEventSeq}, {"generated_at", tsJSON(in.GeneratedAt)},
		{"turns", turns}, {"busy_ms", in.BusyMs}, {"question_wait_ms", in.QuestionWaitMs}, {"failed_turns", in.FailedTurns},
		{"failures", failures}, {"auto_retries", in.AutoRetries}, {"retried_turns", in.RetriedTurns}, {"stalls", in.Stalls}, {"interrupts", in.Interrupts},
		{"rollbacks", in.Rollbacks}, {"discarded_turns", in.DiscardedTurns},
		{"questions", questions}, {"tools", tools}, {"diff_stat", diffStatView(in.DiffStat)}, {"usage", usageView(in.Usage)},
		{"findings", findings}, {"suggested_prompt", in.SuggestedPrompt}, {"markdown", in.Markdown}}
}

// attachmentsView lists a message's files: name, type and size, and where
// the machine saved each.
func attachmentsView(files []*sessionv1.AttachmentInfo) []object {
	atts := []object{}
	for _, f := range files {
		atts = append(atts, object{{"name", f.Name}, {"media_type", f.MediaType}, {"size", f.Size}, {"path", f.Path}, {"sha256", f.Sha256}, {"image", f.Image}})
	}
	return atts
}
