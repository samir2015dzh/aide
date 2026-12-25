package machine

import (
	"context"
	"errors"
	"os"
	"slices"
	"strconv"
	"strings"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// The DSH sessions Aide makes don't pile up in DSH Desktop's list
// (工单 #317): one an agent dispatched is archived once that agent has read
// what came of it, and one that never got a message is deleted. A session
// the owner made in DSH, or started from Aide, is never archived by this;
// one made in DSH is never deleted either, as only the ids Aide made
// sessions under are ever asked about.

// ---------------------------------------------------------------------------
// Archived once read back.

// dshArchiveAfter: how long after its agent acknowledged the result a
// session stays, for the agent to send it more work (an archived session
// takes no messages).
const dshArchiveAfter = 10 * time.Minute

func archiveAfter() time.Duration {
	if d, err := time.ParseDuration(os.Getenv("AIDE_DSH_ARCHIVE_AFTER")); err == nil && d >= 0 {
		return d
	}
	return dshArchiveAfter
}

// resultRead: the agents (client ids) that fetched turn Turn's whole result.
type resultRead struct {
	Turn uint32   `json:"turn"`
	By   []string `json:"by"`
}

// dshDispatched: r is a DSH session an agent started, not the owner.
func dshDispatched(r *sessionRow) bool {
	return r.Agent == dshAgent && strings.HasPrefix(r.CreatedBy, "c_") && r.ProjectID != aideBridgeProject
}

// receiptCut: a result too long for its receipt to carry whole.
func receiptCut(result string) bool {
	_, cut := provider.Truncate(result, newsResultChars)
	return cut
}

// noteResultRead keeps that agent p fetched the whole result of the
// session's last turn, where the turn's receipt had only its start: without
// it, its acknowledgement does not tell that it read the rest.
func (s *Sessions) noteResultRead(p *Principal, sess *sessionv1.Session) {
	if p.Kind != PrincipalClient || sess.Agent != dshAgent || turnBusy(sess.Status) || !receiptCut(sess.Result) {
		return
	}
	turn := sess.Progress.GetTurnCount()
	s.editMeta(sess.SessionId, func(m *sessionMeta) bool {
		var by []string
		if m.ResultRead != nil && m.ResultRead.Turn == turn {
			by = m.ResultRead.By
		}
		if slices.Contains(by, p.ClientID) {
			return false
		}
		m.ResultRead = &resultRead{Turn: turn, By: append(slices.Clone(by), p.ClientID)}
		return true
	})
}

// awaitsReadBack: session l may be archived once the receipt of its last
// turn is acknowledged, whether or not the owner saw the turn. Call with
// l.mu held.
func (l *live) awaitsReadBack(rc *receiptMeta) bool {
	return dshDispatched(l.row) && rc != nil && !rc.Kept && (rc.Kind == "turn_done" || rc.Kind == "interrupted")
}

// readBack are the sessions at rest whose last turn's result the agent that
// asked for it read whole and acknowledged, archiveAfter ago or longer:
// nothing runs, waits or is left unfinished in them, and the owner neither
// pinned one, nor wrote a draft for it, nor brought it back from the archive.
func (s *Sessions) readBack(now time.Time, next map[string]string) []string {
	s.mu.Lock()
	ls := make([]*live, 0, len(s.live))
	for _, l := range s.live {
		ls = append(ls, l)
	}
	s.mu.Unlock()
	after := archiveAfter()
	var out []string
	for _, l := range ls {
		l.mu.Lock()
		r := l.row
		if dshDispatched(r) && !r.metaLoaded {
			r.meta, r.metaLoaded = s.loadSessionMeta(l.id), true
		}
		m := r.meta
		if r.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && l.awaitsReadBack(m.Receipt) && m.Receipt.Turn == r.Progress.GetTurnCount() &&
			len(r.Background) == 0 && len(l.asked) == 0 && len(l.followUps) == 0 && !l.restarting && l.pending.text == "" && len(l.pending.files) == 0 && m.Unfinished == nil && !m.Pinned && m.Draft == nil &&
			slices.ContainsFunc(m.Receipt.To, func(t receiptTo) bool {
				return t.Asker && t.State == sessionv1.ReceiptRecipient_STATE_HANDLED && now.Sub(t.At) >= after &&
					(!receiptCut(r.Result) || m.ResultRead.by(t.Inbox, m.Receipt.Turn, next))
			}) {
			out = append(out, l.id)
		}
		l.mu.Unlock()
	}
	return out
}

// by: agent inbox, or the client that took its place since (next:
// Machine.successors), read turn's result whole.
func (r *resultRead) by(inbox string, turn uint32, next map[string]string) bool {
	return r != nil && r.Turn == turn && (slices.Contains(r.By, inbox) || next[inbox] != "" && slices.Contains(r.By, next[inbox]))
}

// archiveReadBackDSH archives them, in Aide and so in DSH Desktop
// (dsharchive.go): out of the lists, their record kept.
func (n *Machine) archiveReadBackDSH(ctx context.Context, now time.Time) {
	for _, id := range n.sessions.readBack(now, n.successors()) {
		if _, err := n.sessions.archive(ctx, &Principal{Kind: PrincipalOwner}, id, "archived by Aide: the agent that asked for its last turn read the result"); err != nil {
			n.log.Info("a DSH session whose result was read back is not archived yet", "session", id, "err", err)
			continue
		}
		n.log.Info("DSH session archived: the agent that asked for its last turn read the result", "session", id)
	}
}

// ---------------------------------------------------------------------------
// Deleted when never used.

// Each DSH session Aide makes is noted (dsh-shell/<DSH's id>: when, Unix
// seconds) before DSH makes it, under an id of Aide's choosing, so that one
// left behind with no message, its start failed or stopped halfway, is
// known for Aide's own even when no session of Aide's kept its id. The
// plugin in DSH Desktop is asked to delete each: it refuses one that got a
// message, and the note goes.

const (
	dshShellPrefix = "dsh-shell/"
	// dshShellsNoted: the sessions from before there were notes have theirs.
	dshShellsNoted = "dsh-shells-noted"
	// dshShellStart: a session DSH does not have may still be on its way.
	dshShellStart = 10 * time.Minute
	// dshShellsAtOnce: the plugin reads a session's log to tell.
	dshShellsAtOnce = 20
)

func (s *Sessions) noteDSHShell(agent, ref string, made bool) {
	if agent != dshAgent || !made {
		return
	}
	if err := s.st.Set(dshShellPrefix+ref, []byte(strconv.FormatInt(time.Now().Unix(), 10))); err != nil {
		s.log.Warn("a new DSH session not noted: left in DSH Desktop's list if it never gets a message", "session", ref, "err", err)
	}
}

// noteOldDSHShells notes, once, the DSH sessions Aide started before.
func (n *Machine) noteOldDSHShells() error {
	if v, err := n.st.Get(dshShellsNoted); err != nil || v != nil {
		return err
	}
	rows, err := n.st.Sessions(`agent = ? AND provider_ref != ''`, dshAgent)
	if err != nil {
		return err
	}
	for _, r := range rows {
		if err := n.st.Set(dshShellPrefix+r.ProviderRef, []byte("0")); err != nil {
			return err
		}
	}
	return n.st.Set(dshShellsNoted, []byte("1"))
}

// discardDSHShells asks the plugin to delete each session noted that never
// got a message. DSH keeps a session open from when it is made until DSH
// Desktop is next started, and has no way to close one: such a one ("busy")
// is asked about again later; DSH's own list hides it meanwhile. An older
// plugin: the notes wait.
func (n *Machine) discardDSHShells(ctx context.Context, b *dshnative.Bridge, a *dshAttacher) {
	if !b.Hello.Has("discard") {
		return
	}
	err := n.noteOldDSHShells()
	var notes map[string][]byte
	if err == nil {
		notes, err = n.st.WithPrefix(dshShellPrefix)
	}
	if err != nil {
		n.log.Warn("DSH sessions that may never have got a message not read", "err", err)
		return
	}
	now, asked := time.Now(), 0
	for key, v := range notes {
		ref := strings.TrimPrefix(key, dshShellPrefix)
		if now.Before(a.discardLater[ref]) || n.sessions.dshRefInUse(ref) {
			continue
		}
		if asked++; asked > dshShellsAtOnce {
			return
		}
		dctx, cancel := context.WithTimeout(ctx, 15*time.Second)
		err := b.Discard(dctx, ref)
		cancel()
		var be *dshnative.BridgeError
		made, _ := strconv.ParseInt(string(v), 10, 64)
		switch {
		case err == nil:
			n.log.Info("DSH session deleted: it never got a message", "session", ref)
			n.audit.Log(AuditRecord{Kind: "dsh.discard", Subject: "aide", Session: ref, Decision: "allow", Detail: "never got a message"})
			fallthrough
		case errors.As(err, &be) && be.Code == "not-found" && now.Sub(time.Unix(made, 0)) > dshShellStart:
			n.sessions.forgetDSHRef(ref)
			n.st.Set(dshAttachedKey(ref), []byte("gone")) // no place in the sidebar to give it
			fallthrough
		case errors.As(err, &be) && (be.Code == "used" || be.Code == "bad-request"):
			n.st.deleteIf(key, v)
			delete(a.discardLater, ref)
		case errors.As(err, &be) && be.Code == "unavailable":
			return
		case errors.As(err, &be):
			if be.Code != "busy" && be.Code != "not-found" && a.discardLater[ref].IsZero() {
				n.log.Warn("DSH session that may never have got a message not deleted", "session", ref, "code", be.Code, "err", be.Message)
			}
			if a.discardLater == nil {
				a.discardLater = map[string]time.Time{}
			}
			a.discardLater[ref] = now.Add(dshAttachRetry)
		default:
			return // the plugin stopped answering: the next connection goes on
		}
	}
}

// withDSHRef calls f, with l.mu held, on the session that runs the DSH
// session ref; false when none that is not archived does.
func (s *Sessions) withDSHRef(ref string, f func(l *live)) bool {
	s.mu.Lock()
	ls := make([]*live, 0, len(s.live))
	for _, l := range s.live {
		ls = append(ls, l)
	}
	s.mu.Unlock()
	for _, l := range ls {
		l.mu.Lock()
		if l.row.Agent == dshAgent && l.row.ProviderRef == ref {
			f(l)
			l.mu.Unlock()
			return true
		}
		l.mu.Unlock()
	}
	return false
}

// dshRefInUse: a session of Aide's has the DSH session at work, or a
// message on its way to it.
func (s *Sessions) dshRefInUse(ref string) (inUse bool) {
	s.withDSHRef(ref, func(l *live) {
		inUse = l.sess != nil || turnBusy(l.row.Status) || len(l.asked) > 0 || len(l.followUps) > 0
	})
	return inUse
}

// forgetDSHRef: the DSH session ref is gone; the session of Aide's that had
// it starts a new one with its next message.
func (s *Sessions) forgetDSHRef(ref string) {
	var had *live
	s.withDSHRef(ref, func(l *live) {
		if l.sess == nil {
			l.row.ProviderRef, had = "", l
		}
	})
	if had != nil {
		s.storeRow(had, false)
	}
}
