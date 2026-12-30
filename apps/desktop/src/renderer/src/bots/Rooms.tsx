import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { agoText, allBots, dateOf, displayTitle, listTime } from "@aide/core";
import { RoomDeliveryState, RoomMode, RoomRun, type Room, type RoomDelivery, type RoomMessage } from "@aide/proto/machine";
import { local } from "../api";
import { PopMenu, StateText, useFocusTrap, useLeaving, type MenuEntry } from "../components";
import { Thumb, useArrivals } from "../glide";
import { Icon } from "../icons";
import { TimeLine } from "../session/Chat";
import { ToBottomStick, useFollowEnd } from "../session/FollowEnd";
import type { FollowRow } from "../session/followEndLogic";
import { Markdown } from "../session/Markdown";
import { Picker } from "../Picker";
import { newestRead } from "../reads";
import { errorText, useNow, useStore, type Store } from "../store";
import { useSendKey } from "../sendKey";
import { machineName } from "../names";
import { deliveryWords } from "./Bots";
import { BotFace } from "./BotFace";
import { useRoster } from "./roster";
import { atQuery, namedIn } from "./roomNames";
import { Composer, useComposerDraft, type ComposerState } from "./Composer";

// Rooms (ROOMS-DESIGN-2026-11-22, G2-b/c): the owner and several bots, kept on a machine of the owner's (the host).
// In the roster beside the bots, each with its last line and what the owner has not read; a room's page has its
// members, how it is run, on one button with a panel of its ways (manual: only those the owner names are woken; round table: bots hand on to each other by
// naming one, up to the round limit, and the owner can stop it), and one timeline: every message with who said it
// and what became of it, a [FINAL] reply sealed as the room's result, to copy or export.

/**
 * Deduplicates read-only shadow rooms replicated across multiple machines by roomId,
 * keeping the copy with the newest updatedAt (preferring an online machine on ties)
 * and the maximum unread count.
 */
export function oneShadowEach(rooms: Room[], onlineIds?: ReadonlySet<string>): Room[] {
  const out: Room[] = [];
  const shadowIdx = new Map<string, number>();
  for (const r of rooms) {
    if (!r.shadow) {
      out.push(r);
      continue;
    }
    const existingIdx = shadowIdx.get(r.roomId);
    if (existingIdx === undefined) {
      shadowIdx.set(r.roomId, out.length);
      out.push(r);
      continue;
    }
    const prev = out[existingIdx];
    const prevSec = prev.updatedAt?.seconds ?? 0n;
    const prevNanos = prev.updatedAt?.nanos ?? 0;
    const curSec = r.updatedAt?.seconds ?? 0n;
    const curNanos = r.updatedAt?.nanos ?? 0;
    const curNewer = curSec > prevSec || (curSec === prevSec && curNanos > prevNanos);
    const sameTime = curSec === prevSec && curNanos === prevNanos;
    const preferCur = curNewer || (sameTime && !!onlineIds?.has(r.hostMachineId) && !onlineIds?.has(prev.hostMachineId));
    const chosen = preferCur ? r : prev;
    const unread = Math.max(prev.unread, r.unread);
    out[existingIdx] = chosen.unread === unread ? chosen : { ...chosen, unread };
  }
  return out;
}

/**
 * The rooms on the owner's machines, from their status on the Watch the app has (each machine puts the rooms it
 * hosts there), newest first: nothing is asked for while the window is idle.
 */
export function useRooms(): Room[] {
  const st = useStore();
  return useMemo(() => {
    const online = new Set(st.machines.filter((m) => m.online || m.local).map((m) => m.machineId));
    return oneShadowEach(
      st.machines.flatMap((m) => m.status?.rooms ?? []).filter((r) => !r.direct),
      online,
    ).sort((x, y) => Number(y.updatedAt?.seconds ?? 0n) - Number(x.updatedAt?.seconds ?? 0n));
  }, [st.machines]);
}

/**
 * Replies for a room that wait at the post office while its host is away (工单 #74): what the post office counts for
 * the room (every member's, a personal agent's too: their envelopes name the room), or, from a relay that does not
 * count them yet, what the other machines say they sent it; and since when.
 */
export function waitingReplies(st: Pick<Store, "machines">, roomId: string, post?: ReadonlyMap<string, { count: number; since?: Date }>): { count: number; since?: Date } {
  let count = 0;
  let since: Date | undefined;
  for (const m of st.machines) {
    for (const o of m.status?.roomOutbox ?? []) {
      if (o.roomId !== roomId) continue;
      count += o.replies;
      const at = dateOf(o.since);
      if (at && (!since || at < since)) since = at;
    }
  }
  const p = post?.get(roomId);
  return p && p.count >= count ? p : { count, since };
}

/** What waits at the post office for these hosts (while they are away), by room; read again every 15 s. */
export function usePostWaiting(hosts: string[]): ReadonlyMap<string, { count: number; since?: Date }> {
  const [by, setBy] = useState<ReadonlyMap<string, { count: number; since?: Date }>>(new Map());
  const key = [...new Set(hosts)].sort().join(",");
  useEffect(() => {
    if (!key) return setBy(new Map());
    let gone = false;
    const read = () =>
      Promise.all(key.split(",").map((machineId) => local.listRoomWaiting({ machineId }).then((r) => r.rooms, () => []))).then((all) => {
        if (gone) return;
        const m = new Map<string, { count: number; since?: Date }>();
        for (const r of all.flat()) m.set(r.roomId, { count: r.messages, since: dateOf(r.since) });
        setBy(m);
      });
    read();
    const every = setInterval(read, 15_000);
    return () => ((gone = true), clearInterval(every));
  }, [key]);
  return by;
}

/** A room's state in a line, as the roster and its page say it. */
export function roomLine(t: TFunction<"common">, r: Room): string {
  switch (r.run) {
    case RoomRun.RUNNING:
      // A round is a hand-on from bot to bot: none yet while the first ones answer the owner.
      if (r.mode !== RoomMode.ROUNDTABLE) return t("rooms.run.waiting");
      return r.round === 0 ? t("rooms.run.tableStart", { max: r.maxRounds }) : t("rooms.run.table", { round: r.round, max: r.maxRounds });
    case RoomRun.PAUSED:
      return t("rooms.run.paused");
    case RoomRun.STOPPED_LIMIT:
      return t("rooms.run.limit");
    case RoomRun.STOPPED_OWNER:
      return t("rooms.run.stopped");
  }
  return r.lastLine || t("rooms.run.idle");
}

