package machine

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"math"
	"slices"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

const (
	kQuotaPolicyPrefix = "quota_policy/"
	kAccountSwitchLog  = "account_switch_log"
	kQuotaResumes      = "quota_resumes"
	maxSwitchLogItems  = 200
)

type usageSample struct {
	At          time.Time
	Utilization float64
	ResetsAt    time.Time
}

type quotaRecoveryState struct {
	mu          sync.Mutex
	samples     map[string][]usageSample // "agent|account|windowKey" -> samples
	resumes     map[string]*time.Timer   // sessionID -> scheduled wait-for-reset timer
	resumeAt    map[string]time.Time     // sessionID -> scheduled resume timestamp
	resumeCount map[string]int           // sessionID -> consecutive auto-resumes
	resumeTurn  map[string]uint32        // sessionID -> the turn the quota ended
	// now, look: the wall clock, and how long a resume's timer waits at
	// most before it looks at it again (tests).
	now  func() time.Time
	look time.Duration
}

func (q *quotaRecoveryState) clock() time.Time {
	if q.now != nil {
		return q.now()
	}
	return time.Now()
}

// quotaResume is a session's resume after a quota reset as it is kept, so
// that it outlives a restart (工单 #297 #4); At is zero for a count alone.
type quotaResume struct {
	At    time.Time `json:"at,omitzero"`
	Turn  uint32    `json:"turn,omitempty"`
	Count int       `json:"count,omitempty"`
}

func (q *quotaRecoveryState) initLocked() {
	if q.samples == nil {
		q.samples = map[string][]usageSample{}
	}
	if q.resumes == nil {
		q.resumes = map[string]*time.Timer{}
	}
	if q.resumeAt == nil {
		q.resumeAt = map[string]time.Time{}
	}
	if q.resumeCount == nil {
		q.resumeCount = map[string]int{}
	}
	if q.resumeTurn == nil {
		q.resumeTurn = map[string]uint32{}
	}
}

// observeAndAnnotateUsage records current usage samples and fills burn rate,
// projected exhaustion time, and pace classification onto each UsageWindow (工单 #265).
func (n *Machine) observeAndAnnotateUsage(agent, account string, u *machinev1.ClaudeUsage, now time.Time) *machinev1.ClaudeUsage {
	if u == nil {
		return nil
	}
	cp := proto.Clone(u).(*machinev1.ClaudeUsage)
	if len(cp.Windows) == 0 {
		return cp
	}
	n.qr.mu.Lock()
	defer n.qr.mu.Unlock()
	n.qr.initLocked()

	for _, w := range cp.Windows {
		key := fmt.Sprintf("%s|%s|%s|%s", agent, account, w.Key, w.Label)
		var resetsAt time.Time
		if w.ResetsAt != nil {
			resetsAt = w.ResetsAt.AsTime()
		}
		list := n.qr.samples[key]
		// Reset history when window resets or utilization dropped significantly.
		if len(list) > 0 {
			last := list[len(list)-1]
			if (!resetsAt.IsZero() && !last.ResetsAt.IsZero() && resetsAt.Sub(last.ResetsAt).Abs() > 5*time.Minute) ||
				w.Utilization+5 < last.Utilization {
				list = nil
			}
		}
		// Append sample if distinct timestamp (avoid flooding duplicate ticks).
		if len(list) == 0 || now.Sub(list[len(list)-1].At) >= 30*time.Second || math.Abs(w.Utilization-list[len(list)-1].Utilization) >= 0.5 {
			list = append(list, usageSample{At: now, Utilization: w.Utilization, ResetsAt: resetsAt})
		}
		// Keep samples from last 2 hours (max 120 points).
		cutoff := now.Add(-2 * time.Hour)
		firstKeep := 0
		for firstKeep < len(list) && list[firstKeep].At.Before(cutoff) {
			firstKeep++
		}
		list = list[firstKeep:]
		if len(list) > 120 {
			list = list[len(list)-120:]
		}
		n.qr.samples[key] = list

		rate, eta, beforeReset, pace := forecastWindow(w.Key, w.Utilization, resetsAt, list, now)
		w.BurnRatePerHour = rate
		if !eta.IsZero() {
			w.EstimatedExhaustionAt = timestamppb.New(eta)
		} else {
			w.EstimatedExhaustionAt = nil
		}
		w.ExhaustsBeforeReset = beforeReset
		w.PaceStatus = pace
	}
	return cp
}

