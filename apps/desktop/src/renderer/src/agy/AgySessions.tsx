import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { agoText, dateOf, transcript } from "@aide/core";
import type { AntigravitySessionEntry } from "@aide/proto/local";
import { EventView, type SessionEvent } from "@aide/proto/session";
import { local } from "../api";
import { MachineTag } from "../MachineTag";
import { errorText, useNow } from "../store";
import "../dsh/dsh.css";

// The conversations the Antigravity app keeps on the owner's machines (工单 #184, docs/antigravity-sessions.md), listed
// on Antigravity's bot page (bots/OwnSessions.tsx) by title and last activity; here what was said in each. Read only:
// the app's conversations can't go on in Aide (Aide's Antigravity sessions are its ACP server's, kept elsewhere). One
// whose files this version of Aide can't read is still listed, saying so, its content not shown.

const pageSize = 200;

function baseName(p: string): string {
  const parts = p.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

/** An Antigravity conversation's line: when, how many messages, the folder; or that it can't be read yet. */
export function useAgyLine(): (e: AntigravitySessionEntry, withTime: boolean) => string {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  return (e, withTime) => {
    const s = e.session!;
    const at = dateOf(s.lastActivityAt);
    return [
      !s.source ? t("agy.unreadable") : t("agy.turns", { count: s.turns }),
      withTime && at ? agoText(at, now) : "",
      baseName(s.cwd),
    ]
      .filter(Boolean)
      .join(" · ");
  };
}

/** What was said in one conversation, newest page first; earlier pages on request. */
export function AgyTranscript({ entry, line }: { entry: AntigravitySessionEntry; line: string }) {
  const { t } = useTranslation("common");
  const s = entry.session!;
  const [events, setEvents] = useState<SessionEvent[]>([]);
  const [more, setMore] = useState(false);
  const [error, setError] = useState("");
  const [read, setRead] = useState(false);
  const page = useCallback(
    (beforeSeq: bigint) =>
      local.readAntigravitySession({ machineId: entry.machineId, sessionId: s.sessionId, beforeSeq, limit: pageSize, view: EventView.FULL }).then(
        (r) => {
          setEvents((old) => (beforeSeq > 0n ? [...r.events, ...old] : r.events));
          setMore(r.hasMoreBefore);
          setError("");
          setRead(true);
        },
        (e) => (setError(errorText(e)), setRead(true)),
      ),
    [entry.machineId, s.sessionId],
  );
  useEffect(() => {
    if (s.source) page(0n);
  }, [page, s.source, s.lastActivityAt?.seconds]);
  const items = transcript(events, false);
  return (
    <>
      <div className="dsh-head">
        <div className="dsh-head-row">
          <h2>{s.title || s.sessionId}</h2>
          <MachineTag machineId={entry.machineId} />
        </div>
        <span>{[line, s.source === "transcript" ? t("agy.fromTranscript") : "", s.cwd].filter(Boolean).join(" · ")}</span>
      </div>
      <p className="dsh-note agy-readonly">{t("agy.readOnly")}</p>
      {!s.source ? (
        <p className="dsh-msg end err">{t("agy.unreadableNote", { why: s.error })}</p>
      ) : (
        <>
          {error && <p className="dsh-msg end err">{error}</p>}
          {more && (
            <button className="btn sm" onClick={() => events.length && page(events[0].seq)}>
              {t("dsh.earlier")}
            </button>
          )}
          {items.map((it) =>
            it.kind === "user" ? (
              <div key={String(it.seq)} className="dsh-msg user">
                {it.text}
              </div>
            ) : it.kind === "agent" ? (
              <div key={String(it.seq)} className="dsh-msg">
                {it.text}
              </div>
            ) : null,
          )}
          {read && items.length === 0 && !error && <p className="dsh-empty">{t("dsh.empty")}</p>}
        </>
      )}
    </>
  );
}
