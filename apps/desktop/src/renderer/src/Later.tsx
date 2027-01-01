import { useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { SessionStatus, type Session } from "@aide/proto/session";
import { displayTitle, isPutOff, laterChoices, laterTime, putOffSessions, t as coreT } from "@aide/core";
import { i18n } from "../../shared/i18n";
import { local } from "./api";
import { MenuAt, type MenuPoint } from "./components";
import { Glide } from "./glide";
import { Icon } from "./icons";
import { senderLine } from "./names";
import { useNow, useSessions, useStore, type Store } from "./store";

// 稍后再看: a session the owner puts off until a time. It leaves the lists of what needs them, and comes back by
// itself; its machine keeps the time (Session.later), so every device agrees.

/** Puts a session off until a time, or, without one, takes that back; said with an undo, as it leaves the lists. */
export async function setLater(st: Store, s: Session, until?: Date) {
  let now: Session | undefined;
  const ok = await st.run(async () => {
    now = (await local.setSessionLater({ sessionId: s.sessionId, until: until && timestampFromDate(until) })).session;
    if (now) st.noteSession(now);
  });
  if (ok && until && now) st.show(i18n.t("common:later.done", { title: displayTitle(s), time: laterTime(now, new Date()) }), () => void setLater(st, s));
}

/** The one entry of a session's menus: 「稍后再看」, or, while it is put off, 「现在就看」, which takes it back. */
export function laterEntry(st: Store, s: Session, at: () => MenuPoint): { id: string; label: string; pick: boolean; run: () => void } | undefined {
  if (s.status === SessionStatus.ARCHIVED) return undefined;
  return isPutOff(s)
    ? { id: "lookNow", label: coreT("later.now"), pick: false, run: () => void setLater(st, s) }
    : { id: "later", label: coreT("later.title"), pick: true, run: () => pickLater(s, at()) };
}

let picking: { s: Session; at: MenuPoint } | null = null;
const heard = new Set<() => void>();
const hear = (f: () => void) => (heard.add(f), () => void heard.delete(f));
function pickLater(s: Session, at: MenuPoint) {
  picking = { s, at };
  heard.forEach((f) => f());
}
const close = () => {
  picking = null;
  heard.forEach((f) => f());
};

/** The menu of the times to put a session off to, once in the window; open while an entry asked for it. */
export function LaterPicker() {
  const p = useSyncExternalStore(hear, () => picking);
  return p && <Times key={p.s.sessionId + p.at.x + p.at.y} s={p.s} at={p.at} />;
}

function Times({ s, at }: { s: Session; at: MenuPoint }) {
  const st = useStore();
  const [choices] = useState(() => laterChoices(new Date()));
  return (
    <MenuAt at={at} label={coreT("later.title")} onClose={close}>
      {choices.map((c) => (
        <button key={c.id} className="mi" role="menuitem" tabIndex={-1} onMouseMove={(e) => e.currentTarget.focus()} onClick={() => (close(), void setLater(st, s, c.at))}>
          {coreT(`later.choice.${c.id}`)}
        </button>
      ))}
    </MenuAt>
  );
}

/** In a list, in the place of a session's state: a small clock, when it comes back in its tooltip (or beside it). */
export function LaterMark({ s, now }: { s: Session; now: Date }) {
  const { t } = useTranslation("common");
  const words = t("later.back", { time: laterTime(s, now) });
  return <span className="later-mark" role="img" aria-label={words} title={words}><Icon name="clock" /></span>;
}

/** On the overview, the sessions put off, folded: when each comes back, the first one first, and 现在就看. Not shown when there is none. */
export function PutOff() {
  const { t } = useTranslation("common");
  const st = useStore();
  const now = useNow(30_000);
  const box = useRef<HTMLDivElement>(null);
  const list = useSessions((x) => putOffSessions(x.sessions));
  if (list.length === 0) return null;
  return (
    <details className="fold later-fold" id="ov-later">
      <summary className="sec-h">
        {coreT("later.title")}
        <span className="n">· {list.length}</span>
      </summary>
      <div className="card attn" role="list" ref={box}>
        <Glide of={box} order={`l ${list.map((s) => s.sessionId).join(" ")}`}>
          {list.map((s) => (
            <div key={s.sessionId} className="arow" role="listitem" data-glide={s.sessionId}>
              <span className="ai later"><Icon name="clock" /></span>
              <div className="at">
                <b title={displayTitle(s)}>{displayTitle(s)}</b>
                <span>{t("later.back", { time: laterTime(s, now) })} · {senderLine(st, s)}</span>
              </div>
              <div className="arow-acts">
                <button className="btn" onClick={() => void setLater(st, s)}>{coreT("later.now")}</button>
                <button className="btn" onClick={() => st.select(s.sessionId)}>{t("sessionMenu.open")}</button>
              </div>
            </div>
          ))}
        </Glide>
      </div>
    </details>
  );
}
