import { useEffect } from "react";

// Text put in a session's message box from elsewhere on its page: after a rollback, the prompt of the first turn it
// discarded, to edit and send again. Held until that session's message box takes it (it may not be shown yet).

const waiting = new Map<string, string>();
const boxes = new Set<(sessionId: string) => void>();

/** Puts text in the session's message box, if nothing is being written there (所有者 2026-12-22). */
export function prefillComposer(sessionId: string, text: string) {
  waiting.set(sessionId, text);
  for (const take of boxes) take(sessionId);
}

/** A session's message box takes the text put in it (prefillComposer), now and from then on, through set, while it is empty: what
 * is being written stays, and the message is still in the conversation above, to copy. */
export function usePrefill(sessionId: string, set: (change: (was: string) => string) => void) {
  useEffect(() => {
    const take = (id: string) => {
      const text = waiting.get(id);
      if (id !== sessionId || text === undefined) return;
      waiting.delete(id);
      set((was) => (was.trim() === "" ? text : was));
    };
    take(sessionId);
    boxes.add(take);
    return () => void boxes.delete(take);
  }, [sessionId, set]);
}