// forecastWindow estimates burn rate (percentage points / hour), projected 100%
// exhaustion timestamp, whether exhaustion arrives before reset, and pace status.
func forecastWindow(key string, util float64, resetsAt time.Time, samples []usageSample, now time.Time) (ratePerHour float64, eta time.Time, beforeReset bool, pace string) {
	if util >= 100 {
		return 0, now, true, "exhausted"
	}
	// Prefer recent sample slope when >=2 samples span >=1 minute with positive delta.
	if len(samples) >= 2 {
		first := samples[0]
		last := samples[len(samples)-1]
		dtHours := last.At.Sub(first.At).Hours()
		du := last.Utilization - first.Utilization
		if dtHours >= (1.0/60.0) && du > 0 {
			ratePerHour = du / dtHours
		}
	}
	// Fallback to whole-window average burn rate when window duration is known and >=10% elapsed.
	if ratePerHour <= 0 && !resetsAt.IsZero() && resetsAt.After(now) && util > 0 {
		if winDur := inferredWindowDuration(key); winDur > 0 {
			start := resetsAt.Add(-winDur)
			elapsed := now.Sub(start)
			if elapsed > 0 && elapsed.Seconds()/winDur.Seconds() >= 0.10 {
				ratePerHour = util / elapsed.Hours()
			}
		}
	}
	if ratePerHour > 0 {
		hoursLeft := (100.0 - util) / ratePerHour
		if hoursLeft >= 0 && hoursLeft < 24*365 {
			eta = now.Add(time.Duration(hoursLeft * float64(time.Hour)))
			if !resetsAt.IsZero() && eta.Before(resetsAt) {
				beforeReset = true
			}
		}
	}
	switch {
	case util >= 85 || beforeReset:
		pace = "tight"
	case util <= 0 && ratePerHour <= 0:
		pace = "idle"
	case ratePerHour <= 0:
		pace = "early"
	default:
		pace = "ok"
	}
	return math.Round(ratePerHour*100) / 100, eta, beforeReset, pace
}

func inferredWindowDuration(key string) time.Duration {
	l := strings.ToLower(key)
	switch {
	case strings.Contains(l, "five_hour") || strings.Contains(l, "5h"):
		return 5 * time.Hour
	case strings.Contains(l, "seven_day") || strings.Contains(l, "7d") || strings.Contains(l, "week"):
		return 7 * 24 * time.Hour
	case strings.Contains(l, "day") || strings.Contains(l, "24h"):
		return 24 * time.Hour
	default:
		return 0
	}
}

// DefaultQuotaRecoveryPolicy returns the safe default policy for agent:
// multi-account auto-switch is STRICTLY OFF by default (owner ruling 2026-12-08, 工单 #265).
func DefaultQuotaRecoveryPolicy(agent string) *machinev1.QuotaRecoveryPolicy {
	return &machinev1.QuotaRecoveryPolicy{
		Agent:               agent,
		AutoResumeOnReset:   false,
		AutoHandoffFallback: false,
		AutoSwitchAccount:   false,
	}
}

func (n *Machine) quotaRecoveryPolicy(agent string) *machinev1.QuotaRecoveryPolicy {
	agent = strings.TrimSpace(agent)
	if agent == "" {
		return DefaultQuotaRecoveryPolicy("")
	}
	b, err := n.st.Get(kQuotaPolicyPrefix + agent)
	if err != nil || len(b) == 0 {
		return DefaultQuotaRecoveryPolicy(agent)
	}
	p := &machinev1.QuotaRecoveryPolicy{}
	if proto.Unmarshal(b, p) != nil {
		return DefaultQuotaRecoveryPolicy(agent)
	}
	p.Agent = agent
	return p
}