/** The roster's rooms: one row each, and a button to make one. */
export function SidebarRooms() {
  const st = useStore();
  const { t } = useTranslation("common");
  const rooms = useRooms();
  const bots = allBots(useRoster());
  const key = "bots:rooms";
  const open = !st.collapsed.includes(key);
  const sel = st.selection.kind === "room" ? st.selection.roomId : "";
  const away = rooms.map((r) => r.hostMachineId).filter((id) => st.machines.some((m) => m.machineId === id && !m.online && !m.local));
  const post = usePostWaiting(away);
  const unread = rooms.reduce((n, r) => n + r.unread, 0);
  return (
    <div role="group" aria-label={t("rooms.title")}>
      <div className="grp-h-row" data-glide="g:rooms">
        <button className={`grp-h ${open ? "" : "shut"}`} aria-expanded={open} onClick={() => st.set({ collapsed: open ? [...st.collapsed, key] : st.collapsed.filter((c) => c !== key) })}>
          {t("rooms.title")}
          <Icon name="caret" className="sm" />
          {!open && unread > 0 && <span className="cnt-w">{unread}</span>}
        </button>
        <button className="tb" title={t("rooms.new")} aria-label={t("rooms.new")} onClick={() => st.set({ sheet: { kind: "newRoom" } })}>
          <Icon name="plus" className="sm" />
        </button>
      </div>
      {open && rooms.length === 0 && <div className="side-none" data-glide="rooms:none">{t("rooms.none")}</div>}
      {open && rooms.map((r) => (
        <button key={r.roomId} data-glide={`room/${r.roomId}`} className={`bot-row ${sel === r.roomId ? "sel" : ""}`} aria-current={sel === r.roomId || undefined} onClick={() => st.set({ selection: { kind: "room", machineId: r.hostMachineId, roomId: r.roomId } })}>
          {sel === r.roomId && <Thumb group="side" className="selbar" />}
          <span className="room-faces" aria-hidden="true">
            {r.members.slice(0, 3).map((m) => {
              const b = bots.find((x) => x.key === m.botKey);
              return b ? <BotFace key={m.botKey} b={b} size={18} still /> : <span key={m.botKey} className="bav" style={{ width: 18, height: 18 }}><span className="bav-in" style={{ background: "var(--color-presence-off)" }} /></span>;
            })}
          </span>
          <span className="bot-t">
            <span className="bot-l1">
              <b>{r.name}</b>
              {r.shadow && <span className="room-ro-tag">{t("rooms.shadowBadge")}</span>}
            </span>
            <span className="bot-l2">{((w) => (w.count ? t("rooms.waitingShort", { count: w.count }) : roomLine(t, r)))(waitingReplies(st, r.roomId, post))}</span>
          </span>
          {r.unread > 0 && <span className="cnt-w">{r.unread}</span>}
        </button>
      ))}
    </div>
  );
}

/** What became of the owner's message for a member, in words. */
export function DeliveryLine({ d, name }: { d: RoomDelivery; name: string }) {
  const { t } = useTranslation("common");
  const w = deliveryWords(t, d.state, name, d.reason, d.reminded, d.untaken);
  const failed = d.state === RoomDeliveryState.FAILED || d.state === RoomDeliveryState.REFUSED || d.state === RoomDeliveryState.SKIPPED;
  return (
    <span className={`chat-state ${w.bad ? "warn" : ""}`} data-state={d.state}>
      {failed && <Icon name="alert" className="sm" />}
      {w.text}
    </span>
  );
}

/** A sealed [FINAL] reply: the room's agreed result, to copy or export as Markdown. */
function FinalCard({ m, room }: { m: RoomMessage; room: Room }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const body = m.text.replace(/^\s*\[FINAL\]\s*/, "");
  const exportIt = () => {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([`# ${room.name}\n\n${body}\n\n— ${m.fromName}\n`], { type: "text/markdown" }));
    a.download = `${room.name}.md`;
    a.click();
    URL.revokeObjectURL(a.href);
  };
  return (
    <div className="room-final" role="article" aria-label={t("rooms.final")}>
      <div className="room-final-h">
        <Icon name="check" className="sm" />
        <b>{t("rooms.final")}</b>
        <span className="muted">{t("rooms.finalFrom", { name: m.fromName })}</span>
      </div>
      <Markdown text={body} />
      <div className="room-final-acts">
        <button className="btn sm" onClick={() => navigator.clipboard.writeText(body).then(() => st.show(t("rooms.copied")))}>{t("rooms.copy")}</button>
        <button className="btn sm" onClick={exportIt}>{t("rooms.export")}</button>
        <span className="muted mono" title={m.finalSha256}>{t("rooms.sealed")}</span>
      </div>
    </div>
  );
}

/**
 * A room's timeline: the owner's messages (with what became of them for each member woken), the members' (by name,
 * their coding agent's session to open), the host's own lines, a [FINAL] reply as its card, and in manual mode a
 * member's naming another as a suggestion the owner can hand on. For read-only shadow conversations (#124), renders
 * sender -> recipient, timestamp, optional subject, and reply reference.
 */
/** Beside a shadow letter's time (the post office's): the time its sender says, when they are minutes apart (工单 #163). */
function Claimed({ at, claimed }: { at: Date; claimed: Date | undefined }) {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  if (!claimed || Math.abs(claimed.getTime() - at.getTime()) < 5 * 60_000) return null;
  return <em title={t("rooms.shadowClaimedTip")}>· {t("rooms.shadowClaimed", { when: listTime(claimed, now) })}</em>;
}

