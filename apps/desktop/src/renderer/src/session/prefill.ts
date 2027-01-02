import { useEffect } from "react";
import { withQuote } from "./quote";

// Text put in a session's message box from elsewhere on its page: after a rollback, the prompt of the first turn it
// discarded, to edit and send again; a part of a reply, quoted. Held until that session's message box takes it (it may not be shown yet).

const waiting = new Map<string, (was: string) => string>();
const boxes = new Set<(sessionId: string) => void>();

/** Puts text in the session's message box, if nothing is being written there (所有者 2026-12-22). */
export function prefillComposer(sessionId: string, text: string) {
  put(sessionId, (was) => (was.trim() === "" ? text : was));
}

/** Quotes the selected text in the session's message box, after what is being written there. */
export function quoteInComposer(sessionId: string, selected: string) {
  put(sessionId, (was) => withQuote(was, selected));
}

function put(sessionId: string, change: (was: string) => string) {
  waiting.set(sessionId, change);
  for (const take of boxes) take(sessionId);
}

/** A session's message box takes the text put in it, now and from then on, through set. What is being written stays: a
 * prompt (prefillComposer) comes only into an empty box, and is still in the conversation above, to copy. */
export function usePrefill(sessionId: string, set: (change: (was: string) => string) => void) {
  useEffect(() => {
    const take = (id: string) => {
      const change = waiting.get(id);
      if (id !== sessionId || !change) return;
      waiting.delete(id);
      set(change);
    };
    take(sessionId);
    boxes.add(take);
    return () => void boxes.delete(take);
  }, [sessionId, set]);
}