// GetQuotaRecoveryPolicy returns stored recovery policies for one agent or all known agents (工单 #265).
func (n *Machine) GetQuotaRecoveryPolicy(req *machinev1.GetQuotaRecoveryPolicyRequest) (*machinev1.GetQuotaRecoveryPolicyResponse, error) {
	if a := strings.TrimSpace(req.GetAgent()); a != "" {
		return &machinev1.GetQuotaRecoveryPolicyResponse{
			Policies: []*machinev1.QuotaRecoveryPolicy{n.quotaRecoveryPolicy(a)},
		}, nil
	}
	var out []*machinev1.QuotaRecoveryPolicy
	for _, a := range AgentNames() {
		out = append(out, n.quotaRecoveryPolicy(a))
	}
	return &machinev1.GetQuotaRecoveryPolicyResponse{Policies: out}, nil
}

// SetQuotaRecoveryPolicy persists an agent's quota recovery policy (工单 #265).
// Enabling multi-account auto-switch requires explicit risk acknowledgement.
func (n *Machine) SetQuotaRecoveryPolicy(req *machinev1.SetQuotaRecoveryPolicyRequest) (*machinev1.SetQuotaRecoveryPolicyResponse, error) {
	p := req.GetPolicy()
	if p == nil || strings.TrimSpace(p.Agent) == "" {
		return nil, cerr(connect.CodeInvalidArgument, "policy.agent is required")
	}
	cp := proto.Clone(p).(*machinev1.QuotaRecoveryPolicy)
	cp.Agent = strings.TrimSpace(cp.Agent)
	if cp.AutoSwitchAccount && !cp.AutoSwitchRiskAcknowledged {
		return nil, cerrReason(
			connect.CodeFailedPrecondition,
			"auto_switch_risk_ack_required",
			map[string]string{"agent": cp.Agent},
			"enabling multi-account auto-switch requires explicit acknowledgement of provider terms-of-service risk",
		)
	}
	prev := n.quotaRecoveryPolicy(cp.Agent)
	if cp.AutoSwitchAccount {
		if !prev.AutoSwitchAccount || cp.AutoSwitchEnabledAt == nil {
			cp.AutoSwitchEnabledAt = timestamppb.Now()
		}
	} else {
		cp.AutoSwitchEnabledAt = nil
	}
	raw, err := proto.Marshal(cp)
	if err != nil {
		return nil, err
	}
	if err := n.st.Set(kQuotaPolicyPrefix+cp.Agent, raw); err != nil {
		return nil, err
	}
	n.audit.Log(AuditRecord{
		Kind:     "quota.policy",
		Subject:  "owner",
		Session:  cp.Agent,
		Decision: "allow",
		Detail: fmt.Sprintf("auto_resume=%v auto_handoff=%v auto_switch=%v",
			cp.AutoResumeOnReset, cp.AutoHandoffFallback, cp.AutoSwitchAccount),
	})
	n.kickStatus()
	if cp.AutoResumeOnReset && !prev.AutoResumeOnReset {
		n.resumeWaitingOnQuota(cp.Agent)
	}
	return &machinev1.SetQuotaRecoveryPolicyResponse{Policy: cp}, nil
}

// resumeWaitingOnQuota schedules the resume of agent's sessions that the
// quota stopped before auto-resume was on, as it would have been had it
// been on then (所有者 2026-12-18 裁定，工单 #293 跟进: turned on from a
// session's failure, it resumes that session too): live, idle or crashed
// with their last turn failed on quota, none scheduled yet.
func (n *Machine) resumeWaitingOnQuota(agent string) {
	n.sessions.mu.Lock()
	ls := make([]*live, 0, len(n.sessions.live))
	for _, l := range n.sessions.live {
		ls = append(ls, l)
	}
	n.sessions.mu.Unlock()
	for _, l := range ls {
		l.mu.Lock()
		st, f, turn := l.row.Status, l.row.Progress.GetLastFailure(), l.row.Progress.GetTurnCount()
		waiting := l.row.Agent == agent && f.GetKind() == sessionv1.FailureKind_FAILURE_KIND_QUOTA &&
			(st == sessionv1.SessionStatus_SESSION_STATUS_IDLE || st == sessionv1.SessionStatus_SESSION_STATUS_CRASHED)
		l.mu.Unlock()
		if !waiting {
			continue
		}
		n.qr.mu.Lock()
		n.qr.initLocked()
		_, scheduled := n.qr.resumeAt[l.id]
		n.qr.mu.Unlock()
		if scheduled {
			continue
		}
		n.scheduleQuotaResume(l.id, n.nextQuotaResetTime(agent, f.GetRetryAfterSeconds()), turn, &Principal{Kind: PrincipalOwner})
	}
}

