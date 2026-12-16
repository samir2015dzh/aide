import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Session } from "@aide/proto/session";
import { displayTitle, listTime, pendingQuestion, quickChoice, teamState, updatedDate, type TeamState } from "@aide/core";
import { local } from "./api";
import { Icon } from "./icons";
import { senderLine } from "./Sidebar";
import { useNow, useStore } from "./store";
import "./team.css";

// The team (docs/her-team.md §4.2, §14.4): its state, a question answered in place where one click can, and what just
// finished, for the overview. The old team panel and name-tag words were no longer shown anywhere, and went with
// their styles (工单 #291 #68).

/** The team's state from the window's sessions and requests to connect. */
export function useTeam(): TeamState {
  const st = useStore();
  return teamState(st.sessions);
}

/** The buttons that answer a question with one click, when it is one (§4.3); null otherwise. */
export function QuickAnswer({ s }: { s: Session }) {
  const { t } = useTranslation("common");
  const st = useStore();
  // The answer on its way: every button waits, the one pressed says so (工单 #291 #39).
  const [sending, setSending] = useState("");
  const q = pendingQuestion(s);
  const item = q && quickChoice(q);
  if (!q || !item) return null;
  const answer = (label: string) => {
    if (sending) return;
    setSending(label);
    void st
      .run(
        () => local.answerQuestion({ sessionId: s.sessionId, questionId: q.questionId, answers: [{ itemId: item.id, selected: [label], text: "" }], decline: false }),
        t("team.answered", { answer: label }),
      )
      .finally(() => setSending(""));
  };
  return (
    <span className="qa" aria-busy={sending !== ""}>
      {item.options.map((o) => (
        <button key={o.label} className="btn" disabled={sending !== ""} onClick={() => answer(o.label)} title={o.description || undefined}>
          {o.label}
        </button>
      ))}
    </span>
  );
}

/** A session done: what it changed, and when. */
export function FinishedRow({ s, onOpen }: { s: Session; onOpen?: () => void }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const now = useNow(30_000);
  const d = s.progress?.diffStat;
  return (
    <button className="tm-row" onClick={() => (onOpen?.(), st.select(s.sessionId))}>
      <Icon name="check" className="tm-ok" />
      <span className="tm-main">
        <b>{displayTitle(s)}</b>
        <span>
          {senderLine(st, s)} · {d && d.filesChanged > 0 ? t("team.changed", { count: d.filesChanged, add: d.insertions, del: d.deletions }) : t("team.noChanges")}
        </span>
      </span>
      <span className="tm-when">{listTime(updatedDate(s), now)}</span>
    </button>
  );
}