export function RoomTimeline({ room, msgs, handOn, resend, remove }: { room: Room; msgs: RoomMessage[]; handOn?: (to: string, m: RoomMessage) => void; resend?: (m: RoomMessage) => void; remove?: (m: RoomMessage) => void }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const nameOf = (key: string) => room.members.find((x) => x.botKey === key)?.name ?? key;
  const byId = useMemo(() => new Map(msgs.map((x) => [x.messageId, x])), [msgs]);
  const end = useRef<HTMLDivElement>(null);
  const col = useRef<HTMLDivElement>(null);
  useArrivals(col, msgs.map((m) => m.messageId));
  // The room's own scroller (the timeline is laid in it): at the end it follows what comes in; read above, it stays,
  // and the way back counts the members' messages that came (工单 #241). One the owner sends goes back down with it.
  const scroller = useRef<HTMLElement | null>(null);
  const rows = useMemo(() => msgs.map((m): FollowRow => ({ key: m.messageId, kind: m.system ? "sys" : !room.shadow && m.from === "owner" ? "mine" : "msg" })), [msgs, room.shadow]);
  const follow = useFollowEnd(scroller, rows, (r) => r.kind === "msg");
  useLayoutEffect(() => {
    scroller.current = end.current?.closest<HTMLElement>(".bot-stream") ?? null;
  }, []);
  // Another room opens at its end.
  useLayoutEffect(() => {
    follow.atEnd.current = true;
  }, [room.roomId]); // eslint-disable-line react-hooks/exhaustive-deps
  const lastKey = useRef("");
  useLayoutEffect(() => {
    const last = rows.at(-1);
    const fresh = !!last && last.key !== lastKey.current && lastKey.current !== "";
    lastKey.current = last?.key ?? "";
    if (fresh && last.kind === "mine" && !follow.atEnd.current) follow.toEnd();
    else follow.stick();
  }, [rows]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    const el = scroller.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => follow.stick());
    ro.observe(el);
    // The timeline itself: a message can grow after it came (fonts, formulas, diagrams).
    if (end.current?.parentElement) ro.observe(end.current.parentElement);
    return () => ro.disconnect();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  let prevAt: Date | undefined;
  return (
    <div className="chat-col" ref={col}>
      {msgs.map((m) => {
        const atDate = dateOf(m.at);
        if (m.system) return <div key={m.messageId} data-msg={m.messageId} className="room-sys" role="note">{m.text}</div>;
        const previous = prevAt;
        if (atDate) prevAt = atDate;
        if (m.final) {
          return (
            <Fragment key={m.messageId}>
              <TimeLine at={atDate} previous={previous} />
              <FinalCard m={m} room={room} />
            </Fragment>
          );
        }
        const mine = !room.shadow && m.from === "owner";
        const failed = mine && m.deliveries.length > 0 && m.deliveries.every((d) => d.state === RoomDeliveryState.FAILED || d.state === RoomDeliveryState.REFUSED);
        const member = room.members.find((x) => x.botKey === m.from);
        const session = member?.sessionId ? st.sessions.find((s) => s.sessionId === member.sessionId) : undefined;
        const replyTarget = m.inReplyTo ? byId.get(m.inReplyTo) : undefined;
        // 轻聊 on both sides of a light exchange — the owner's message and the answer to it — not on some only (工单 #140 P27).
        const light = m.lightChat || (!!m.inReplyTo && !!byId.get(m.inReplyTo)?.lightChat);
        // One of the owner's that reached nobody it was for is marked failed above, and sent again in its place from here
        // (工单 #139 P02, #233); one that reached nobody can be taken back too, never left hanging (工单 #233).
        const resendable = mine && !!resend && m.deliveries.some((d) => d.state === RoomDeliveryState.FAILED);
        const removable = failed && !!remove;
        return (
          <Fragment key={m.messageId}>
            <TimeLine at={atDate} previous={previous} />
            <div data-msg={m.messageId} className={`chat-msg ${mine ? "mine" : ""} ${failed ? "failed" : ""} ${room.shadow ? "shadow" : ""} ${m.late ? "late" : ""}`}>
              {!mine && (
                <div className="chat-meta">
                  <span className="chat-who">
                    {room.shadow && m.toName ? `${m.fromName} → ${m.toName}` : m.fromName}
                    {room.shadow && atDate && <em>· {agoText(atDate, now)}</em>}
                    {room.shadow && atDate && <Claimed at={atDate} claimed={dateOf(m.claimedAt)} />}
                    {m.late && <em>{t("rooms.late")}</em>}
                    {m.hook && <span className="room-ro-tag" title={t("rooms.hookTip")}>{t(m.hook.test ? "rooms.hookTest" : "rooms.hookTag")}</span>}
                    {light && <span className="room-ro-tag">{t("rooms.light")}</span>}
                    {m.hiddenBlind && <span className="room-ro-tag">{t("rooms.blindWithheld")}</span>}
                    {m.blindSummary && <span className="room-ro-tag">{t("rooms.blindSummary")}</span>}
                  </span>
                  {!room.shadow && atDate && <span className="chat-time">{listTime(atDate, now)}</span>}
                </div>
              )}
              {mine && (m.mentions.length > 0 || light || atDate) && (
                <div className="chat-meta">
                  {(m.mentions.length > 0 || light) && (
                    <span className="chat-who">
                      {light && <span className="room-ro-tag">{t("rooms.light")}</span>}
                      {m.mentions.map((k) => "@" + nameOf(k)).join(" ")}
                    </span>
                  )}
                  {atDate && <span className="chat-time">{listTime(atDate, now)}</span>}
                </div>
              )}
              <div className="chat-bubble">
                {room.shadow && m.subject && <div className="shadow-subj">{m.subject}</div>}
                {room.shadow && m.inReplyTo && (
                  <div className="shadow-reply">
                    {t("rooms.shadowReplyTo")} {replyTarget ? `${replyTarget.fromName}：${replyTarget.text.slice(0, 48)}` : m.inReplyTo}
                  </div>
                )}
                <Markdown text={m.text} />
              </div>
              {mine && m.deliveries.map((d) => <DeliveryLine key={d.botKey} d={d} name={nameOf(d.botKey)} />)}
              {resendable && (
                <button className="link chat-state" onClick={() => resend!(m)}>
                  <Icon name="retry" className="sm" />
                  {t("rooms.resend")}
                </button>
              )}
              {removable && (
                <button className="link chat-state" onClick={() => remove!(m)}>
                  <Icon name="trash" className="sm" />
                  {t("rooms.deleteMsg")}
                </button>
              )}
              {!mine && m.deliveries.length > 0 && <span className="chat-state">{t("rooms.handedOn", { names: m.deliveries.map((d) => nameOf(d.botKey)).join("、") })}</span>}
              {!mine && session && (
                <button className="link chat-state" onClick={() => st.select(session.sessionId)}>
                  {t("rooms.itsSession")}{displayTitle(session)} · <StateText s={session} />
                </button>
              )}
              {m.asks.map((k) => (
                <span key={k} className="room-ask">
                  {t("rooms.asks", { from: m.fromName, to: nameOf(k) })}
                  {handOn && <button className="btn sm" onClick={() => handOn(k, m)}>{t("rooms.handOn", { to: nameOf(k) })}</button>}
                </span>
              ))}
            </div>
          </Fragment>
        );
      })}
      <div ref={end} />
      <ToBottomStick follow={follow} />
    </div>
  );
}