func (n *Machine) appendAccountSwitchLog(rec *machinev1.AccountSwitchRecord) {
	if rec.RecordId == "" {
		rec.RecordId = newID("sw_")
	}
	if rec.At == nil {
		rec.At = timestamppb.Now()
	}
	n.qr.mu.Lock()
	defer n.qr.mu.Unlock()
	list := n.loadAccountSwitchLogLocked()
	list = append([]*machinev1.AccountSwitchRecord{rec}, list...)
	if len(list) > maxSwitchLogItems {
		list = list[:maxSwitchLogItems]
	}
	var encoded [][]byte
	for _, item := range list {
		if b, err := proto.Marshal(item); err == nil {
			encoded = append(encoded, b)
		}
	}
	if raw, err := json.Marshal(encoded); err == nil {
		_ = n.st.Set(kAccountSwitchLog, raw)
	}
	n.audit.Log(AuditRecord{
		Kind:     "quota.account_switch",
		Subject:  "machine",
		Session:  rec.SessionId,
		Decision: fmt.Sprintf("ok=%v", rec.Ok),
		Detail:   fmt.Sprintf("agent=%s %s -> %s (%s)", rec.Agent, rec.FromAccount, rec.ToAccount, rec.Reason),
	})
}

func (n *Machine) loadAccountSwitchLogLocked() []*machinev1.AccountSwitchRecord {
	raw, err := n.st.Get(kAccountSwitchLog)
	if err != nil || len(raw) == 0 {
		return nil
	}
	var encoded [][]byte
	if json.Unmarshal(raw, &encoded) != nil {
		return nil
	}
	out := make([]*machinev1.AccountSwitchRecord, 0, len(encoded))
	for _, b := range encoded {
		rec := &machinev1.AccountSwitchRecord{}
		if proto.Unmarshal(b, rec) == nil {
			out = append(out, rec)
		}
	}
	return out
}

// ListAccountSwitchLog returns the audit trail of multi-account switches (工单 #265).
func (n *Machine) ListAccountSwitchLog(req *machinev1.ListAccountSwitchLogRequest) (*machinev1.ListAccountSwitchLogResponse, error) {
	n.qr.mu.Lock()
	all := n.loadAccountSwitchLogLocked()
	n.qr.mu.Unlock()
	agent := strings.TrimSpace(req.GetAgent())
	limit := int(req.GetLimit())
	if limit <= 0 || limit > maxSwitchLogItems {
		limit = 50
	}
	var out []*machinev1.AccountSwitchRecord
	for _, r := range all {
		if agent != "" && r.Agent != agent {
			continue
		}
		out = append(out, r)
		if len(out) >= limit {
			break
		}
	}
	return &machinev1.ListAccountSwitchLogResponse{Records: out}, nil
}

