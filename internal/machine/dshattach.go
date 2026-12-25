package machine

import (
	"cmp"
	"context"
	"errors"
	"path/filepath"
	"time"

	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// The sessions a DSH process of Aide's own (`dsh --profile acp`) wrote, in
// DSH Desktop's sidebar (工单 #279): those from before DSH Desktop ran
// Aide's sessions itself (工单 #303, dshnative.go), or from before the
// plugin was there. That DSH process writes them to the DSH home DSH
// Desktop reads, but DSH Desktop groups sessions into workspaces only on
// its very first start: one written later is in no workspace, and an open
// window does not list it. The Aide plugin in DSH Desktop puts each in the
// workspace of the folder it works in, through DSH's own workspace registry
// (attach): the owner opens and continues it there as any other. aided asks
// for every DSH session of its own not yet placed, the ones from before the
// plugin could (backfill) as the new ones, each once.

// dshAttachRetry: how long a session DSH has not written yet (or a refusal
// that may pass) waits before aided asks again.
const dshAttachRetry = time.Minute

func dshAttachedKey(ref string) string { return "dsh-attached/" + ref }

// dshAttacher remembers, for serveDSH's run, which sessions wait to be asked
// again: to be placed (later), to be archived or unarchived (archiveLater,
// dsharchive.go).
type dshAttacher struct {
	later        map[string]time.Time
	archiveLater map[string]time.Time
	// discardLater: likewise, to be deleted unless used (dshtidy.go).
	discardLater map[string]time.Time
	// archiveTooOld: said once that the plugin can't archive yet.
	archiveTooOld bool
}

type dshUnplaced struct {
	ref, projectID, worktree string
}

// unplaced are the DSH sessions Aide started that the plugin has not placed
// (or found gone): not the plugin's own install session, which works in the
// plugin's folder.
func (s *Store) dshUnplaced() ([]dshUnplaced, error) {
	rows, err := s.rdb.Query(`SELECT provider_ref, project_id, worktree FROM sessions
		WHERE agent=? AND provider_ref!='' AND project_id!=?
		AND NOT EXISTS (SELECT 1 FROM kv WHERE kv.key='dsh-attached/' || sessions.provider_ref)
		ORDER BY created_at`, dshAgent, aideBridgeProject)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []dshUnplaced
	for rows.Next() {
		var u dshUnplaced
		if err := rows.Scan(&u.ref, &u.projectID, &u.worktree); err != nil {
			return nil, err
		}
		out = append(out, u)
	}
	return out, rows.Err()
}

// dshWorkspaceTitle names the DSH workspace of a session's folder: a
// worktree's for its project; "" for the project's own folder, which DSH
// names itself.
func (n *Machine) dshWorkspaceTitle(projectID, folder string) string {
	p, err := n.st.Project(projectID)
	if err != nil || p == nil || filepath.Clean(folder) == filepath.Clean(p.Path) {
		return ""
	}
	return cmp.Or(p.Name, filepath.Base(p.Path)) + " · Aide"
}

// attachDSHSessions asks the plugin to place each DSH session of Aide's not
// placed yet. A session in a worktree gets a workspace of its own, named
// for its project; one in the project's folder joins that folder's.
func (n *Machine) attachDSHSessions(ctx context.Context, b *dshnative.Bridge, a *dshAttacher) {
	if !b.Hello.Has("attach") {
		return
	}
	todo, err := n.st.dshUnplaced()
	if err != nil {
		n.log.Warn("DSH sessions to put in DSH Desktop's sidebar not read", "err", err)
		return
	}
	now := time.Now()
	for _, u := range todo {
		if now.Before(a.later[u.ref]) {
			continue
		}
		actx, cancel := context.WithTimeout(ctx, 15*time.Second)
		w, err := b.Attach(actx, u.ref, n.dshWorkspaceTitle(u.projectID, u.worktree))
		cancel()
		var be *dshnative.BridgeError
		switch {
		case err == nil:
			n.st.Set(dshAttachedKey(u.ref), []byte(w.WorkspaceID))
			delete(a.later, u.ref)
			if w.Added {
				n.log.Info("DSH session put in DSH Desktop's sidebar", "session", u.ref, "workspace", w.Path, "created", w.Created)
			}
		case errors.As(err, &be) && (be.Code == "gone" || be.Code == "bad-request"):
			// Its folder (a worktree) is gone, or it is no session of its own
			// (a subagent's): no workspace takes it, now or later.
			n.log.Info("DSH session not put in DSH Desktop's sidebar", "session", u.ref, "code", be.Code, "err", be.Message)
			n.st.Set(dshAttachedKey(u.ref), []byte(be.Code))
		case errors.As(err, &be) && be.Code == "unavailable":
			return // this DSH keeps no workspaces: nothing to place
		case errors.As(err, &be):
			if a.later[u.ref].IsZero() && be.Code != "not-found" {
				n.log.Warn("DSH session not put in DSH Desktop's sidebar", "session", u.ref, "code", be.Code, "err", be.Message)
			}
			if a.later == nil {
				a.later = map[string]time.Time{}
			}
			a.later[u.ref] = now.Add(dshAttachRetry)
		default:
			return // the plugin stopped answering: the next connection goes on
		}
	}
}
