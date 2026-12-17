import { useCallback, useEffect, useRef, type Dispatch, type SetStateAction } from "react";
import { DRAFT_SYNC_DELAY_MS, draftCopy, draftToWrite, followDraft } from "@aide/core";
import type { Session } from "@aide/proto/session";
import { local } from "../api";
import { useComposerDraft } from "../bots/Composer";
import { readDraftBase, writeDraftBase } from "./drafts";

// The words written to a session's box, followed across the owner's devices (工单 #296): kept on this device as
// before (工单 #291 #7, useComposerDraft), and on the session's machine a moment after the typing stops; a later
// copy another device wrote comes into the box unless this one has words of its own not yet written (@aide/core
// followDraft). A machine too old to keep drafts leaves them on this device, as before.

/** Writes the words to the machine; the copy it kept becomes this device's base. */
async function writeToMachine(sessionId: string, key: string, text: string) {
  try {
    const kept = draftCopy((await local.setSessionDraft({ sessionId, text })).session?.draft);
    if (kept) writeDraftBase(key, kept.text === text ? kept : { text, at: 0 });
  } catch {
    // Offline, or a machine that keeps no drafts: the words stay on this device, and go with the next change.
  }
}

/** useComposerDraft for a session's own box, followed across the owner's devices. */
export function useSessionDraft(s: Session): [string, Dispatch<SetStateAction<string>>] {
  const key = `session:${s.sessionId}`;
  const [text, setText] = useComposerDraft(key);
  const now = useRef(text);
  now.current = text;
  const remote = draftCopy(s.draft);

  // A copy from the machine: into the box when nothing of this device's is unwritten.
  useEffect(() => {
    const f = followDraft(now.current, readDraftBase(key), remote);
    if (f.base) writeDraftBase(key, f.base);
    if (f.show !== undefined) setText(f.show);
  }, [key, remote?.text, remote?.at]); // eslint-disable-line react-hooks/exhaustive-deps

  // The words, once the typing stops; at once when the box leaves this session.
  const pending = useRef<{ sessionId: string; key: string; text: string } | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const flush = useCallback(() => {
    clearTimeout(timer.current);
    const p = pending.current;
    pending.current = null;
    if (p) void writeToMachine(p.sessionId, p.key, p.text);
  }, []);
  useEffect(() => {
    clearTimeout(timer.current);
    if (!draftToWrite(text, readDraftBase(key))) {
      pending.current = null;
      return;
    }
    pending.current = { sessionId: s.sessionId, key, text };
    timer.current = setTimeout(flush, DRAFT_SYNC_DELAY_MS);
  }, [key, text, s.sessionId, flush]);
  useEffect(() => () => flush(), [key, flush]);
  return [text, setText];
}