type PanelAt = { anchor: HTMLElement; right?: boolean };

/**
 * A panel under a button of the room's head: it grows out of the button, over the page. Esc, a press outside or the
 * button again closes it, and the focus goes back to the button. A menu opened in it (a picker's) is part of it.
 */
function HeadPanel({ label, at, leaving, onClose, children }: { label: string; at: PanelAt; leaving: boolean; onClose: () => void; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: -9999, top: 0 });
  useFocusTrap(box, !leaving);
  useLayoutEffect(() => {
    const r = at.anchor.getBoundingClientRect();
    const w = box.current!.offsetWidth;
    setPos({ left: Math.max(8, Math.min(at.right ? r.right - w : r.left, innerWidth - 8 - w)), top: r.bottom + 4 });
  }, [at]);
  useEffect(() => {
    if (leaving) return;
    const outside = (e: MouseEvent) => {
      const el = e.target as Element;
      if (!box.current?.contains(el) && !at.anchor.contains(el) && !el.closest("[role=menu]")) onClose();
    };
    document.addEventListener("mousedown", outside);
    window.addEventListener("resize", onClose);
    return () => {
      document.removeEventListener("mousedown", outside);
      window.removeEventListener("resize", onClose);
    };
  }, [at, leaving, onClose]);
  return createPortal(
    <div
      ref={box}
      className={`vmenu room-panel ${leaving ? "leaving" : ""}`}
      style={{ ...pos, transformOrigin: at.right ? "top right" : "top left" }}
      role="dialog"
      aria-label={label}
      tabIndex={-1}
      inert={leaving}
      onKeyDown={(e) => e.key === "Escape" && (e.preventDefault(), e.stopPropagation(), onClose())}
    >
      {children}
    </div>,
    document.body,
  );
}

const WAYS = [
  { mode: RoomMode.MANUAL, name: "rooms.manual", does: "rooms.does.manual", more: "rooms.manualNote" },
  { mode: RoomMode.DESIGNATED, name: "rooms.designated", does: "rooms.does.designated", more: "rooms.designatedNote" },
  { mode: RoomMode.PARALLEL, name: "rooms.parallel", does: "rooms.does.parallel", more: "rooms.parallelNote" },
  { mode: RoomMode.ROUNDTABLE, name: "rooms.table", does: "rooms.does.table", more: "rooms.tableNote" },
  { mode: RoomMode.INDEPENDENT, name: "rooms.independent", does: "rooms.does.independent", more: "rooms.independentNote" },
  { mode: RoomMode.LIGHT, name: "rooms.light", does: "rooms.does.light", more: "rooms.lightHint" },
] as const;

/** The ways a room can run, each with what it does; ↑ ↓ move, Return or Space picks (each pick is saved to the room). */
function RoomWays({ mode, pick }: { mode: RoomMode; pick: (m: RoomMode) => void }) {
  const { t } = useTranslation("common");
  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const all = [...e.currentTarget.querySelectorAll<HTMLElement>("[role=radio]")];
    const i = all.indexOf(document.activeElement as HTMLElement);
    const go = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: all.length - 1 }[e.key];
    if (go === undefined) return;
    e.preventDefault();
    all[(go + all.length) % all.length].focus();
  };
  return (
    <div role="radiogroup" aria-label={t("rooms.mode")} onKeyDown={onKeyDown}>
      {WAYS.map((w) => (
        <button key={w.mode} type="button" className="room-way" role="radio" autoFocus={w.mode === mode} aria-checked={w.mode === mode} tabIndex={w.mode === mode ? 0 : -1} title={t(w.more)} onClick={() => pick(w.mode)}>
          <span>
            <b>{t(w.name)}</b>
            <small>{t(w.does)}</small>
          </span>
          {w.mode === mode && <Icon name="check" className="sm" />}
        </button>
      ))}
    </div>
  );
}

/**
 * The room's box. Whom it names is asked for with "@", typed or pressed: the members not named yet in a list over the
 * box, the keys staying in the words (↑ ↓ choose, Return takes, Esc shuts it). One taken is a chip, pressed to take it back.
 */
function RoomBox({ members, mentions, setMentions, value, onChange, ...box }: {
  members: Room["members"];
  mentions: string[];
  setMentions: (keys: string[]) => void;
} & Pick<Parameters<typeof Composer>[0], "value" | "onChange" | "onSend" | "placeholder" | "state" | "disabled" | "why">) {
  const { t } = useTranslation("common");
  const root = useRef<HTMLDivElement>(null);
  const [asked, setAsked] = useState(false); // the @ button's: the list without an @ in the words
  const [shut, setShut] = useState(""); // Esc: for the words as they stood
  const [at, setAt] = useState(0);
  const query = atQuery(value);
  const typed = query !== undefined && shut !== value;
  const inWords = mentions.length > 0 ? [] : namedIn(value, members);
  const left = members.filter((m) => !mentions.includes(m.botKey) && !inWords.includes(m.botKey));
  const list = asked ? left : typed ? left.filter((m) => m.name.toLowerCase().startsWith(query.toLowerCase())) : [];
  const open = useLeaving(list.map((m) => m.botKey).join("\n") || null); // by its words: the same list is the same
  const chosen = Math.min(at, list.length - 1);
  useEffect(() => setAt(0), [query, asked]);
  const words = () => root.current?.querySelector("textarea")?.focus();
  const take = (key: string) => {
    setMentions([...mentions, ...inWords, key]);
    if (!asked && query !== undefined) onChange(value.slice(0, value.length - query.length - 1));
    setAsked(false);
    words();
  };
  const onKey = (e: ReactKeyboardEvent) => {
    if (list.length === 0 || !(e.target instanceof HTMLTextAreaElement) || e.nativeEvent.isComposing) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") setAt((chosen + (e.key === "ArrowDown" ? 1 : list.length - 1)) % list.length);
    else if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") take(list[chosen].botKey);
    else if (e.key === "Escape") (setAsked(false), setShut(value));
    else return;
    e.preventDefault();
    e.stopPropagation();
  };
  return (
    <div ref={root} className="room-compose" onKeyDownCapture={onKey} onBlur={(e) => !e.currentTarget.contains(e.relatedTarget) && (setAsked(false), typed && setShut(value))}>
      {open.shown && (
        <div className={`vmenu room-at ${open.leaving ? "leaving" : ""}`} role="listbox" aria-label={t("rooms.mention")} inert={open.leaving}>
          {members.filter((m) => open.shown!.split("\n").includes(m.botKey)).map((m, i) => (
            <button key={m.botKey} type="button" role="option" tabIndex={-1} aria-selected={i === chosen} className={`mi ${i === chosen ? "on" : ""}`} onMouseDown={(e) => e.preventDefault()} onClick={() => take(m.botKey)}>
              @{m.name}
            </button>
          ))}
        </div>
      )}
      <Composer
        {...box}
        value={value}
        onChange={(v) => {
          // A whole name written and a space after it is that one, taken.
          if (typed && !asked && list.length === 1 && v === `${value} ` && list[0].name.toLowerCase() === query.toLowerCase()) return take(list[0].botKey);
          setAsked(false);
          onChange(v);
        }}
        ariaLabel={t("rooms.placeholder")}
        chips={
          <button type="button" className="composer-round room-at-btn" aria-label={t("rooms.mention")} title={t("rooms.mention")} aria-expanded={list.length > 0} disabled={box.disabled || left.length === 0}
            onMouseDown={(e) => e.preventDefault()} onClick={() => (setAsked(list.length === 0), setShut(value), words())}>
            @
          </button>
        }
        mentions={mentions.length > 0 && (
          <div className="room-mentions" role="group" aria-label={t("rooms.mention")}>
            {members.filter((m) => mentions.includes(m.botKey)).map((m) => (
              <button type="button" key={m.botKey} className="chip on" aria-pressed title={t("rooms.unmention", { name: m.name })} onClick={() => (setMentions(mentions.filter((k) => k !== m.botKey)), words())}>
                @{m.name}
                <Icon name="x" />
              </button>
            ))}
          </div>
        )}
      />
    </div>
  );
}