// TriggerQuotaRecovery executes one of the 3 quota recovery paths for a session (工单 #265):
// - "wait_reset": schedules automatic resume at the agent's next quota reset time (or retry delay).
// - "handoff": hands the session off to fallback_agent (or the policy's fallback order) via #266.
// - "switch_account": switches to another configured account on the same agent and logs an audit record.
func (n *Machine) TriggerQuotaRecovery(ctx context.Context, p *Principal, req *machinev1.TriggerQuotaRecoveryRequest) (*machinev1.TriggerQuotaRecoveryResponse, error) {
	sid := strings.TrimSpace(req.GetSessionId())
	if sid == "" {
		return nil, cerr(connect.CodeInvalidArgument, "session_id is required")
	}
	l, row, err := n.sessions.find(p, sid, false)
	if err != nil {
		return nil, err
	}
	if row == nil {
		return nil, cerr(connect.CodeNotFound, "session %s not found", sid)
	}
	pol := n.quotaRecoveryPolicy(row.Agent)
	mode := strings.ToLower(strings.TrimSpace(req.GetMode()))
	if mode == "" {
		// Automatic priority based on owner's policy:
		// 1. Multi-account auto-switch (ONLY if explicitly enabled by owner!)
		// 2. Fallback-agent handoff (if enabled & fallback available)
		// 3. Wait for reset & auto-resume (if enabled)
		switch {
		case pol.AutoSwitchAccount && pol.AutoSwitchRiskAcknowledged:
			mode = "switch_account"
		case pol.AutoHandoffFallback && len(pol.FallbackAgents) > 0:
			mode = "handoff"
		case pol.AutoResumeOnReset:
			mode = "wait_reset"
		default:
			return &machinev1.TriggerQuotaRecoveryResponse{
				Outcome: "no_action",
				Detail:  "no automatic quota recovery path is enabled for " + row.Agent,
			}, nil
		}
	}

	switch mode {
	case "wait_reset":
		resumeAt := n.nextQuotaResetTime(row.Agent, row.Progress.GetLastFailure().GetRetryAfterSeconds())
		n.scheduleQuotaResume(sid, resumeAt, row.Progress.GetTurnCount(), p)
		return &machinev1.TriggerQuotaRecoveryResponse{
			Outcome:  "scheduled_resume",
			Detail:   fmt.Sprintf("scheduled auto-resume at %s", resumeAt.Format(time.RFC3339)),
			Session:  n.sessions.toProto(row),
			ResumeAt: timestamppb.New(resumeAt),
		}, nil

	case "handoff":
		target := strings.TrimSpace(req.GetFallbackAgent())
		if target == "" {
			for _, cand := range pol.FallbackAgents {
				cand = strings.TrimSpace(cand)
				if cand != "" && cand != row.Agent && n.provider(cand) != nil {
					target = cand
					break
				}
			}
		}
		if target == "" {
			return nil, cerr(connect.CodeFailedPrecondition, "no available fallback agent configured for %s", row.Agent)
		}
		hres, err := n.sessions.Handoff(ctx, p, &sessionv1.HandoffSessionRequest{
			SessionId:   sid,
			TargetAgent: target,
			UserNote:    fmt.Sprintf("因 %s 额度耗尽，自动移交 %s 接续完成剩余工作。", row.Agent, target),
		})
		if err != nil {
			return nil, err
		}
		return &machinev1.TriggerQuotaRecoveryResponse{
			Outcome: "handed_off",
			Detail:  fmt.Sprintf("handed off from %s to %s", row.Agent, target),
			Session: hres.TargetSession,
		}, nil

	case "switch_account":
		if !pol.AutoSwitchAccount || !pol.AutoSwitchRiskAcknowledged {
			return nil, cerrReason(
				connect.CodeFailedPrecondition,
				"auto_switch_disabled",
				map[string]string{"agent": row.Agent},
				"multi-account auto-switch is disabled by default for %s; enable it in Settings with risk acknowledgement first", row.Agent,
			)
		}
		// A turn under way is not cut off (工单 #297 #23): its session is
		// switched once it is idle (or crashed); l.mu is held.
		busyLocked := func() error {
			if st := l.row.Status; st != sessionv1.SessionStatus_SESSION_STATUS_IDLE && st != sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
				return cerrReason(connect.CodeFailedPrecondition, "turn_in_progress", map[string]string{"session": sid},
					"session %s has a turn in progress (%s); interrupt it first, then switch its account", sid, phaseOf(st))
			}
			return nil
		}
		if l != nil {
			l.mu.Lock()
			err := busyLocked()
			l.mu.Unlock()
			if err != nil {
				return nil, err
			}
		}
		fromAcc := row.Account
		toAcc := strings.TrimSpace(req.GetTargetAccount())
		if toAcc == "" {
			toAcc = n.pickNextAccount(row.Agent, fromAcc)
		}
		if toAcc == fromAcc && toAcc == "" && len(n.listAccountIDs(row.Agent)) <= 1 {
			rec := &machinev1.AccountSwitchRecord{
				Agent:       row.Agent,
				SessionId:   sid,
				FromAccount: fromAcc,
				Reason:      "quota_exhausted",
				Ok:          false,
				Error:       "no alternate account available",
			}
			n.appendAccountSwitchLog(rec)
			return nil, cerr(connect.CodeFailedPrecondition, "no alternate account configured for %s", row.Agent)
		}
		// Switch active account for agent and rebind session to the new account.
		_, selErr := n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{
			Agent:  row.Agent,
			Change: &machinev1.ChangeAgentAccountRequest_Select{Select: toAcc},
		})
		if selErr != nil {
			rec := &machinev1.AccountSwitchRecord{
				Agent:       row.Agent,
				SessionId:   sid,
				FromAccount: fromAcc,
				ToAccount:   toAcc,
				Reason:      "quota_exhausted",
				Ok:          false,
				Error:       selErr.Error(),
			}
			n.appendAccountSwitchLog(rec)
			return nil, selErr
		}
		if l != nil {
			l.mu.Lock()
			if err := busyLocked(); err != nil { // a turn started meanwhile
				l.mu.Unlock()
				return nil, err
			}
			ps := l.sess
			l.sess, l.row.Pgid, l.row.PgidStart = nil, 0, 0
			l.row.Account = toAcc
			l.row.ProviderRef = "" // fresh account starts cleanly with continuity note
			l.row.Error = ""
			if l.row.Progress != nil {
				l.row.Progress.LastFailure = nil
			}
			if l.row.Status == sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
				n.sessions.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
			}
			l.mu.Unlock()
			if ps != nil {
				_ = ps.Close()
			}
			n.sessions.storeRow(l, false)
		}
		rec := &machinev1.AccountSwitchRecord{
			Agent:       row.Agent,
			SessionId:   sid,
			FromAccount: fromAcc,
			ToAccount:   toAcc,
			Reason:      "quota_exhausted",
			Ok:          true,
		}
		n.appendAccountSwitchLog(rec)
		resumedSess, sendErr := n.sessions.Send(ctx, p, sid, "[Aide] 原账号额度耗尽，已按设置自动切换账号续跑，请继续完成刚才中断的工作。", nil)
		if sendErr != nil {
			return &machinev1.TriggerQuotaRecoveryResponse{
				Outcome:      "switched_account",
				Detail:       fmt.Sprintf("switched %s account %q -> %q (resume pending: %v)", row.Agent, fromAcc, toAcc, sendErr),
				Session:      n.sessions.toProto(row),
				SwitchRecord: rec,
			}, nil
		}
		return &machinev1.TriggerQuotaRecoveryResponse{
			Outcome:      "switched_account",
			Detail:       fmt.Sprintf("switched %s account %q -> %q and resumed session", row.Agent, fromAcc, toAcc),
			Session:      resumedSess,
			SwitchRecord: rec,
		}, nil

	default:
		return nil, cerr(connect.CodeInvalidArgument, "unknown quota recovery mode %q (want wait_reset, handoff, or switch_account)", mode)
	}
}

