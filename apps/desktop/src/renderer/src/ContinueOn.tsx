import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type KeyboardEvent as ReactKeyboardEvent, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import type { ListContinueTargetsResponse } from "@aide/proto/local";
import { SessionStatus, type Session } from "@aide/proto/session";
import { displayTitle } from "@aide/core";
import { local } from "./api";
import { cancellable, stageLine, stepped, whyNot, type Move } from "./continueView";
import { menuKeys } from "./components";
import { growFrom, useMenuGoes } from "./glide";
import { Icon } from "./icons";
import { machineName } from "./names";
import { errorText, useStore, type Store } from "./store";
import { i18n } from "../../shared/i18n";

// Continue On (工单 #250, docs/continue-on.md) in the window: the menu of the machines a session can go on on (a
// session's ⋯ menu, its context menu, its page's toolbar), the moves under way with their stages, and, on a session's
// page, where it went on or came from.

/** A key of common worked out here (its args too), said. */
const say = (key: string, args?: object) => i18n.t(`common:${key}` as never, args as never) as unknown as string;

let moves = new Map<string, Move>();
const aborts = new Map<string, AbortController>();
const heard = new Set<() => void>();
const tell = () => heard.forEach((f) => f());
const hear = (f: () => void) => (heard.add(f), () => void heard.delete(f));
function put(id: string, m?: Move) {
  moves = new Map(moves);
  if (m) moves.set(id, m);
  else moves.delete(id);
  tell();
}

/** The move of session id this window asked for, while it goes, failed, or once done. */
export function useMove(id: string): Move | undefined {
  return useSyncExternalStore(hear, () => moves.get(id));
}

/** Whether a session can be offered to go on on another machine from here: the owner's device, another machine. */
export function continuable(st: Store, s: Session): boolean {
  return !st.status?.machineOnly && st.machines.length > 1 && s.status !== SessionStatus.ARCHIVED && s.continuedToSessionId === "";
}

/**
 * Moves session id to the machine given: its stages heard as they come; a failure stays on its page to retry. The
 * other machine made the session: this one's page then says where it went on.
 */
export async function continueOn(st: Store, id: string, to: { machineId: string; machineName: string }) {
  const was = moves.get(id);
  if (was && was.error === undefined && was.stage !== "done") return;
  const ac = new AbortController();
  aborts.set(id, ac);
  let m: Move = { sessionId: id, machineId: to.machineId, machineName: to.machineName, stage: "preparing", sent: 0n, total: 0n };
  put(id, m);
  try {
    for await (const p of local.continueSessionOn({ sessionId: id, machineId: to.machineId }, { signal: ac.signal })) {
      m = stepped(m, p);
      put(id, m);
    }
    put(id, { ...m, stage: "done" });
    st.show(i18n.t("common:continueOn.done", { machine: to.machineName }));
  } catch (e) {
    put(id, ac.signal.aborted ? undefined : { ...m, error: errorText(e) });
  } finally {
    if (aborts.get(id) === ac) aborts.delete(id);
  }
}

/** Calls the move off, before the other machine made its session: both undo what they began. */
export function cancelMove(id: string) {
  aborts.get(id)?.abort();
}

/** Where the machine menu opens: a point, the menu to its right (or, align "right", to its left), and whether by key. */
type At = { x: number; y: number; align?: "left" | "right"; key?: boolean; back?: HTMLElement };
let picking: { s: Session; at: At } | null = null;

/** Opens the menu of the machines session s can go on on. */
export function pickMachine(s: Session, at: At) {
  picking = { s, at };
  tell();
}

/** The machine menu, once in the window; open while pickMachine asked for it. */
export function ContinuePicker() {
  const p = useSyncExternalStore(hear, () => picking);
  if (!p) return null;
  return <PickerMenu key={p.s.sessionId + p.at.x + p.at.y} s={p.s} at={p.at} onClose={() => ((picking = null), tell())} />;
}