/** A room's page (selection "room"). */
export function RoomPage({ machineId, roomId }: { machineId: string; roomId: string }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const bots = allBots(useRoster());
  const [room, setRoom] = useState<Room>();
  const [msgs, setMsgs] = useState<RoomMessage[]>([]);
  // A shadow conversation's: the owner's machines that keep a copy and did not answer (工单 #164).
  const [unreached, setUnreached] = useState<string[]>([]);
  const [error, setError] = useState("");
  // Kept per room while you look elsewhere (工单 #291 #7).
  const [text, setText, settleText] = useComposerDraft(`room:${roomId}`);
  const [mentions, setMentions] = useState<string[]>([]);
  const [state, setState] = useState<ComposerState>({ kind: "idle" });
  // Pause, Resume and Reveal while their request is out: pressed once, the buttons wait (工单 #291 #39).
  const [acting, setActing] = useState<"" | "pause" | "resume" | "reveal">("");
  const sendKey = useSendKey();
  const resendKeys = useRef(new Map<string, string>());
  const mutVersion = useRef(0);
  const activeTarget = useRef({ machineId, roomId });
  activeTarget.current = { machineId, roomId };
  const [renaming, setRenaming] = useState<string | null>(null);
  // The room's 更多 menu (统一稿 A): renaming, stopping its round table, and deleting it, apart in red.
  const [more, setMore] = useState<{ anchor: HTMLElement; keyboard: boolean } | null>(null);
  // The panels of the head: how the room runs, and who is in it.
  const [ways, setWays] = useState<PanelAt | null>(null);
  const waysAnim = useLeaving(ways);
  const closeWays = useCallback(() => setWays(null), []);
  const [who, setWho] = useState<PanelAt | null>(null);
  const whoAnim = useLeaving(who);
  const closeWho = useCallback(() => setWho(null), []);
  const ref = { machineId, roomId };
  // Reads overlapping on a slow link: the newest lands, an older one coming back later does not (工单 #297 #34).
  const [reads] = useState(newestRead);
  // What was read last stays shown while the host can't be read (工单 #74): the room is not gone, its host is away.
  // tick: the timer's, which asks none while a read is still out.
  const read = (tick = false) => {
    if (tick && reads.busy()) return;
    const lands = reads.begin();
    const v = mutVersion.current;
    const target = { machineId, roomId };
    return local.listRoomMessages({ machineId, roomId, limit: 300 }).then(
      (r) => {
        if (!lands() || mutVersion.current !== v || activeTarget.current.machineId !== target.machineId || activeTarget.current.roomId !== target.roomId) return;
        setRoom(r.room);
        setMsgs(r.messages);
        setUnreached(r.unreachedMachineIds);
        setError("");
      },
      (e) => {
        if (!lands() || mutVersion.current !== v || activeTarget.current.machineId !== target.machineId || activeTarget.current.roomId !== target.roomId) return;
        setError(errorText(e));
      },
    );
  };
  useEffect(() => {
    mutVersion.current++;
    resendKeys.current.clear();
    read();
    const every = setInterval(() => read(true), 3000);
    return () => {
      mutVersion.current++;
      clearInterval(every);
    };
  }, [machineId, roomId]);
  // Read up to the newest: what the roster counts as not read goes.
  const last = msgs[msgs.length - 1]?.messageId;
  useEffect(() => {
    if (last && room && room.seenMessageId !== last) local.markRoomSeen(ref).catch(() => {});
  }, [last]);
  // Tells the app's notifications this room is in front (工单 #69: no notification for what is read here).
  useEffect(() => {
    window.aide?.roomOpen?.(roomId);
    return () => window.aide?.roomOpen?.("");
  }, [roomId]);
  const host = st.machines.find((m) => m.machineId === machineId);
  const isShadow = room?.shadow === true || roomId.startsWith("room_shadow_");
  const shadowReplicas = isShadow ? st.machines.filter((m) => (m.status?.rooms ?? []).some((r) => r.roomId === roomId)) : [];
  const away = isShadow
    ? (shadowReplicas.length > 0 ? shadowReplicas.every((m) => !m.online && !m.local) : st.machines.length > 0 && st.machines.every((m) => !m.online && !m.local))
    : !!host && !host.online && !host.local;
  const post = usePostWaiting(away || error ? [machineId] : []);
  const waiting = waitingReplies(st, roomId, post);
  const awayBanner = (away || (error && waiting.count > 0)) && (
    <div className="room-away" role="status">
      <Icon name="wifi" className="sm" />
      <span>
        {t("rooms.hostAway", { machine: host?.machineName ?? "" })}
        {waiting.count > 0 && <> {t("rooms.waitingReplies", { count: waiting.count, since: waiting.since ? agoText(waiting.since, now) : "" })}</>}
      </span>
    </div>
  );
  const allRooms = useRooms();
  const [newTopic, setNewTopic] = useState("");
  const [creatingTopic, setCreatingTopic] = useState(false);
  const [addingTopic, setAddingTopic] = useState(false);
  const rootId = room?.parentRoomId || room?.roomId || roomId;
  const topics = useMemo(
    () => allRooms.filter((r) => !r.shadow && (r.roomId === rootId || r.parentRoomId === rootId)),
    [allRooms, rootId],
  );
  if (!room)
    return (
      <div className="bot-page">
        {awayBanner}
        <div className="bot-empty" role={error ? "alert" : undefined}>{error || t("rooms.loading")}</div>
      </div>
    );
  const shadow = !!room.shadow;
  const table = room.mode === RoomMode.ROUNDTABLE;
  const light = room.mode === RoomMode.LIGHT;
  const designated = room.mode === RoomMode.DESIGNATED;
  const parallel = room.mode === RoomMode.PARALLEL;
  const independent = room.mode === RoomMode.INDEPENDENT;
  const update = (patch: { name?: string; mode?: RoomMode; maxRounds?: number; defaultSpeaker?: string; speakerOrder?: string[]; setSpeakerOrder?: boolean }) => {
    mutVersion.current++;
    return local.updateRoom({ machineId, room: { roomId, ...patch } }).then(setRoom, (e) => setState({ kind: "error", text: errorText(e) }));
  };
  const createTopic = async (e: FormEvent) => {
    e.preventDefault();
    const title = newTopic.trim();
    if (!title || creatingTopic) return;
    setCreatingTopic(true);
    try {
      const rootRoom = topics.find((r) => r.roomId === rootId) ?? room;
      const created = await local.createRoom({
        name: `${rootRoom.name} · ${title}`,
        mode: room.mode,
        maxRounds: room.maxRounds,
        defaultSpeaker: room.defaultSpeaker,
        speakerOrder: room.speakerOrder,
        parentRoomId: rootId,
        topicTitle: title,
        hostMachineId: room.hostMachineId,
        members: room.members.map((m) => ({ botKey: m.botKey, projectId: m.projectId, name: m.name, savedAgentId: m.savedAgentId })),
      });
      setNewTopic("");
      setAddingTopic(false);
      st.set({ selection: { kind: "room", machineId: created.hostMachineId, roomId: created.roomId } });
    } catch (err) {
      setState({ kind: "error", text: errorText(err) });
    } finally {
      setCreatingTopic(false);
    }
  };
  const order = room.speakerOrder.length > 0 ? room.speakerOrder : room.members.map((m) => m.botKey);
  const rotateSpeakerOrder = () => {
    if (order.length < 2) return;
    const rotated = [...order.slice(1), order[0]];
    void update({ speakerOrder: rotated, setSpeakerOrder: true });
  };
  // Whom it names: the chips, or while there is none, those its words name (the host reads only what is told it).
  const called = mentions.length > 0 ? mentions : namedIn(text, room.members);
  const send = async (override?: { text: string; mentions: string[] }, overrideKey?: string) => {
    const body = override?.text ?? text;
    if (shadow || !body.trim() || state.kind === "sending") return;
    setState({ kind: "sending" });
    const named = override?.mentions ?? called;
    const idem = override ? (overrideKey ?? crypto.randomUUID()) : sendKey.of(body, named);
    mutVersion.current++;
    try {
      const m = await local.postRoomMessage({ machineId, roomId, text: body, mentions: named, idempotencyKey: idem, lightChat: light });
      mutVersion.current++;
      setMsgs((x) => [...x.filter((y) => y.messageId !== m.messageId), m]);
      // Only what went: words and names added while it went stay (工单 #297 #15).
      if (!override) (settleText(`room:${roomId}`, body), setMentions((cur) => cur.filter((x) => !named.includes(x))), sendKey.taken());
      setState({ kind: "idle" });
      read();
    } catch (err) {
      setState({ kind: "error", text: errorText(err), retry: () => void send(override, idem) });
    }
  };
  // Sent again in its place (工单 #233): the same message comes back at the end, delivered or failed anew in words.
  const resendMsg = async (m: RoomMessage) => {
    if (state.kind === "sending") return;
    setState({ kind: "sending" });
    let rk = resendKeys.current.get(m.messageId);
    if (!rk) {
      rk = crypto.randomUUID();
      resendKeys.current.set(m.messageId, rk);
    }
    mutVersion.current++;
    try {
      const again = await local.postRoomMessage({ machineId, roomId, text: m.text, mentions: m.mentions, idempotencyKey: rk, lightChat: m.lightChat, resendOf: m.messageId });
      resendKeys.current.delete(m.messageId);
      mutVersion.current++;
      setMsgs((x) => [...x.filter((y) => y.messageId !== again.messageId), again]);
      setState({ kind: "idle" });
      read();
    } catch (err) {
      setState({ kind: "error", text: errorText(err), retry: () => void resendMsg(m) });
    }
  };
  // Taken back, once confirmed (工单 #233): only one that reached nobody.
  const removeMsg = (m: RoomMessage) =>
    st.set({
      sheet: {
        kind: "confirm",
        title: t("rooms.deleteMsgTitle"),
        message: t("rooms.deleteMsgMessage"),
        button: t("rooms.deleteMsg"),
        run: () => {
          mutVersion.current++;
          return local.deleteRoomMessage({ machineId, roomId, messageId: m.messageId }).then(() => {
            mutVersion.current++;
            setMsgs((x) => x.filter((y) => y.messageId !== m.messageId));
          });
        },
      },
    });
  const firstSpeaker = room.speakerOrder[0] || room.members[0]?.botKey;
  const woken =
    called.length > 0
      ? called
      : parallel || independent || light
        ? room.members.map((m) => m.botKey)
        : designated && (room.defaultSpeaker || room.members[0]?.botKey)
          ? [room.defaultSpeaker || room.members[0].botKey]
          : table && firstSpeaker
            ? [firstSpeaker]
            : [];
  const names = (keys: string[]) => keys.map((k) => room.members.find((x) => x.botKey === k)?.name ?? k).join("、");
  const finishRename = (keep: boolean) => {
    const n = renaming?.trim();
    setRenaming(null);
    if (keep && n && n !== room.name) void update({ name: n });
  };
  const act = (kind: "pause" | "resume" | "reveal", call: () => Promise<Room>) => {
    if (acting) return;
    setActing(kind);
    call()
      .then((r) => (setRoom(r), read()), (e) => setState({ kind: "error", text: errorText(e) }))
      .finally(() => setActing(""));
  };
  // Stopping ends the run for every member: it asks first (工单 #291 #13, as Android #26).
  const stopRoom = () =>
    st.set({
      sheet: {
        kind: "confirm",
        title: t("rooms.stopTitle", { name: room.name }),
        message: t("rooms.stopMessage"),
        button: t("rooms.stop"),
        run: () => local.stopRoom(ref).then((r) => (setRoom(r), read())),
      },
    });
  const way = room.mode === RoomMode.UNSPECIFIED ? RoomMode.MANUAL : room.mode;
  const speaker = room.defaultSpeaker || room.members[0]?.botKey || "";
  const wayText = [t(WAYS.find((w) => w.mode === way)!.name), table ? t("rooms.roundsN", { count: room.maxRounds }) : designated && speaker ? names([speaker]) : ""].filter(Boolean).join(" · ");
  const pickWay = (mode: RoomMode) => {
    if (mode !== way) void update(mode === RoomMode.DESIGNATED ? { mode, defaultSpeaker: speaker } : { mode });
    if (mode !== RoomMode.ROUNDTABLE && mode !== RoomMode.DESIGNATED) closeWays(); // these two have more to choose
  };
  const seats = room.members.map((m) => {
    const b = bots.find((x) => x.key === m.botKey);
    const mach = m.machineId ? st.machines.find((x) => x.machineId === m.machineId) : undefined;
    return { m, b, offline: (mach && !mach.online && !mach.local) || (b ? b.state.usable === "no" : false) };
  });
  const roomMenu: MenuEntry[] = [
    { id: "newChat", label: t("rooms.newChat"), icon: "plus", run: () => st.set({ sheet: { kind: "newRoom" } }) },
    { id: "newTopic", label: t("rooms.newTopic"), icon: "bubble", run: () => setAddingTopic(true) },
    { id: "rename", label: t("rooms.renameMenu"), icon: "edit", run: () => setRenaming(room.name) },
    ...(table && room.run === RoomRun.RUNNING ? [{ id: "stop", label: t("rooms.stopTable"), icon: "stop", run: () => void stopRoom() }] : []),
    { id: "hooks", label: t("rooms.hooks"), icon: "link", run: () => st.set({ sheet: { kind: "hooks", machineId, roomId, name: room.name } }) },
    {
      id: "delete",
      label: t("rooms.delete"),
      icon: "trash",
      danger: true,
      sep: true,
      run: () => st.set({ sheet: { kind: "deleteRoom", machineId, roomId, name: room.name, members: room.members.filter((m) => m.sessionId).map((m) => ({ name: m.name, sessionId: m.sessionId })) } }),
    },
  ];
  return (
    <div className="bot-page room-page" role="region" aria-label={room.name}>
      <header className="bot-head drag">
        <div className="bot-head-t">
          <div className="bot-head-l1">
            {!shadow && renaming !== null ? (
              <input
                className="field room-rename"
                autoFocus
                aria-label={t("rooms.rename")}
                value={renaming}
                maxLength={64}
                onChange={(e) => setRenaming(e.target.value)}
                onKeyDown={(e) => (e.key === "Enter" && !e.nativeEvent.isComposing ? finishRename(true) : e.key === "Escape" && finishRename(false))}
                onBlur={() => finishRename(true)}
              />
            ) : (
              <>
                <h1>{room.name}</h1>
              </>
            )}
            {shadow ? <span className="bot-pill">{t("rooms.shadowTitle")}</span>
              : room.run !== RoomRun.UNSPECIFIED && <span className="bot-pill room-run" role="status" data-usable={room.run === RoomRun.RUNNING ? "yes" : ""}>{roomLine(t, room)}</span>}
            <button type="button" className={`room-members ${who ? "on" : ""}`} title={t("rooms.members")} aria-haspopup="dialog" aria-expanded={!!who} onClick={(e) => setWho(who ? null : { anchor: e.currentTarget })}>
              {seats.map(({ m, offline }, i) => (
                <span key={m.botKey} className="room-member">
                  {i > 0 && <i aria-hidden="true">·</i>}
                  {m.name}
                  {offline && <span className="room-ro-tag warn" data-testid="room-member-offline">{t("rooms.memberOffline")}</span>}
                </span>
              ))}
            </button>
            {whoAnim.shown && (
              <HeadPanel label={t("rooms.members")} at={whoAnim.shown} leaving={whoAnim.leaving} onClose={closeWho}>
                <div role="list" aria-label={t("rooms.members")}>
                  {seats.map(({ m, b, offline }) => {
                    const words = (
                      <>
                        {b ? <BotFace b={b} size={24} /> : <span className="bav" style={{ width: 24, height: 24 }}><span className="bav-in" style={{ background: "var(--color-presence-off)" }} /></span>}
                        <span>
                          <b>{m.name}</b>
                          <small data-usable={b && !offline ? b.state.usable : undefined}>{[offline ? t("rooms.memberOffline") : b?.state.line.includes(b.state.word) ? "" : b?.state.word, b?.state.line].filter(Boolean).join(" · ")}</small>
                        </span>
                      </>
                    );
                    return (
                      <div key={m.botKey} role="listitem">
                        {b ? <button type="button" className="room-seat" onClick={() => (closeWho(), st.set({ selection: { kind: "bot", key: b.key } }))}>{words}</button> : <div className="room-seat">{words}</div>}
                      </div>
                    );
                  })}
                </div>
              </HeadPanel>
            )}
          </div>
        </div>
        {!shadow && (
          <div className="room-acts">
            {/* What can be done with a run stands here while there is one. */}
            {room.run === RoomRun.RUNNING && (
              <>
                {table && (
                  <button className="btn sm room-run" disabled={acting !== ""} aria-busy={acting === "pause"} onClick={() => act("pause", () => local.pauseRoom(ref))}>{t(acting === "pause" ? "rooms.pausing" : "rooms.pause")}</button>
                )}
                <button className="btn sm room-run" disabled={acting !== ""} onClick={() => void stopRoom()}>{t("rooms.stop")}</button>
              </>
            )}
            {room.run === RoomRun.PAUSED && (
              <button className="btn sm primary room-run" disabled={acting !== ""} aria-busy={acting === "resume"} onClick={() => act("resume", () => local.resumeRoom(ref))}>{t(acting === "resume" ? "rooms.resuming" : "rooms.resume")}</button>
            )}
            {independent && (
              <button className="btn sm primary room-run" disabled={acting !== ""} aria-busy={acting === "reveal"} onClick={() => act("reveal", () => local.revealIndependentRound(ref))}>{t(acting === "reveal" ? "rooms.revealing" : "rooms.revealBlind")}</button>
            )}
            <button className="btn sm room-mode-btn" aria-label={t("rooms.modeIs", { mode: wayText })} title={t("rooms.modeIs", { mode: wayText })} aria-haspopup="dialog" aria-expanded={!!ways} onClick={(e) => setWays(ways ? null : { anchor: e.currentTarget, right: true })}>
              <span key={wayText}>{wayText}</span>
              <Icon name="chevD" className="sm" />
            </button>
            {waysAnim.shown && (
              <HeadPanel label={t("rooms.mode")} at={waysAnim.shown} leaving={waysAnim.leaving} onClose={closeWays}>
                <RoomWays mode={way} pick={pickWay} />
                {designated && room.members.length > 0 && (
                  <div className="room-way-opts">
                    <div className="room-way-opt">
                      <span>{t("rooms.defaultSpeaker")}</span>
                      <Picker size="sm" label={t("rooms.defaultSpeaker")} value={speaker} onChange={(v) => update({ defaultSpeaker: v })} options={room.members.map((m) => ({ value: m.botKey, label: m.name }))} />
                    </div>
                  </div>
                )}
                {table && (
                  <div className="room-way-opts">
                    <div className="room-way-opt">
                      <span>{t("rooms.maxRounds")}</span>
                      <Picker size="sm" label={t("rooms.maxRounds")} value={room.maxRounds} onChange={(v) => update({ maxRounds: v })} options={Array.from({ length: 20 }, (_, i) => ({ value: i + 1, label: t("rooms.roundsN", { count: i + 1 }) }))} />
                    </div>
                    {room.members.length > 1 && (
                      <div className="room-way-opt">
                        <span>{t("rooms.speakerOrder")}</span>
                        <button className="btn sm room-order" aria-label={`${t("rooms.rotateOrder")}: ${names(order)}`} title={t("rooms.rotateOrder")} onClick={rotateSpeakerOrder}><span key={order.join()}>{names(order)}</span></button>
                      </div>
                    )}
                  </div>
                )}
              </HeadPanel>
            )}
            <button
              className={`tb ${more ? "on" : ""}`}
              title={t("rooms.more")}
              aria-label={t("rooms.more")}
              aria-haspopup="menu"
              aria-expanded={!!more}
              onClick={(e) => setMore(more ? null : { anchor: e.currentTarget, keyboard: e.detail === 0 })}
            >
              <Icon name="more" />
            </button>
            {more && <PopMenu label={t("rooms.more")} items={roomMenu} anchor={more.anchor} keyboard={more.keyboard} align="right" onClose={() => setMore(null)} />}
          </div>
        )}
      </header>
      {/* Its topics once there are two; a new one (更多) is named here. */}
      {!shadow && (topics.length > 1 || addingTopic) && (
        <div className="room-topics-bar">
          {topics.length > 1 && (
            <div className="room-topics" role="tablist" aria-label={t("rooms.topics")}>
              {topics.map((tp) => {
                const active = tp.roomId === room.roomId;
                return (
                  <button
                    key={tp.roomId}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    className={`chip sm ${active ? "on" : ""}`}
                    onClick={() => st.set({ selection: { kind: "room", machineId: tp.hostMachineId, roomId: tp.roomId } })}
                  >
                    {tp.parentRoomId ? (tp.topicTitle || tp.name) : t("rooms.mainTopic")}
                  </button>
                );
              })}
            </div>
          )}
          {addingTopic && (
            <form className="room-topic-new" onSubmit={createTopic} onKeyDown={(e) => e.key === "Escape" && (setAddingTopic(false), setNewTopic(""))}>
              <input className="field" autoFocus value={newTopic} onChange={(e) => setNewTopic(e.target.value)} aria-label={t("rooms.newTopic")} placeholder={t("rooms.topicPlaceholder")} />
              <button type="submit" className="btn sm primary" disabled={!newTopic.trim() || creatingTopic}>{t("rooms.createTopic")}</button>
              <button type="button" className="btn sm" onClick={() => (setAddingTopic(false), setNewTopic(""))}>{t("rooms.cancel")}</button>
            </form>
          )}
        </div>
      )}
      {awayBanner}
      <main className="bot-main bot-chat">
        <div className="bot-stream chat-log" role="log" aria-label={t("rooms.timeline")}>
          {msgs.length === 0 && <div className="bot-empty">{t(shadow ? "rooms.shadowEmpty" : table ? "rooms.emptyTable" : light ? "rooms.emptyLight" : independent ? "rooms.emptyIndependent" : parallel ? "rooms.emptyParallel" : designated ? "rooms.emptyDesignated" : "rooms.emptyManual")}</div>}
          <RoomTimeline
            room={room}
            msgs={msgs}
            handOn={shadow ? undefined : (to, m) => void send({ text: t("rooms.handOnText", { from: m.fromName, text: m.text }), mentions: [to] })}
            resend={shadow ? undefined : (m) => void resendMsg(m)}
            remove={shadow ? undefined : removeMsg}
          />
          {/* Replies that wait for the host to come back (工单 #74): in the timeline, where they will come in. */}
          {waiting.count > 0 && <div className="room-sys" role="note">{t("rooms.waitingInline", { count: waiting.count })}</div>}
        </div>
        {shadow ? (
          <div className="shadow-ro-foot" role="note">
            {unreached.length > 0 && <div className="shadow-partial">{t("rooms.shadowPartial", { names: unreached.map((id) => machineName(st, id)).join(t("rooms.namesSep")) })}</div>}
            {t("rooms.shadowReadOnly")}
          </div>
        ) : (
          <RoomBox
            members={room.members}
            mentions={mentions}
            setMentions={setMentions}
            value={text}
            onChange={(v) => (setText(v), state.kind === "error" && setState({ kind: "idle" }))}
            onSend={() => void send()}
            placeholder={woken.length ? t("rooms.placeholderWakes", { names: names(woken) }) : t("rooms.placeholderAt")}
            state={state}
            disabled={away}
            why={woken.length ? undefined : { text: t("rooms.wakesNone"), tone: "quiet" }}
          />
        )}
      </main>
    </div>
  );
}
