package machine

import (
	"context"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// The DSH sessions Aide runs, live in an open DSH Desktop window (工单
// #300). DSH Desktop knows nothing of what Aide's DSH process does: its own
// list has such a session untitled and not running, and an open window does
// not even list a new one. So the Aide plugin there announces each to the
// open windows as DSH's own session controller announces its own, with what
// aided says of it (show): placed within a second or two of DSH writing it,
// then its title and whether a turn runs, as they change.

const (
	// dshShowEvery: what is said again with nothing changed, so the plugin
	// believes it (45 s) and a window that pulled DSH's list since is put right.
	dshShowEvery = 10 * time.Second
	// dshShowGap lets changes that come together go out together.
	dshShowGap = 200 * time.Millisecond
	// dshShowRecent: a session not at work is told of this long after it last was.
	dshShowRecent = 24 * time.Hour
)

// dshFace is what DSH Desktop's sidebar shows of a session.
type dshFace struct {
	ref, title string
	running    bool
}

// dshRunning: a turn is under way, as DSH counts it (one that waits for an
// answer is).
func dshRunning(st sessionv1.SessionStatus) bool {
	switch st {
	case sessionv1.SessionStatus_SESSION_STATUS_PREPARING, sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
		return true
	}
	return false
}

// dshChanged wakes followDSHSidebar when a row just written changes what it
// shows. The writer calls it.
func (s *Store) dshChanged(rows map[string]*sessionRow) {
	wake := false
	for id, r := range rows {
		if r.Agent != dshAgent || r.ProviderRef == "" {
			continue
		}
		f := dshFace{ref: r.ProviderRef, title: r.Title, running: dshRunning(r.Status)}
		if s.dshSeen[id] != f {
			s.dshSeen[id] = f
			wake = true
		}
	}
	if wake {
		select {
		case s.dshWake <- struct{}{}:
		default:
		}
	}
}

// dshToShow are the sessions the plugin placed that run a turn or did
// lately, the ones at work first.
func (s *Store) dshToShow(now time.Time) ([]dshnative.ShowSession, error) {
	rows, err := s.rdb.Query(`SELECT provider_ref, title, status FROM sessions
		WHERE agent=? AND provider_ref!='' AND project_id!=? AND (status IN (?,?,?) OR updated_at>=?)
		AND EXISTS (SELECT 1 FROM kv WHERE kv.key='dsh-attached/' || sessions.provider_ref
			AND CAST(kv.value AS TEXT) NOT IN ('gone','bad-request'))
		ORDER BY status IN (?,?,?) DESC, updated_at DESC LIMIT ?`,
		dshAgent, aideBridgeProject,
		int(sessionv1.SessionStatus_SESSION_STATUS_PREPARING), int(sessionv1.SessionStatus_SESSION_STATUS_RUNNING), int(sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT),
		now.Add(-dshShowRecent).Unix(),
		int(sessionv1.SessionStatus_SESSION_STATUS_PREPARING), int(sessionv1.SessionStatus_SESSION_STATUS_RUNNING), int(sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT),
		dshnative.MaxShow)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []dshnative.ShowSession
	for rows.Next() {
		var v dshnative.ShowSession
		var st int
		if err := rows.Scan(&v.SessionID, &v.Title, &st); err != nil {
			return nil, err
		}
		v.Running = dshRunning(sessionv1.SessionStatus(st))
		out = append(out, v)
	}
	return out, rows.Err()
}

// followDSHSidebar keeps DSH Desktop's sidebar with what Aide runs, on a
// connection of its own, until ctx ends (the outbox's connection is gone).
func (n *Machine) followDSHSidebar(ctx context.Context, home string, a *dshAttacher) {
	for ctx.Err() == nil {
		dctx, cancel := context.WithTimeout(ctx, dshBridgeDial)
		b, err := dshnative.DialBridge(dctx, home)
		cancel()
		if err == nil {
			n.showDSHSessions(ctx, b, a)
			b.Close()
		}
		select {
		case <-ctx.Done():
		case <-time.After(5 * time.Second):
		}
	}
}

// showDSHSessions is followDSHSidebar on one connection, until it breaks.
func (n *Machine) showDSHSessions(ctx context.Context, b *dshnative.Bridge, a *dshAttacher) {
	for ctx.Err() == nil {
		n.attachDSHSessions(ctx, b, a)
		n.archiveDSHSessions(ctx, b, a)
		sessions, err := n.st.dshToShow(time.Now())
		if err != nil {
			n.log.Warn("DSH sessions to show in DSH Desktop not read", "err", err)
		} else {
			sctx, cancel := context.WithTimeout(ctx, 15*time.Second)
			err = b.Show(sctx, sessions)
			cancel()
			if err != nil {
				if ctx.Err() == nil {
					n.log.Warn("DSH sessions not shown in DSH Desktop", "err", err)
				}
				return
			}
		}
		next := time.NewTimer(a.nextLook(time.Now()))
		select {
		case <-ctx.Done():
		case <-next.C:
		case <-n.st.dshWake:
			select {
			case <-ctx.Done():
			case <-time.After(dshShowGap):
			}
		}
		next.Stop()
	}
}

// nextLook is how long until there is something to ask with nothing
// changed: soon while a session is new and not written yet.
func (a *dshAttacher) nextLook(now time.Time) time.Duration {
	wait := dshShowEvery
	for ref := range a.since {
		if d := a.later[ref].Sub(now); d < wait {
			wait = max(d, dshShowGap)
		}
	}
	return wait
}
