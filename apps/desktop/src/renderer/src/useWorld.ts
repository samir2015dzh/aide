import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { applyWatch, emptyWorld, mergeSessions, type World } from "@aide/core";
import { SessionView, type Session } from "@aide/proto/session";
import { ConnectError } from "@connectrpc/connect";
import { ErrorReasonSchema } from "@aide/proto/local";
import { keepWatching } from "../../shared/watchLink";
import { local } from "./api";
import { forgetNotes } from "./diffNotes";
import { forgetDraft, sweepGoneDrafts } from "./session/drafts";
import { sessionGone } from "./session/goneSession";

// What the window knows of the owner's world, as aided pushes it
// (LocalService.Watch, docs/state-sync.md): everything at once, then each
// change as it happens, with no polling. The session list keeps the newest
// page and every change, and older pages as the list scrolls to its end,
// as a chat app keeps its conversations.

/** Sessions per page: more than a sidebar shows. */
export const sessionPage = 50;

export type WorldState = World & {
  /** aided cannot be reached (the watch failed, ended or hung; it is watched again). */
  down: boolean;
  loadingOlder: boolean;
};

export function useWorld(): WorldState & { loadOlder: () => void; refreshStatus: () => Promise<void>; noteSession: (session: Session) => void } {
  const [state, setState] = useState<WorldState>({ ...emptyWorld, down: false, loadingOlder: false });
  const current = useRef(state);
  current.current = state;

  useEffect(() => {
    const abort = new AbortController();
    let swept = false;
    // Kept up, watched again when it fails, ends or hangs (shared/watchLink.ts, 工单 #87); each break kept for the
    // settings' records. Down, what the window knew stays, said to be restoring (store: reconnecting).
    void keepWatching({
      signal: abort.signal,
      open: (signal) => local.watch({}, { signal }),
      message: (m) => {
        // Deleted on another device or on its machine: what this one kept of it goes too (工单 #297 #35).
        for (const id of m.deletedSessionIds) forgetGone(id);
        setState((s) => {
          const w = applyWatch(s, m);
          return w === s && !s.down ? s : { ...s, ...w, down: false };
        });
        if (!swept) {
          swept = true;
          void sweepGoneDrafts(askGone, forgetGone);
        }
      },
      down: (why, detail) => {
        setState((s) => (s.down ? s : { ...s, down: true }));
        window.aide?.linkEvent("down", why, detail);
      },
      up: () => window.aide?.linkEvent("back"),
    });
    return () => abort.abort();
  }, []);

  const loadOlder = useCallback(async () => {
    const before = current.current.next;
    if (!current.current.loaded || !before || current.current.loadingOlder) return;
    setState((s) => ({ ...s, loadingOlder: true }));
    try {
      const r = await local.listSessions({ limit: sessionPage, before, view: SessionView.BASIC });
      // A reset meanwhile may have moved where older pages go on.
      setState((s) => ({ ...s, sessions: mergeSessions(s.sessions, r.sessions), next: s.next === before ? r.next : s.next, loadingOlder: false }));
    } catch {
      await new Promise((r) => setTimeout(r, 1000)); // then the list may ask again
      setState((s) => ({ ...s, loadingOlder: false }));
    }
  }, []);

  // The status at once, for a step that waits on it (signing in); Watch
  // brings it too, a moment later.
  const refreshStatus = useCallback(async () => {
    try {
      const status = await local.getStatus({});
      setState((s) => ({ ...s, status, down: false }));
    } catch {
      setState((s) => (s.down ? s : { ...s, down: true }));
    }
  }, []);

  const noteSession = useCallback((session: Session) => {
    setState((s) => {
      const sessions = mergeSessions(s.sessions, [session]);
      return sessions === s.sessions ? s : { ...s, sessions };
    });
  }, []);

  return useMemo(() => ({ ...state, loadOlder, refreshStatus, noteSession }), [state, loadOlder, refreshStatus, noteSession]);
}

/** A deleted session's draft and notes, forgotten on this device. */
function forgetGone(sessionId: string) {
  forgetDraft(`session:${sessionId}`);
  forgetNotes(sessionId);
}

/**
 * Whether the session is gone, as its machine says (工单 #297 #35): asked once, for one event. An error that is not
 * its machine's "no such session" (out of reach, an older aided, …) says nothing, and the draft stays.
 */
async function askGone(sessionId: string): Promise<boolean> {
  try {
    await local.listSessionEvents({ sessionId, limit: 1 });
    return false;
  } catch (e) {
    return sessionGone(e, sessionId, (x: ConnectError) => x.findDetails(ErrorReasonSchema).map((r) => r.reason));
  }
}
