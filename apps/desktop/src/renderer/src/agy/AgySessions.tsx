import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { agoText, dateOf, transcript } from "@aide/core";
import type { AntigravitySessionEntry } from "@aide/proto/local";
import { EventView, type SessionEvent } from "@aide/proto/session";
import { instanceFrom, rcHome, rcLink, savedInstance, saveInstance } from "../agyRemote";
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
      <RemoteControl entry={entry} />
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

/**
 * Going on with it in Antigravity's own Remote Control (工单 #186): its dashboard, or — once the owner pasted the
 * address Remote Control shows for this machine — straight into this conversation. Aide only opens the browser.
 */
function RemoteControl({ entry }: { entry: AntigravitySessionEntry }) {
  const { t } = useTranslation("common");
  const [instance, setInstance] = useState(() => savedInstance(entry.machineId));
  const [pasting, setPasting] = useState(false);
  const [text, setText] = useState("");
  const [bad, setBad] = useState(false);
  const open = () => {
    window.aide?.openExternal(instance ? rcLink(instance, entry.session!.sessionId) : rcHome);
    if (!instance) setPasting(true);
  };
  const save = () => {
    const id = instanceFrom(text);
    setBad(!id);
    if (!id) return;
    saveInstance(entry.machineId, id);
    setInstance(id);
    setPasting(false);
    setText("");
  };
  return (
    <section className="claude-go-on" aria-label={t("agy.rcTitle")}>
      <div className="fhead">{t("agy.rcTitle")}</div>
      <p className="dsh-note">{t("agy.rcNote")}</p>
      <div className="agy-rc-acts">
        <button className="btn sm primary" onClick={open}>
          {t("agy.rcOpen")}
        </button>
        {instance && <span className="dsh-note">{t("agy.rcDirect", { instance })}</span>}
        {instance && (
          <button className="link" onClick={() => (saveInstance(entry.machineId, undefined), setInstance(undefined), setPasting(true))}>
            {t("agy.rcForget")}
          </button>
        )}
      </div>
      {!instance && pasting && (
        <>
          <p className="dsh-note">{t("agy.rcPasteNote", { name: entry.machineName || entry.machineId })}</p>
          <div className="agy-rc-acts">
            <input
              className="field"
              value={text}
              placeholder={t("agy.rcPastePlaceholder")}
              aria-label={t("agy.rcPastePlaceholder")}
              onChange={(e) => (setText(e.target.value), setBad(false))}
              onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), save())}
            />
            <button className="btn sm" disabled={!text.trim()} onClick={save}>
              {t("agy.rcSave")}
            </button>
          </div>
          {bad && (
            <p className="sheet-err" role="alert">
              {t("agy.rcBad")}
            </p>
          )}
        </>
      )}
    </section>
  );
}
