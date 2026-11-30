import { useEffect } from "react";

// Text put in a session's message box from elsewhere on its page: after a rollback, the prompt of the first turn it
// discarded, to edit and send again. Held until that session's message box takes it (it may not be shown yet).

const waiting = new Map<string, string>();
const boxes = new Set<(sessionId: string) => void>();

/** Puts text in the session's message box, replacing what was being written there. */
export function prefillComposer(sessionId: string, text: string) {
  waiting.set(sessionId, text);
  for (const take of boxes) take(sessionId);
}

/** A session's message box takes the text put in it (prefillComposer), now and from then on, through set. */
export function usePrefill(sessionId: string, set: (text: string) => void) {
  useEffect(() => {
    const take = (id: string) => {
      const text = waiting.get(id);
      if (id !== sessionId || text === undefined) return;
      waiting.delete(id);
      set(text);
    };
    take(sessionId);
    boxes.add(take);
    return () => void boxes.delete(take);
  }, [sessionId, set]);
}