func (n *Machine) nextQuotaResetTime(agent string, retryAfterSec uint32) time.Time {
	now := time.Now()
	if retryAfterSec > 0 {
		return now.Add(time.Duration(retryAfterSec)*time.Second + 5*time.Second)
	}
	n.mu.Lock()
	var u *machinev1.ClaudeUsage
	if agent == "claude" {
		u = n.usage
	} else {
		u = n.agentUsage[agent]
	}
	n.mu.Unlock()
	// The windows used up all have to reset (a week's, not the five
	// hours', 工单 #297 #4); none known used up: the first to reset.
	var earliest, exhausted time.Time
	if u != nil {
		for _, w := range u.Windows {
			if w.ResetsAt != nil && w.ResetsAt.AsTime().After(now) {
				t := w.ResetsAt.AsTime().Add(5 * time.Second)
				if earliest.IsZero() || t.Before(earliest) {
					earliest = t
				}
				if w.Utilization >= 100 && t.After(exhausted) {
					exhausted = t
				}
			}
		}
	}
	if !exhausted.IsZero() {
		return exhausted
	}
	if !earliest.IsZero() {
		return earliest
	}
	return now.Add(15 * time.Minute)
}

// scheduleQuotaResume has session sessionID, whose turn turn the quota
// ended, resumed at at, unless anything happens to it before (a turn, an
// interrupt, an archive: dropQuotaResume and quotaResumeDue). It is kept,
// and outlives a restart (工单 #297 #4).
func (n *Machine) scheduleQuotaResume(sessionID string, at time.Time, turn uint32, p *Principal) {
	n.qr.mu.Lock()
	n.qr.initLocked()
	if prev := n.qr.resumes[sessionID]; prev != nil {
		prev.Stop()
	}
	n.qr.resumeAt[sessionID] = at.Round(0) // by the wall clock
	n.qr.resumeTurn[sessionID] = turn
	n.armQuotaResumeLocked(sessionID, p)
	n.saveQuotaResumesLocked()
	n.qr.mu.Unlock()
	n.sessions.changed(sessionID) // its quota_resume_at (工单 #293)
}

