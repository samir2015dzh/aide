package claude

import (
	"cmp"
	"encoding/json"
	"fmt"
	"regexp"
	"slices"
	"strings"
	"sync/atomic"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Claude Code's own permission modes (工单 #200), as its CLI takes them
// (--permission-mode, and the set_permission_mode control request while it
// runs) and reports them (permissionMode of its system init and status
// lines): Claude Code 2.1.332's choices are acceptEdits, auto,
// bypassPermissions, manual, dontAsk and plan; "manual" is the mode it
// reports as "default" (renamed in 2.1.200, the old name still taken), so
// that is its id here, as claude-agent-acp names it too. A session in one
// of them runs with --permission-mode, and Claude Code decides each tool
// call itself; what it would ask the person is asked here, as a question
// (askPermission). Aide's three presets stay too: a session in one of
// them runs as before 工单 #200, --dangerously-skip-permissions and Aide's
// gate deciding each call.
const (
	ModeManual      = "default"
	ModeAcceptEdits = "acceptEdits"
	ModePlan        = "plan"
	ModeAuto        = "auto"
	ModeDontAsk     = "dontAsk"
	ModeBypass      = "bypassPermissions"
)

// NativeModes are Claude Code's own modes, by the names Claude Code gives
// them.
var NativeModes = []provider.Mode{
	{ID: ModeManual, Name: "Manual"},
	{ID: ModeAcceptEdits, Name: "Accept edits"},
	{ID: ModePlan, Name: "Plan"},
	{ID: ModeAuto, Name: "Auto"},
	{ID: ModeDontAsk, Name: "Don't Ask"},
	{ID: ModeBypass, Name: "Bypass Permissions"},
}

// Modes are what a Claude Code session can be started in or changed to:
// its own modes, then Aide's presets.
func Modes() []provider.Mode {
	return append(slices.Clone(NativeModes), provider.PresetModes()...)
}

// IsNative is whether mode is one of Claude Code's own modes.
func IsNative(mode string) bool {
	return slices.ContainsFunc(NativeModes, func(m provider.Mode) bool { return m.ID == mode })
}

// Tier is the preset a mode lets Claude Code act within without asking
// anyone, by Claude Code's own order of its modes (plan < manual = don't
// ask < accept edits < auto < bypass): plan, manual and don't-ask take
// reads only unasked (edits and commands are asked, or in don't-ask
// refused); accept edits takes edits too; auto and bypass take commands.
// A preset is its own tier; "" for anything else.
func Tier(mode string) string {
	switch mode {
	case ModePlan, ModeManual, ModeDontAsk, provider.PresetReadOnly:
		return provider.PresetReadOnly
	case ModeAcceptEdits, provider.PresetWorkspaceWrite:
		return provider.PresetWorkspaceWrite
	case ModeAuto, ModeBypass, provider.PresetFullAccess:
		return provider.PresetFullAccess
	}
	return ""
}

// Within is whether mode ("": DefaultMode) stays within ceiling, a preset
// a project holds its Claude Code sessions to ("": none), 工单 #200: its
// tier is the ceiling or below it.
func Within(mode, ceiling string) bool {
	order := []string{provider.PresetReadOnly, provider.PresetWorkspaceWrite, provider.PresetFullAccess}
	c := slices.Index(order, ceiling)
	if c < 0 {
		return true
	}
	t := slices.Index(order, Tier(cmp.Or(mode, DefaultMode)))
	return t >= 0 && t <= c
}

// modeList names the modes a session takes, for a refusal.
func modeList() string {
	var ids []string
	for _, m := range Modes() {
		ids = append(ids, m.ID)
	}
	return strings.Join(ids, ", ")
}

// permissionArgs start Claude Code in mode: one of its own with
// --permission-mode, bypass kept within reach for a change to it while it
// runs (--allow-dangerously-skip-permissions makes it an option, not the
// mode); a preset, or none, with every check skipped, Aide's gate deciding.
func permissionArgs(mode string) []string {
	if IsNative(mode) {
		return []string{"--permission-mode", mode, "--allow-dangerously-skip-permissions"}
	}
	return []string{"--dangerously-skip-permissions"}
}

// cliMode is the mode Claude Code itself runs in for a session in mode:
// its own, or for a preset bypass, Aide's gate deciding.
func cliMode(mode string) string {
	if IsNative(mode) {
		return mode
	}
	return ModeBypass
}

// modeGate is a session's gate: the preset its mode is, if it is one, then
// the ceiling the session is held to whatever its mode (工单 #200), then
// spec.Gate. In one of Claude Code's own modes only the ceiling limits it
// here; Claude Code decides the rest.
func modeGate(mode *atomic.Value, spec provider.StartSpec) provider.Gate {
	preset := func() string {
		if m := mode.Load().(string); !IsNative(m) {
			return m
		}
		return provider.PresetFullAccess
	}
	ceiling := cmp.Or(spec.Ceiling, provider.PresetFullAccess)
	return provider.LivePresetGate(preset, spec.WorkDir, provider.PresetGate(ceiling, spec.WorkDir, spec.Gate))
}

// setMode makes mode the session's, telling Claude Code the mode it is to
// run in when that changes (set_permission_mode). Switching into a native mode
// waits for Claude Code's control_response confirmation before relaxing s.mode
// so a rejected set_permission_mode can never leave the session unguarded under
// --dangerously-skip-permissions.
func (s *session) setMode(mode string) error {
	wantCLI := cliMode(mode)
	s.mu.Lock()
	if s.cliMode == "" {
		s.cliMode = cliMode(s.mode.Load().(string))
	}
	if s.cliMode == wantCLI {
		if !IsNative(mode) || s.pendingModeID == "" {
			s.mode.Store(mode)
			s.pendingModeID = ""
			s.pendingModeTo = ""
		} else {
			s.pendingModeTo = mode
		}
		s.mu.Unlock()
		return nil
	}
	prevMode := s.mode.Load().(string)
	prevCLI := s.cliMode
	prevPendingID := s.pendingModeID
	prevPendingTo := s.pendingModeTo
	s.reqSeq++
	id := fmt.Sprintf("aide-mode-%d", s.reqSeq)
	s.cliMode = wantCLI
	s.pendingModeID = id
	s.pendingModeTo = mode
	if !IsNative(mode) {
		// Switching into a preset: apply the gate immediately (fail-closed).
		s.mode.Store(mode)
	}
	s.mu.Unlock()
	if err := s.write(map[string]any{"type": "control_request", "request_id": id,
		"request": map[string]any{"subtype": "set_permission_mode", "mode": wantCLI}}); err != nil {
		s.mu.Lock()
		if s.pendingModeID == id {
			s.cliMode = prevCLI
			s.pendingModeID = prevPendingID
			s.pendingModeTo = prevPendingTo
			s.mode.Store(prevMode)
		}
		s.mu.Unlock()
		return err
	}
	return nil
}

func (s *session) handleControlResponse(raw json.RawMessage) {
	if len(raw) == 0 || s.titleResponse(raw) {
		return
	}
	var resp struct {
		Subtype   string `json:"subtype"`
		RequestID string `json:"request_id"`
	}
	if json.Unmarshal(raw, &resp) != nil || resp.RequestID == "" {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if resp.RequestID != s.pendingModeID {
		return
	}
	target := s.pendingModeTo
	s.pendingModeID = ""
	s.pendingModeTo = ""
	if resp.Subtype == "success" {
		if target != "" {
			s.mode.Store(target)
		}
	} else {
		// Claude Code rejected set_permission_mode: keep s.mode as-is and
		// restore s.cliMode to match the active mode so retries re-send.
		s.cliMode = cliMode(s.mode.Load().(string))
	}
}

// reportedMode is the mode a system line (init, status) says Claude Code
// runs in, when the session is in one of Claude Code's own modes and that
// is another: it is the session's mode then (工单 #200: what the session
// says is what runs — plan left once the plan was approved, or a mode
// Claude Code would not start in, auto where its account or model has
// none). A session in a preset runs Claude Code in bypass, Aide's gate
// holding it to the preset: its mode stays that.
func (s *session) reportedMode(b []byte) string {
	var l struct {
		PermissionMode string `json:"permissionMode"`
	}
	if json.Unmarshal(b, &l) != nil || !IsNative(l.PermissionMode) {
		return ""
	}
	s.mu.Lock()
	if s.pendingModeID != "" && s.pendingModeTo == l.PermissionMode {
		s.pendingModeID = ""
		s.pendingModeTo = ""
		s.cliMode = l.PermissionMode
		s.mode.Store(l.PermissionMode)
		s.mu.Unlock()
		return l.PermissionMode
	}
	s.mu.Unlock()
	cur := s.mode.Load().(string)
	if !IsNative(cur) || cur == l.PermissionMode || !s.mode.CompareAndSwap(cur, l.PermissionMode) {
		return ""
	}
	s.mu.Lock()
	if s.pendingModeID == "" {
		s.cliMode = l.PermissionMode
	}
	s.mu.Unlock()
	return l.PermissionMode
}

// The choices of a permission question.
const (
	PermAllow = "Allow"
	PermDeny  = "Deny"
)

var ansi = regexp.MustCompile(`\x1b\[[0-9;?]*[ -/]*[@-~]`)

// askPermission turns a permission request of Claude Code, in one of its
// own modes, into a question to the person (工单 #200): the call it would
// make, in its own words when it gives them, and why it asks (auto mode's
// check, a rule); for ExitPlanMode, the plan. Allow lets this call go;
// Deny, or anything typed instead, refuses it, the text telling Claude
// what to do instead. Unanswered, the machine declines it in time, which
// refuses it.
func (s *session) askPermission(id string, raw json.RawMessage) bool {
	var p struct {
		ToolName       string          `json:"tool_name"`
		Input          json.RawMessage `json:"input"`
		Title          string          `json:"title"`
		Description    string          `json:"description"`
		DecisionReason string          `json:"decision_reason"`
		BlockedPath    string          `json:"blocked_path"`
	}
	if json.Unmarshal(raw, &p) != nil || p.ToolName == "" {
		return false
	}
	clean := func(t string) string { return strings.TrimSpace(ansi.ReplaceAllString(t, "")) }
	header, text := "Permission", clean(p.Title)
	if p.ToolName == "ExitPlanMode" {
		var in struct {
			Plan string `json:"plan"`
		}
		json.Unmarshal(p.Input, &in)
		header, text = "Plan", strings.TrimSpace("Claude Code's plan is ready. Go ahead with it?\n\n"+clean(in.Plan))
	} else {
		if text == "" {
			text = "Claude Code asks to use " + p.ToolName
			if sum := Classify(p.ToolName, p.Input).Summary; sum != "" {
				text += ": " + sum
			}
		}
		for _, more := range []string{clean(p.Description), clean(p.DecisionReason), clean(p.BlockedPath)} {
			if more != "" && !strings.Contains(text, more) {
				text += "\n" + more
			}
		}
	}
	q := &provider.Question{ID: id, Items: []provider.QuestionItem{{ID: "1", Header: header, Text: text, AllowOther: true,
		Options: []provider.Option{{Label: PermAllow, Description: "Let it go ahead, this once"}, {Label: PermDeny, Description: "Refuse it; or type what it should do instead"}}}}}
	s.mu.Lock()
	if s.perms == nil {
		s.perms = map[string]permRequest{}
	}
	s.perms[id] = permRequest{toolName: p.ToolName, input: p.Input}
	s.mu.Unlock()
	s.emit(provider.Event{Kind: provider.EventQuestion, Question: q})
	return true
}

// answerPermission answers a permission question (askPermission); false
// when id is not one.
func (s *session) answerPermission(id string, r provider.Reply) (bool, error) {
	s.mu.Lock()
	perm, ok := s.perms[id]
	delete(s.perms, id)
	s.mu.Unlock()
	if !ok {
		return false, nil
	}
	allow, why := false, strings.TrimSpace(r.Message)
	if !r.Declined {
		for _, a := range r.Answers {
			allow = slices.Contains(a.Selected, PermAllow) && !slices.Contains(a.Selected, PermDeny)
			if t := strings.TrimSpace(a.Text); t != "" {
				allow, why = false, t
			}
		}
	}
	if allow && perm.toolName != "ExitPlanMode" && s.gate != nil {
		if d := s.gate(s.ctx, Classify(perm.toolName, perm.input)); !d.Allow {
			allow = false
			why = cmp.Or(d.Reason, "not permitted by Aide")
		}
	}
	resp := map[string]any{"behavior": "deny", "message": cmp.Or(why, "The person did not allow this.")}
	if allow {
		var in map[string]any
		if json.Unmarshal(perm.input, &in) != nil || in == nil {
			in = map[string]any{}
		}
		resp = map[string]any{"behavior": "allow", "updatedInput": in}
	}
	return true, s.write(map[string]any{"type": "control_response", "response": map[string]any{"subtype": "success", "request_id": id, "response": resp}})
}
