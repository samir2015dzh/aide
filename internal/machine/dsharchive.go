package machine

import (
	"context"
	"errors"
	"strings"
	"time"

	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// Archived in Aide is archived in DSH Desktop's sidebar (工单 #67), through
// the Aide plugin there: it asks DSH's own workspace registry, which writes
// DSH's workspace file as when the owner archives in DSH Desktop. aided never
// writes that file: DSH Desktop keeps the registry in memory and writes it
// whole on its next change, so a write behind its back was lost, or lost
// one of the owner's own. archiveInAgent notes each archive or unarchive
// (dsh-archive/<ref>: "1" archived, "0" not, the latest winning); each time
// the plugin answers, archiveDSHSessions carries the notes out, so one made
// while DSH Desktop is closed, or its plugin is older, waits for it.

const dshArchivePrefix = "dsh-archive/"

func dshArchiveKey(ref string) string { return dshArchivePrefix + ref }

func dshArchiveValue(archived bool) []byte {
	if archived {
		return []byte("1")
	}
	return []byte("0")
}

// archiveDSHSessions asks the plugin to archive or unarchive each DSH session
// noted for it. Done, or a session DSH does not know: the note goes. A
// session at work in DSH Desktop (busy), which archiving does not stop, or
// another refusal that may pass: asked again a minute later. An older plugin
// or a DSH without workspaces: the notes wait.
func (n *Machine) archiveDSHSessions(ctx context.Context, b *dshnative.Bridge, a *dshAttacher) {
	notes, err := n.st.WithPrefix(dshArchivePrefix)
	if err != nil {
		n.log.Warn("DSH sessions to archive in DSH Desktop's sidebar not read", "err", err)
		return
	}
	if len(notes) == 0 {
		return
	}
	if !b.Hello.Has("archive") {
		if !a.archiveTooOld {
			a.archiveTooOld = true
			n.log.Info("the Aide plugin in DSH Desktop is too old to archive sessions there: they wait for the new one", "waiting", len(notes))
		}
		return
	}
	now := time.Now()
	for key, v := range notes {
		ref := strings.TrimPrefix(key, dshArchivePrefix)
		archived := string(v) == "1"
		if now.Before(a.archiveLater[ref]) {
			continue
		}
		actx, cancel := context.WithTimeout(ctx, 15*time.Second)
		err := b.Archive(actx, ref, archived)
		cancel()
		var be *dshnative.BridgeError
		switch {
		case err == nil || errors.As(err, &be) && (be.Code == "not-found" || be.Code == "bad-request"):
			if err != nil {
				// DSH never wrote it (it ended before its first message), or
				// it is no session of its own: nothing to archive there.
				n.log.Info("DSH session not archived in DSH Desktop's sidebar", "session", ref, "archived", archived, "code", be.Code, "err", be.Message)
			}
			n.st.deleteIf(key, v) // unless the owner changed it again meanwhile
			delete(a.archiveLater, ref)
		case errors.As(err, &be) && be.Code == "unavailable":
			return // this DSH keeps no workspaces: the notes wait
		case errors.As(err, &be):
			if a.archiveLater[ref].IsZero() && be.Code != "busy" {
				n.log.Warn("DSH session not archived in DSH Desktop's sidebar", "session", ref, "archived", archived, "code", be.Code, "err", be.Message)
			}
			if a.archiveLater == nil {
				a.archiveLater = map[string]time.Time{}
			}
			a.archiveLater[ref] = now.Add(dshAttachRetry)
		default:
			return // the plugin stopped answering: the next connection goes on
		}
	}
}
