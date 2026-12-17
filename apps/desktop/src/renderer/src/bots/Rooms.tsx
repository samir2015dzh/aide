import { Fragment, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { useCloseSheet, useSheetDirty } from "../sheets/close";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { agoText, allBots, dateOf, displayTitle, listTime, projectTitle, type Bot } from "@aide/core";
import { RoomDeliveryState, RoomMode, RoomRun, type Room, type RoomDelivery, type RoomMemberCheck, type RoomMessage } from "@aide/proto/machine";
import { projectsFor } from "../AgentList";
import { local } from "../api";
import { forgetNotes } from "../diffNotes";
import { forgetDraft } from "../session/drafts";
import { PopMenu, StateText, WhyOff, type MenuEntry } from "../components";
import { Icon } from "../icons";
import { TimeLine } from "../session/Chat";
import { ToBottomStick, useFollowEnd } from "../session/FollowEnd";
import type { FollowRow } from "../session/followEndLogic";
import { Markdown } from "../session/Markdown";
import { Check, Picker, Segmented } from "../Picker";
import { reachProblem, unreachableKey } from "../roomReach";
import { newestRead } from "../reads";
import { errorText, useNow, useStore, type Store } from "../store";
import { machineName } from "../Sidebar";
import { BotFace, deliveryWords, useRoster } from "./Bots";
import { Composer, useComposerDraft, type ComposerState } from "./Composer";

// Rooms (ROOMS-DESIGN-2026-11-22, G2-b/c): the owner and several bots, kept on a machine of the owner's (the host).
// In the roster beside the bots, each with its last line and what the owner has not read; a room's page has its
// members, how it is run (manual: only those the owner names are woken; round table: bots hand on to each other by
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
      <div className="grp-h-row">
        <button className={`grp-h ${open ? "" : "shut"}`} aria-expanded={open} onClick={() => st.set({ collapsed: open ? [...st.collapsed, key] : st.collapsed.filter((c) => c !== key) })}>
          {t("rooms.title")}
          <Icon name="caret" className="sm" />
          {!open && unread > 0 && <span className="cnt-w">{unread}</span>}
        </button>
        <button className="tb" title={t("rooms.new")} aria-label={t("rooms.new")} onClick={() => st.set({ sheet: { kind: "newRoom" } })}>
          <Icon name="plus" className="sm" />
        </button>
      </div>
      {open && rooms.length === 0 && <div className="side-none">{t("rooms.none")}</div>}
      {open && rooms.map((r) => (
        <button key={r.roomId} className={`bot-row ${sel === r.roomId ? "sel" : ""}`} aria-current={sel === r.roomId || undefined} onClick={() => st.set({ selection: { kind: "room", machineId: r.hostMachineId, roomId: r.roomId } })}>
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
    <div className="chat-col">
      {msgs.map((m) => {
        const atDate = dateOf(m.at);
        if (m.system) return <div key={m.messageId} className="room-sys" role="note">{m.text}</div>;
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
            <div className={`chat-msg ${mine ? "mine" : ""} ${failed ? "failed" : ""} ${room.shadow ? "shadow" : ""} ${m.late ? "late" : ""}`}>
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
  const [key, setKey] = useState(() => crypto.randomUUID());
  const resendKeys = useRef(new Map<string, string>());
  const mutVersion = useRef(0);
  const activeTarget = useRef({ machineId, roomId });
  activeTarget.current = { machineId, roomId };
  const [renaming, setRenaming] = useState<string | null>(null);
  // The room's 更多 menu (统一稿 A): renaming, stopping its round table, and deleting it, apart in red.
  const [more, setMore] = useState<{ anchor: HTMLElement; keyboard: boolean } | null>(null);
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
  const rotateSpeakerOrder = () => {
    const cur = room.speakerOrder.length > 0 ? room.speakerOrder : room.members.map((m) => m.botKey);
    if (cur.length < 2) return;
    const rotated = [...cur.slice(1), cur[0]];
    void update({ speakerOrder: rotated, setSpeakerOrder: true });
  };
  const send = async (override?: { text: string; mentions: string[] }, overrideKey?: string) => {
    const body = override?.text ?? text;
    if (shadow || !body.trim() || state.kind === "sending") return;
    setState({ kind: "sending" });
    const idem = override ? (overrideKey ?? crypto.randomUUID()) : key;
    const named = override?.mentions ?? mentions;
    mutVersion.current++;
    try {
      const m = await local.postRoomMessage({ machineId, roomId, text: body, mentions: named, idempotencyKey: idem, lightChat: light });
      mutVersion.current++;
      setMsgs((x) => [...x.filter((y) => y.messageId !== m.messageId), m]);
      // Only what went: words and names added while it went stay (工单 #297 #15).
      if (!override) (settleText(`room:${roomId}`, body), setMentions((cur) => cur.filter((x) => !named.includes(x))), setKey(crypto.randomUUID()));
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
    mentions.length > 0
      ? mentions
      : parallel || independent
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
  const roomMenu: MenuEntry[] = [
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
            <span className="bot-pill" data-usable={room.run === RoomRun.RUNNING ? "yes" : ""}>
              {shadow ? t("rooms.shadowTitle") : roomLine(t, room)}
            </span>
          </div>
          <div className="room-members" role="list" aria-label={t("rooms.members")}>
            {room.members.map((m) => {
              const b = bots.find((x) => x.key === m.botKey);
              const mach = m.machineId ? st.machines.find((x) => x.machineId === m.machineId) : undefined;
              const offline = (mach && !mach.online && !mach.local) || (b ? b.state.usable === "no" : false);
              return (
                <span key={m.botKey} className={`room-member ${offline ? "offline" : ""}`} role="listitem" title={b?.state.line}>
                  {b ? <BotFace b={b} size={20} /> : <span className="bav" style={{ width: 20, height: 20 }}><span className="bav-in" style={{ background: "var(--color-presence-off)" }} /></span>}
                  {m.name}
                  {offline ? (
                    <span className="room-ro-tag warn" data-testid="room-member-offline">{t("rooms.memberOffline")}</span>
                  ) : (
                    b && <em data-usable={b.state.usable}>{b.state.word}</em>
                  )}
                </span>
              );
            })}
          </div>
        </div>
        {!shadow && (
          <div className="room-acts">
            <button className="btn sm" onClick={() => st.set({ sheet: { kind: "newRoom" } })}>
              <Icon name="plus" className="sm" />
              {t("rooms.newChat")}
            </button>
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
        {/* Second row (工单 #270 §4): how the room runs, and that way's own options. */}
        {!shadow && (
          <div className="room-ctl">
            <Segmented
              label={t("rooms.mode")}
              value={room.mode === RoomMode.UNSPECIFIED ? RoomMode.MANUAL : room.mode}
              onChange={(mode) => update(mode === RoomMode.DESIGNATED ? { mode, defaultSpeaker: room.defaultSpeaker || room.members[0]?.botKey || "" } : { mode })}
              options={[
                { value: RoomMode.MANUAL, label: t("rooms.manual") },
                { value: RoomMode.DESIGNATED, label: t("rooms.designated") },
                { value: RoomMode.PARALLEL, label: t("rooms.parallel") },
                { value: RoomMode.ROUNDTABLE, label: t("rooms.table") },
                { value: RoomMode.INDEPENDENT, label: t("rooms.independent") },
                { value: RoomMode.LIGHT, label: t("rooms.light") },
              ]}
            />
            {designated && room.members.length > 0 && (
              <Picker
                size="sm"
                label={t("rooms.defaultSpeaker")}
                value={room.defaultSpeaker || room.members[0].botKey}
                onChange={(v) => update({ defaultSpeaker: v })}
                options={room.members.map((m) => ({ value: m.botKey, label: m.name }))}
              />
            )}
            {table && (
              <>
                <Picker size="sm" label={t("rooms.maxRounds")} value={room.maxRounds} onChange={(v) => update({ maxRounds: v })}
                  options={Array.from({ length: 20 }, (_, i) => ({ value: i + 1, label: t("rooms.roundsN", { count: i + 1 }) }))} />
                {room.members.length > 1 && (
                  <button className="btn sm room-order" title={t("rooms.rotateOrder")} onClick={rotateSpeakerOrder}>
                    <b>{t("rooms.speakerOrder")}</b> {names(room.speakerOrder.length ? room.speakerOrder : room.members.map((m) => m.botKey))}
                  </button>
                )}
              </>
            )}
            {room.run === RoomRun.RUNNING && (
              <>
                {table && (
                  <button className="btn sm" disabled={acting !== ""} aria-busy={acting === "pause"} onClick={() => act("pause", () => local.pauseRoom(ref))}>{t(acting === "pause" ? "rooms.pausing" : "rooms.pause")}</button>
                )}
                <button className="btn sm" disabled={acting !== ""} onClick={() => void stopRoom()}>{t("rooms.stop")}</button>
              </>
            )}
            {room.run === RoomRun.PAUSED && (
              <button className="btn sm primary" disabled={acting !== ""} aria-busy={acting === "resume"} onClick={() => act("resume", () => local.resumeRoom(ref))}>{t(acting === "resume" ? "rooms.resuming" : "rooms.resume")}</button>
            )}
            {independent && (
              <button className="btn sm primary" disabled={acting !== ""} aria-busy={acting === "reveal"} onClick={() => act("reveal", () => local.revealIndependentRound(ref))}>{t(acting === "reveal" ? "rooms.revealing" : "rooms.revealBlind")}</button>
            )}
          </div>
        )}
      </header>
      {!shadow && (
        <div className="room-topics-bar" role="tablist" aria-label={t("rooms.topics")}>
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
          {addingTopic ? (
            <form onSubmit={createTopic} style={{ display: "inline-flex", gap: 4, alignItems: "center" }}>
              <input
                className="field"
                style={{ height: 24, width: 150, fontSize: 12 }}
                autoFocus
                value={newTopic}
                onChange={(e) => setNewTopic(e.target.value)}
                placeholder={t("rooms.topicPlaceholder")}
              />
              <button type="submit" className="btn sm primary" disabled={!newTopic.trim() || creatingTopic}>{t("rooms.createTopic")}</button>
              <button type="button" className="btn sm" onClick={() => (setAddingTopic(false), setNewTopic(""))}>{t("rooms.cancel")}</button>
            </form>
          ) : (
            <button type="button" className="chip sm ghost" onClick={() => setAddingTopic(true)}>
              <Icon name="plus" className="sm" />
              {t("rooms.newTopic")}
            </button>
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
          <Composer
            value={text}
            onChange={(v) => (setText(v), state.kind === "error" && setState({ kind: "idle" }))}
            onSend={() => void send()}
            placeholder={t("rooms.placeholder")}
            state={state}
            disabled={away}
            why={{ text: woken.length ? t("rooms.wakes", { names: names(woken) }) : t("rooms.wakesNone"), tone: "quiet" }}
            mentions={
              <div className="room-mentions" role="group" aria-label={t("rooms.mention")}>
                {room.members.map((m) => {
                  const on = mentions.includes(m.botKey);
                  return (
                    <button type="button" key={m.botKey} className={`chip ${on ? "on" : ""}`} aria-pressed={on} onClick={() => setMentions(on ? mentions.filter((k) => k !== m.botKey) : [...mentions, m.botKey])}>
                      @{m.name}
                    </button>
                  );
                })}
              </div>
            }
          />
        )}
      </main>
    </div>
  );
}

/**
 * Deleting a room (工单 #73): what becomes of its members' sessions is said and chosen, never done quietly — the room
 * alone (the sessions stay in their projects), or the sessions made for this room too, listed.
 */
export function DeleteRoomSheet({ machineId, roomId, name, members }: { machineId: string; roomId: string; name: string; members: { name: string; sessionId: string }[] }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const [withSessions, setWithSessions] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sessions = members.map((m) => ({ ...m, s: st.sessions.find((x) => x.sessionId === m.sessionId) }));
  const go = async () => {
    setBusy(true);
    setError("");
    try {
      await local.deleteRoom({ machineId, roomId });
      const failed: string[] = [];
      if (withSessions) {
        for (const m of sessions) await local.deleteSession({ sessionId: m.sessionId }).then(() => (forgetNotes(m.sessionId), forgetDraft(`session:${m.sessionId}`)), () => failed.push(m.name));
      }
      st.set({ sheet: null, selection: { kind: "overview" } });
      st.show(failed.length ? t("rooms.deletedSomeKept", { name, names: failed.join("、") }) : t(withSessions ? "rooms.deletedWith" : "rooms.deleted", { name, count: sessions.length }));
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };
  return (
    <>
      <h3 id="sheet-title">{t("rooms.deleteTitle", { name })}</h3>
      <p className="sub">{t("rooms.deleteSub")}</p>
      <div className="fgroup" role="radiogroup" aria-label={t("rooms.deleteChoice")}>
        <button type="button" className="frow choice" role="radio" aria-checked={!withSessions} onClick={() => setWithSessions(false)}>
          <Check on={!withSessions} label={t("rooms.deleteRoomOnly")} set={() => setWithSessions(false)} />
          <span className="ft">
            <span>{t("rooms.deleteRoomOnly")}</span>
            <span className="fdesc">{t("rooms.deleteRoomOnlyDesc", { count: sessions.length })}</span>
          </span>
        </button>
        <button type="button" className="frow choice" role="radio" aria-checked={withSessions} disabled={sessions.length === 0} onClick={() => setWithSessions(true)}>
          <Check on={withSessions} label={t("rooms.deleteWithSessions")} set={() => setWithSessions(true)} disabled={sessions.length === 0} />
          <span className="ft">
            <span>{t("rooms.deleteWithSessions")}</span>
            <span className="fdesc">{t("rooms.deleteWithSessionsDesc", { count: sessions.length })}</span>
          </span>
        </button>
      </div>
      {sessions.length > 0 && (
        <>
          <div className="fhead">{t("rooms.deleteAffected", { count: sessions.length })}</div>
          <div className="fgroup" role="list">
            {sessions.map((m) => (
              <div key={m.sessionId} className="frow" role="listitem">
                <span className="ft">
                  <span>{m.name}</span>
                  <span className="fdesc">{m.s ? `${displayTitle(m.s)} · ${m.s.projectId}` : t("rooms.sessionElsewhere")}</span>
                </span>
              </div>
            ))}
          </div>
        </>
      )}
      {error && <p className="err" role="alert">{error}</p>}
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={() => st.set({ sheet: null })}>{t("rooms.cancel")}</button>
        <button type="button" className="btn primary destructive" disabled={busy} onClick={() => void go()}>{busy ? t("rooms.deleting") : t(withSessions ? "rooms.deleteWithButton" : "rooms.deleteButton")}</button>
      </div>
    </>
  );
}

/** Making a room: its name, the bots in it (a coding agent with the project it works in), how it is run. */
export function NewRoomSheet() {
  const st = useStore();
  const { t } = useTranslation("common");
  const bots = allBots(useRoster()).filter((b) => b.kind === "personal" || (b.agent && b.key.startsWith("m:")));
  const [name, setName] = useState("");
  const pickId = useId();
  const [picked, setPicked] = useState<Record<string, string>>({}); // bot key → project ("" for a personal agent)
  // Cancelled with a name or members picked, it asks first (工单 #291 #3).
  useSheetDirty(name.trim() !== "" || Object.keys(picked).length > 0);
  const close = useCloseSheet();
  const [mode, setMode] = useState(RoomMode.MANUAL);
  const [maxRounds, setMaxRounds] = useState(6);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // Each member picked is asked of for real (工单 #159), not taken from the roster: bot key → its check (undefined
  // while asked, null when it couldn't be). warned: the members the owner was told may not take their turn.
  const [checks, setChecks] = useState<Record<string, RoomMemberCheck | null | undefined>>({});
  const [warned, setWarned] = useState("");
  const now = useNow(30_000);
  const projectsOf = (b: Bot) => projectsFor(st.projects.filter((p) => p.machineId === b.machineId), b.agent);
  const member = (k: string, project = picked[k] ?? "") => ({ botKey: k, projectId: project, name: bots.find((b) => b.key === k)?.name ?? "" });
  const check = async (ms: ReturnType<typeof member>[]) => {
    setChecks((c) => ({ ...c, ...Object.fromEntries(ms.map((m) => [m.botKey, undefined])) }));
    try {
      const res = await local.checkRoomMembers({ members: ms });
      setChecks((c) => ({ ...c, ...Object.fromEntries(res.members.map((m) => [m.botKey, m])) }));
      return res.members;
    } catch (err) {
      setChecks((c) => ({ ...c, ...Object.fromEntries(ms.map((m) => [m.botKey, null])) }));
      throw err;
    }
  };
  const toggle = (b: Bot) => {
    const next = { ...picked };
    if (b.key in next) delete next[b.key];
    else {
      next[b.key] = b.kind === "personal" ? "" : (projectsOf(b)[0]?.projectId ?? "");
      check([member(b.key, next[b.key])]).catch((err) => setError(errorText(err)));
    }
    setPicked(next);
    setWarned("");
  };
  const reachWords = (c: RoomMemberCheck | null | undefined) => {
    if (c === undefined) return t("rooms.reach.checking");
    if (c === null) return t("rooms.reach.failed");
    const p = reachProblem(c);
    const seen = dateOf(c.lastSeen);
    return p ? t(`rooms.reach.${p}` as never, { since: seen ? agoText(seen, now) : "" }) : t("rooms.reach.ok");
  };
  const keys = Object.keys(picked);
  const ready = name.trim() !== "" && keys.length > 0 && keys.every((k) => k.startsWith("c:") || picked[k] !== "");
  // Why Create can't be pressed yet (工单 #291 #37).
  const whyOff = ready ? "" : name.trim() === "" ? t("rooms.why.name") : keys.length === 0 ? t("rooms.why.members") : t("rooms.why.project");
  const create = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setError("");
    try {
      const members = keys.map((k) => member(k));
      // Asked again as the room is made: one that may not take its turn is named first, and the room is made only
      // when the owner makes it again knowing that.
      const bad = unreachableKey(await check(members));
      if (bad !== "" && bad !== warned) {
        setWarned(bad);
        setBusy(false);
        return;
      }
      const r = await local.createRoom({
        name: name.trim(),
        mode,
        maxRounds,
        defaultSpeaker: mode === RoomMode.DESIGNATED ? keys[0] ?? "" : "",
        speakerOrder: mode === RoomMode.ROUNDTABLE ? keys : [],
        members,
      });
      st.set({ sheet: null, selection: { kind: "room", machineId: r.hostMachineId, roomId: r.roomId } });
    } catch (err) {
      setError(errorText(err));
    }
    setBusy(false);
  };
  return (
    <form onSubmit={create}>
      <h3 id="sheet-title">{t("rooms.new")}</h3>
      <p className="sub">{t("rooms.newSub")}</p>
      <div className="fgroup">
        <div className="frow">
          <label className="fl" htmlFor="room-name">{t("rooms.name")}</label>
          <span className="fv"><input id="room-name" className="field" style={{ width: 260 }} maxLength={64} value={name} onChange={(e) => setName(e.target.value)} /></span>
        </div>
        <div className="frow">
          <span className="fl">{t("rooms.mode")}</span>
          <span className="fv room-mode">
            <Segmented
              label={t("rooms.mode")}
              value={mode}
              onChange={setMode}
              options={[
                { value: RoomMode.MANUAL, label: t("rooms.manual") },
                { value: RoomMode.DESIGNATED, label: t("rooms.designated") },
                { value: RoomMode.PARALLEL, label: t("rooms.parallel") },
                { value: RoomMode.ROUNDTABLE, label: t("rooms.table") },
                { value: RoomMode.INDEPENDENT, label: t("rooms.independent") },
              ]}
            />
            {mode === RoomMode.ROUNDTABLE && (
              <Picker size="sm" label={t("rooms.maxRounds")} value={maxRounds} onChange={setMaxRounds}
                options={Array.from({ length: 20 }, (_, i) => ({ value: i + 1, label: t("rooms.roundsN", { count: i + 1 }) }))} />
            )}
          </span>
        </div>
      </div>
      <p className="sheet-note muted">
        {t(
          mode === RoomMode.ROUNDTABLE
            ? "rooms.tableNote"
            : mode === RoomMode.DESIGNATED
              ? "rooms.designatedNote"
              : mode === RoomMode.PARALLEL
                ? "rooms.parallelNote"
                : mode === RoomMode.INDEPENDENT
                  ? "rooms.independentNote"
                  : "rooms.manualNote",
        )}
      </p>
      <div className="fhead">{t("rooms.pick")}</div>
      <div className="fgroup room-pick" role="group" aria-label={t("rooms.pick")}>
        {bots.map((b, i) => {
          const on = b.key in picked;
          const c = checks[b.key];
          const projects = b.kind === "personal" ? [] : projectsOf(b);
          return (
            <div key={b.key} className={`frow room-pick-row ${on ? "on" : ""}`}>
              <Check id={`${pickId}-${i}`} on={on} label={b.name} set={() => toggle(b)} />
              <BotFace b={b} size={24} still />
              {/* The name is the tick's label: a click on it ticks, and the keyboard has the tick itself (工单 #291 #55). */}
              <label className="ft" htmlFor={`${pickId}-${i}`}>
                <span>{b.name}</span>
                <span className="fdesc">{b.state.word}</span>
                {on && <span className={`fdesc room-reach ${c === undefined ? "checking" : c && !reachProblem(c) ? "" : "warn"}`}>{reachWords(c)}</span>}
              </label>
              {on && b.kind !== "personal" && (
                projects.length ? (
                  <Picker size="sm" label={t("rooms.projectOf", { name: b.name })} value={picked[b.key]} onChange={(v) => setPicked({ ...picked, [b.key]: v })}
                    options={projects.map((p) => ({ value: p.projectId, label: projectTitle(p) }))} />
                ) : <span className="warn">{t("rooms.noProject")}</span>
              )}
            </div>
          );
        })}
      </div>
      {warned && (
        <p className="warn" role="alert">
          {t("rooms.mayNotTakeTurn", { names: keys.filter((k) => warned.split(" ").includes(k)).map((k) => member(k).name || k).join("、") })}
        </p>
      )}
      {error && <p className="err" role="alert">{error}</p>}
      <div className="sheet-foot">
        <WhyOff id="room-why" why={whyOff} />
        <button type="button" className="btn" onClick={close}>{t("rooms.cancel")}</button>
        <button type="submit" className="btn primary" disabled={!ready || busy} title={whyOff || undefined} aria-describedby={whyOff ? "room-why" : undefined}>{busy ? t("rooms.creating") : t(warned ? "rooms.createAnyway" : "rooms.create")}</button>
      </div>
    </form>
  );
}