// armQuotaResumeLocked looks again at a session's resume when it is due,
// or in a minute at most: a timer stands still while the computer sleeps,
// and the reset comes by the wall clock (as 工单 #239 M-01); n.qr.mu is held.
func (n *Machine) armQuotaResumeLocked(sessionID string, p *Principal) {
	at := n.qr.resumeAt[sessionID]
	delay := min(max(at.Sub(n.qr.clock()), 10*time.Millisecond), cmp.Or(n.qr.look, time.Minute))
	n.qr.resumes[sessionID] = time.AfterFunc(delay, func() { n.quotaResumeDue(sessionID, at, p) })
}

// quotaResumeDue resumes a session whose resume at at is due, while it
// still waits as the quota left it: idle or crashed, archived not, and no
// turn since.
func (n *Machine) quotaResumeDue(sessionID string, at time.Time, p *Principal) {
	n.qr.mu.Lock()
	if cur, ok := n.qr.resumeAt[sessionID]; !ok || !cur.Equal(at) { // dropped or moved meanwhile
		n.qr.mu.Unlock()
		return
	}
	if n.qr.clock().Before(at) {
		n.armQuotaResumeLocked(sessionID, p)
		n.qr.mu.Unlock()
		return
	}
	turn := n.qr.resumeTurn[sessionID]
	delete(n.qr.resumes, sessionID)
	delete(n.qr.resumeAt, sessionID)
	delete(n.qr.resumeTurn, sessionID)
	n.qr.resumeCount[sessionID]++
	count := n.qr.resumeCount[sessionID]
	n.saveQuotaResumesLocked()
	n.qr.mu.Unlock()
	n.sessions.changed(sessionID) // its quota_resume_at is gone (工单 #293)
	if count > 3 {
		n.log.Warn("quota wait-for-reset: not resumed again after 3 auto-resumes in a row", "session", sessionID)
		return
	}
	owner := &Principal{Kind: PrincipalOwner}
	if p != nil {
		owner = p
	}
	l, _, err := n.sessions.find(owner, sessionID, false)
	if err != nil || l == nil {
		return
	}
	l.mu.Lock()
	st, now := l.row.Status, l.row.Progress.GetTurnCount()
	l.mu.Unlock()
	if (st != sessionv1.SessionStatus_SESSION_STATUS_IDLE && st != sessionv1.SessionStatus_SESSION_STATUS_CRASHED) || now != turn {
		n.log.Info("quota wait-for-reset: the session went on meanwhile, not resumed", "session", sessionID)
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	if _, err := n.sessions.Send(ctx, owner, sessionID, "[Aide] 额度已恢复，自动续跑原会话，请继续刚才中断的工作。", nil); err != nil {
		n.log.Warn("quota wait-for-reset auto-resume failed", "session", sessionID, "err", err)
	}
}

// dropQuotaResume drops what waits to resume a session after a quota
// reset, and with all its count of auto-resumes in a row too.
func (n *Machine) dropQuotaResume(sessionID string, all bool) {
	if n.unscheduleQuotaResume(sessionID, all) {
		n.sessions.changed(sessionID) // its quota_resume_at is gone (工单 #293)
	}
}

// unscheduleQuotaResume is dropQuotaResume but for telling the session's
// watches; true when a resume waited.
func (n *Machine) unscheduleQuotaResume(sessionID string, all bool) bool {
	n.qr.mu.Lock()
	defer n.qr.mu.Unlock()
	n.qr.initLocked()
	_, waits := n.qr.resumeAt[sessionID]
	_, counted := n.qr.resumeCount[sessionID]
	if !waits && !(all && counted) {
		return false
	}
	if t := n.qr.resumes[sessionID]; t != nil {
		t.Stop()
	}
	delete(n.qr.resumes, sessionID)
	delete(n.qr.resumeAt, sessionID)
	delete(n.qr.resumeTurn, sessionID)
	if all {
		delete(n.qr.resumeCount, sessionID)
	}
	n.saveQuotaResumesLocked()
	return waits
}

// saveQuotaResumesLocked keeps the resumes waiting and the counts; n.qr.mu
// is held.
func (n *Machine) saveQuotaResumesLocked() {
	kept := map[string]quotaResume{}
	for id, c := range n.qr.resumeCount {
		kept[id] = quotaResume{Count: c}
	}
	for id, at := range n.qr.resumeAt {
		kept[id] = quotaResume{At: at.UTC(), Turn: n.qr.resumeTurn[id], Count: n.qr.resumeCount[id]}
	}
	b, err := json.Marshal(kept)
	if err == nil {
		err = n.st.Set(kQuotaResumes, b)
	}
	if err != nil {
		n.log.Warn("keeping the quota resumes", "err", err)
	}
}

// loadQuotaResumes reads the resumes kept and has them wait again (at
// once for those past due, as after the machine was off).
func (n *Machine) loadQuotaResumes() {
	kept := map[string]quotaResume{}
	if b, err := n.st.Get(kQuotaResumes); err == nil && b != nil {
		json.Unmarshal(b, &kept)
	}
	n.qr.mu.Lock()
	defer n.qr.mu.Unlock()
	n.qr.initLocked()
	for id, r := range kept {
		if r.Count > 0 {
			n.qr.resumeCount[id] = r.Count
		}
		if !r.At.IsZero() {
			n.qr.resumeAt[id], n.qr.resumeTurn[id] = r.At, r.Turn
			n.armQuotaResumeLocked(id, nil)
		}
	}
}

// stopQuotaResumes stops the resumes' timers: the machine closes. They
// stay kept.
func (n *Machine) stopQuotaResumes() {
	n.qr.mu.Lock()
	defer n.qr.mu.Unlock()
	for id, t := range n.qr.resumes {
		t.Stop()
		delete(n.qr.resumes, id)
	}
}

func (n *Machine) listAccountIDs(agent string) []string {
	n.mu.Lock()
	defer n.mu.Unlock()
	aa := n.accounts[agent]
	ids := []string{""}
	if aa != nil {
		for _, acc := range aa.List {
			if acc.ID != "" && !slices.Contains(ids, acc.ID) {
				ids = append(ids, acc.ID)
			}
		}
	}
	return ids
}

func (n *Machine) pickNextAccount(agent, current string) string {
	ids := n.listAccountIDs(agent)
	if len(ids) <= 1 {
		return current
	}
	idx := slices.Index(ids, current)
	if idx < 0 {
		return ids[0]
	}
	return ids[(idx+1)%len(ids)]
}

// onQuotaFailure is invoked by Sessions when a turn ends with FAILURE_KIND_QUOTA
// to automatically execute the owner's configured recovery path (#265).
func (n *Machine) onQuotaFailure(sessionID, agent string) {
	pol := n.quotaRecoveryPolicy(agent)
	if !pol.AutoResumeOnReset && !pol.AutoHandoffFallback && !(pol.AutoSwitchAccount && pol.AutoSwitchRiskAcknowledged) {
		return
	}
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		defer cancel()
		_, err := n.TriggerQuotaRecovery(ctx, &Principal{Kind: PrincipalOwner}, &machinev1.TriggerQuotaRecoveryRequest{
			SessionId: sessionID,
		})
		if err != nil {
			n.log.Warn("automatic quota recovery failed", "session", sessionID, "agent", agent, "err", err)
		}
	}()
}