function PickerMenu({ s, at, onClose }: { s: Session; at: At; onClose: () => void }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<CSSProperties>({ left: -9999, top: at.y });
  useMenuGoes(ref);
  const [res, setRes] = useState<ListContinueTargetsResponse | { error: string }>();
  useEffect(() => {
    let gone = false;
    local.listContinueTargets({ sessionId: s.sessionId }).then(
      (r) => !gone && setRes(r),
      (e) => !gone && setRes({ error: errorText(e) }),
    );
    return () => void (gone = true);
  }, [s.sessionId]);
  useLayoutEffect(() => {
    const el = ref.current!;
    let left = at.align === "right" ? at.x - el.offsetWidth : at.x;
    if (left + el.offsetWidth > innerWidth - 8) left = innerWidth - 8 - el.offsetWidth;
    const top = at.y + el.offsetHeight > innerHeight - 8 ? Math.max(8, innerHeight - 8 - el.offsetHeight) : at.y;
    left = Math.max(8, left);
    setPos({ left, top, transformOrigin: growFrom(el, left, top, at.x, at.y) });
    (at.key ? el.querySelector<HTMLElement>("[role=menuitem]:not(:disabled)") : el)?.focus();
  }, [at, res]);
  useEffect(() => {
    const outside = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && onClose();
    document.addEventListener("mousedown", outside);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", outside);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);
  // The app's menu keys, Esc back to what opened it (工单 #291 #47); ← too, as it opens beside another menu.
  const onKeyDown = (e: ReactKeyboardEvent) => {
    e.stopPropagation();
    if (menuKeys(e, ref.current, onClose, at.back) || e.key !== "ArrowLeft") return;
    e.preventDefault();
    onClose();
    if (at.back?.isConnected) at.back.focus();
  };
  const said = (w: ReturnType<typeof whyNot>) => (!w ? "" : "text" in w ? w.text : say(w.key, w.args));
  const refused = res && !("error" in res) && res.refused !== "" ? said(whyNot({ available: false, reason: res.refused, code: res.refusedCode, machineName: machineName(st, s.machineId) }, (k) => i18n.exists(`common:${k}`))) : "";
  return (
    <div className="vmenu cont-menu" role="menu" aria-label={t("continueOn.menu")} tabIndex={-1} ref={ref} style={pos} onClick={(e) => e.stopPropagation()} onKeyDown={onKeyDown} onContextMenu={(e) => e.stopPropagation()}>
      <div className="cont-h">{t("continueOn.title", { title: displayTitle(s) })}</div>
      {!res ? (
        <div className="cont-line">{t("continueOn.looking")}</div>
      ) : "error" in res ? (
        <div className="cont-line err">{res.error}</div>
      ) : (
        <>
          {refused && <div className="cont-line err">{refused}</div>}
          {!refused && res.busy && <div className="cont-line">{t("continueOn.busy")}</div>}
          {res.targets.length === 0 && <div className="cont-line">{t("continueOn.none")}</div>}
          {res.targets.map((m) => {
            const why = refused ? "" : said(whyNot(m, (k) => i18n.exists(`common:${k}`)));
            return (
              <button
                key={m.machineId}
                className={`mi ${why ? "two" : ""}`}
                role="menuitem"
                tabIndex={-1}
                disabled={!m.available}
                onMouseMove={(e) => e.currentTarget.focus()}
                onClick={() => (onClose(), void continueOn(st, s.sessionId, m))}
              >
                <span className="cont-m"><Icon name="laptop" className="sm" />{m.machineName}</span>
                {why && <span className="cont-why">{why}</span>}
              </button>
            );
          })}
        </>
      )}
    </div>
  );
}

/**
 * Over a session's conversation: its move as it goes (stopped, or the turn interrupted to go now), a failure to try
 * again, and, moved, where it went on.
 */
export function ContinueBanner({ s }: { s: Session }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const m = useMove(s.sessionId);
  const to = s.continuedToSessionId !== "" ? { id: s.continuedToSessionId, machine: machineName(st, s.continuedToMachineId) } : m?.stage === "done" && m.newSessionId ? { id: m.newSessionId, machine: m.machineName } : undefined;
  if (to) {
    return (
      <div className="anote cont-note" data-testid="session-continued-to" role="status">
        <Icon name="devices" className="sm" />
        <span>{t("continueOn.movedTo", { machine: to.machine })}</span>
        <button type="button" className="link" onClick={() => st.select(to.id)}>{t("continueOn.open")}</button>
      </div>
    );
  }
  if (!m || m.stage === "done") return null;
  const line = stageLine(m);
  const pct = m.stage === "sending" && m.total > 0n ? Number((m.sent * 100n) / m.total) : undefined;
  return (
    <div className={`anote cont-note ${m.error !== undefined ? "err" : ""}`} data-testid="session-continue" role="status">
      <Icon name={m.error !== undefined ? "warn" : "devices"} className="sm" />
      <div className="cont-text">
        <span>{say(line.key, line.args)}</span>
        {m.error !== undefined && <span className="cont-err">{m.error}</span>}
        {pct !== undefined && <span className="cont-bar" aria-hidden="true"><span style={{ width: `${pct}%` }} /></span>}
      </div>
      <span className="cont-acts">
        {m.stage === "waiting" && m.error === undefined && (
          <button type="button" className="btn sm" onClick={() => confirmInterrupt(st, s, m.machineName)}>{t("continueOn.interrupt")}</button>
        )}
        {cancellable(m) && <button type="button" className="btn sm" onClick={() => cancelMove(s.sessionId)}>{t("continueOn.cancel")}</button>}
        {m.error !== undefined && (
          <>
            <button type="button" className="btn sm" onClick={() => void continueOn(st, s.sessionId, m)}>{t("continueOn.retry")}</button>
            <button type="button" className="btn sm" onClick={() => put(s.sessionId)}>{t("continueOn.dismiss")}</button>
          </>
        )}
      </span>
    </div>
  );
}

/** The turn the move waits for, interrupted after the owner says so: the move goes on at once. */
function confirmInterrupt(st: Store, s: Session, machine: string) {
  st.set({
    sheet: {
      kind: "confirm",
      title: i18n.t("common:continueOn.interruptTitle", { machine }),
      message: i18n.t("common:continueOn.interruptMessage"),
      button: i18n.t("common:continueOn.interruptButton"),
      run: () => local.interruptSession({ sessionId: s.sessionId }),
    },
  });
}

/** Under the conversation's first lines of a session that came from another machine: from where, and the way back. */
export function ContinuedFrom({ s }: { s: Session }) {
  const { t } = useTranslation("common");
  const st = useStore();
  if (s.continuedFromSessionId === "") return null;
  return (
    <div className="anote lineage-note" data-testid="session-continued-from">
      <Icon name="devices" className="sm" />
      <span>{t("continueOn.movedFrom", { machine: machineName(st, s.continuedFromMachineId) })}</span>
      <button type="button" className="link" onClick={() => st.select(s.continuedFromSessionId)}>{t("continueOn.openOriginal")}</button>
    </div>
  );
}
