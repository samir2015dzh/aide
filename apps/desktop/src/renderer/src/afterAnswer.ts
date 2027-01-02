import { useEffect, useRef } from "react";
import { nextQuestion } from "@aide/core";
import { i18n } from "../../shared/i18n";
import { readDraft, readDraftFiles } from "./session/drafts";
import type { Store } from "./store";

// Once a question is answered on its session's page, the next session that asks: several waiting are answered one
// after the other. After Alma's, which moves on by itself too (MIT).

let go: ((answered: string, questionId: string) => boolean) | undefined;

/** Goes to the next session that asks, from the page of the one just answered; false when it stays there. */
export const afterAnswer = (sessionId: string, questionId: string): boolean => go?.(sessionId, questionId) ?? false;

/** Kept by the window (commands.ts): the question's own panel is gone once it is answered. */
export function useAfterAnswer(st: Store) {
  const latest = useRef(st);
  latest.current = st;
  useEffect(() => {
    const mine = (answered: string, questionId: string) => {
      const st = latest.current;
      const here = st.selection.kind === "session" && st.selection.id === answered && !st.sheet && !st.searching;
      // Something is being written to it: that comes first.
      const key = `session:${answered}`;
      if (!here || readDraft(key).trim() !== "" || readDraftFiles(key).length > 0) return false;
      const next = nextQuestion(st.sessions, answered, questionId);
      if (!next) return false;
      movedAt = performance.now();
      st.select(next.sessionId);
      // Once the question there has come up: the toast stands over it, not on it (ToastCard).
      setTimeout(() => st.show(i18n.t("session:question.next"), undefined, undefined, { label: i18n.t("session:question.back"), run: () => st.select(answered) }), COMES_UP_MS);
      return true;
    };
    go = mine;
    return () => void (go === mine && (go = undefined));
  }, []);
}

/** How long a question's panel takes to rise into its place (.cbar.q). */
const COMES_UP_MS = 300;

/** How long after the page changed by itself a press is still meant for the one before. */
const SETTLE_MS = 1500;
let movedAt = -Infinity;
/** Whether the page just changed by itself: a key pressed now is no answer to the question on it. */
export const justMoved = (now = performance.now()): boolean => now - movedAt < SETTLE_MS;
