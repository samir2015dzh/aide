import { useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type MouseEvent as ReactMouseEvent, type ReactNode } from "react";
import type { Persona } from "@aide/proto/identity";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { MessageRoute, SessionStatus, type Session } from "@aide/proto/session";
import type { Machine } from "@aide/proto/local";
import { RoomDeliveryState, RoomMode, type Room, type RoomMessage } from "@aide/proto/machine";
import { oneShadowEach, RoomTimeline, SidebarRooms } from "./Rooms";
import {
  allBots, botConversations, changedParams, codingAgentTitle, currentConversation, displayTitle, hasPermissionPresets, isActive, listTime, modeChoice, modeLabel, modelEfforts, paramsChanged, paramsOf, projectTitle, queuedRoute, roster, sendMode, stateDetail, stuckWhy, updatedDate, whileReconnecting, withContext,
  type Bot, type ConvParams, type Roster, withCatalogModels,
} from "@aide/core";
import { botLook, botMood, botSeed, botSessions, personaLook, reactMs, type BotMood } from "@aide/core/avatar";
import { AgySearchBox } from "../agy/AgySessions";
import { projectsFor } from "../AgentList";
import { local } from "../api";
import { ClaudeLogin, claudeLoginWaiting, botDot } from "../Connections";
import { Install } from "../dsh/DSHSessions";
import { Face, grantApp, StateText, StatusDot, useLeaving } from "../components";
import { Icon } from "../icons";
import { AgentLogo } from "@aide/ui";
import { effortMark, modelFace, modelOptions } from "../modelOptions";
import { Picker, Segmented, type PickerOption } from "../Picker";
import { SendWayChooser, useSendWay } from "../session/SendWay";
import { LookSheet } from "../settings/LookSheet";
import { blankPersona, lookFields, personasChanged } from "../sheets/Contacts";
import { errorText, useNow, useStore, type Sheet } from "../store";
import { UserError } from "../errorWords";
import { confirmDelete } from "../Sidebar";
import { Composer, attachmentsOf, useAttachments, useComposerDraft, type ComposerState } from "./Composer";
import { ComposerTelemetry } from "./ComposerTelemetry";
import { OwnSession, OwnSessions } from "./OwnSessions";
import { BotSettings } from "./AgentSettings";
import { TaskItem, useTaskRows } from "../TaskItem";
import "./bots.css";
import { freshModels } from "../agents";

// The roster (工单 #57, #63, BOTARK-REF 产品结构纲要): a bot is the unit the app is shown in, and the sidebar is bots
// alone — the ones pinned as tiles, then the personal agents, the coding agents (a group per machine, headed by its
// name, 工单 #75), and the rooms. No machine, device state or task list is there: a
// machine is said only through its bots' states, and is managed on the devices page (Settings › Machines). A click
// opens the bot's page: its conversations in the middle with the box to write to it, its task board beside, and a
// button to its settings, a page of their own (工单 #97).

// The owner's contacts (docs/personas.md), read once for every bot page and the roster, again when one changes.
let personaCache: Persona[] = [];
let personaGen = 0;
const personaSubs = new Set<() => void>();
function loadPersonas() {
  const g = personaGen;
  local.listPersonas({}).then((r) => {
    if (g !== personaGen) return;
    personaCache = r.personas;
    personaSubs.forEach((f) => f());
  }, () => {});
}

/** Forgets cached personas (signing out, switching accounts). */
export function clearPersonaCache() {
  personaGen++;
  personaCache = [];
  personaSubs.forEach((f) => f());
}

export function usePersonas(): Persona[] {
  const [, tick] = useState(0);
  useEffect(() => {
    const f = () => tick((x) => x + 1);
    personaSubs.add(f);
    if (personaSubs.size === 1) loadPersonas();
    window.addEventListener(personasChanged, loadPersonas);
    return () => (personaSubs.delete(f), window.removeEventListener(personasChanged, loadPersonas));
  }, []);
  return personaCache;
}

/** The roster as last worked out, and from what: every part of the window that shows it asks for the same one. */
let known: { of: unknown[]; roster: Roster } | undefined;

export function useRoster(): Roster {
  const st = useStore();
  const now = useNow(30_000);
  const personas = usePersonas();
  const of = [st.machines, st.clients, st.sessions, now, personas, st.reconnecting];
  if (!known || of.some((x, i) => x !== known!.of[i])) {
    const r = roster(st.machines, st.clients, st.sessions, now, personas);
    // While the link to aided is being restored, every bot says so (工单 #87), not what it was last known as.
    known = { of, roster: st.reconnecting ? whileReconnecting(r) : r };
  }
  return known.roster;
}

// Pinned bots (BotArk's tiles at the top of the sidebar): this computer's choice, kept with the window's own.
const pinKey = "pinned-bots";
const pinSubs = new Set<() => void>();
function readPins(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(pinKey) ?? "[]");
    return Array.isArray(v) ? v.filter((x) => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function usePins(): [string[], (key: string, on: boolean) => void] {
  const [pins, setPins] = useState(readPins);
  useEffect(() => {
    const f = () => setPins(readPins());
    pinSubs.add(f);
    return () => void pinSubs.delete(f);
  }, []);
  const pin = (key: string, on: boolean) => {
    const next = on ? [...readPins().filter((k) => k !== key), key] : readPins().filter((k) => k !== key);
    try {
      localStorage.setItem(pinKey, JSON.stringify(next));
    } catch {
      // Without storage the pin lasts as long as the window.
    }
    setPins(next);
    pinSubs.forEach((f) => f());
  };
  return [pins, pin];
}

/**
 * A bot's face (工单 #83): its Grok Bot character (BotArk's GrokBotMark), the same on every page — in the look the owner
 * gave it (its contact's, else its grant's), else its seed's; its app's logo on its corner where there is room. Only
 * its real state moves it (botMood: idle, at work by what it does, waiting on the owner, asleep when paused, a moment
 * of done or failed); away or unknown, it rests, faded. The dot on its corner (dot) is its state's colour. still: it
 * rests (where many show at once). edit: a click opens what changes its look (its contact, its grant's look, or a new
 * contact), and it follows the pointer: its own page.
 */
export function BotFace({ b, size = 28, dot = false, still = false, edit = false }: { b: Bot; size?: number; dot?: boolean; still?: boolean; edit?: boolean }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const [look, setLook] = useState(false);
  const mood = useMood(b);
  const face = (
    <span className="bav" style={{ width: size, height: size }} aria-hidden="true">
      <Face seed={botSeed(b)} look={botLook(b)} mood={mood} size={size} app={size >= 34 ? b.agent || (b.client && grantApp(b.client)) : undefined} still={still} follow={edit} />
      {dot && <i className={`dotc ${botDot(b)}`} />}
    </span>
  );
  if (!edit) return face;
  const p = b.personas[0];
  const open = () => {
    if (p) st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...p } } });
    else if (b.key.startsWith("m:")) st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...lookFields(botLook(b)), machineId: b.machineId, agent: b.agent, name: b.name } } });
    else setLook(true);
  };
  return (
    <>
      <button className="bav-edit" title={t("bots.faceEdit")} aria-label={t("bots.faceEdit")} onClick={open}>{face}</button>
      {look && b.client && <LookSheet c={b.client} st={st} close={() => setLook(false)} />}
    </>
  );
}

/** A bot's face's state now; a moment of done or failed is read again once it is over. */
function useMood(b: Bot): BotMood {
  const st = useStore();
  const [, tick] = useState(0);
  const mood = botMood(b, st.sessions, Date.now());
  const brief = mood.state === "finished" || mood.state === "failed";
  useEffect(() => {
    if (!brief) return;
    const id = setTimeout(() => tick((x) => x + 1), reactMs);
    return () => clearTimeout(id);
  }, [brief]);
  return mood;
}

/** A contact's face, on its bot's settings: its own look, its bot's state. */
export function PersonaFace({ b, p, size }: { b: Bot; p: Persona; size: number }) {
  const seed = botSeed(b);
  const mood = useMood(b);
  return (
    <span className="bav" style={{ width: size, height: size }} aria-hidden="true">
      <Face seed={seed} look={personaLook(p, seed)} mood={mood} size={size} />
    </span>
  );
}

/** Its state as a dot and a word, the same words as everywhere (工单 #56 / #135 P25). */
export function BotPill({ b }: { b: Bot }) {
  const d = botDot(b);
  return (
    <span className="bot-pill" data-state={b.state.state} data-usable={b.state.usable} data-dot={d} title={b.state.line}>
      <i className={`dotc ${d}`} />
      {b.state.word}
    </span>
  );
}

/** Bot 右键菜单（DESIGN-107 §0.5c #6B / §15A）：打开 / 设置… / 置顶 / 改名和换头像… / 从名册删除… */
async function botMenu(
  e: ReactMouseEvent,
  b: Bot,
  pinned: boolean,
  pin: (key: string, on: boolean) => void,
  open: () => void,
  openSettings: () => void,
  editLook: () => void,
  remove: () => void,
  t: TFunction<"common">,
) {
  e.preventDefault();
  const id = await window.aide?.popupMenu([
    { id: "open", label: t("bots.open") },
    { id: "settings", label: t("bots.settingsMenu") },
    { separator: true },
    { id: "pin", label: t(pinned ? "bots.unpin" : "bots.pin") },
    { id: "look", label: t("bots.renameAndFace") },
    { separator: true },
    { id: "remove", label: t("bots.remove.menu") },
  ]);
  if (id === "open") open();
  if (id === "settings") openSettings();
  if (id === "pin") pin(b.key, !pinned);
  if (id === "look") editLook();
  if (id === "remove") remove();
}

/**
 * Deleting a bot from the roster (工单 #82), the owner's alone, asked first with what it does. A coding agent its
 * machine found is hidden there: off the roster, its sessions untouched, shown again from the devices page. An agent
 * with a grant of its own (a personal agent, or a coding agent known by its grant alone) has it revoked: one connected
 * now is disconnected first; the server then forgets it (its grant, card, inbox), and it can't connect again unless
 * it is connected anew. The sessions it handed out stay on their machines.
 */
function removeSheet(b: Bot, machines: readonly Machine[], t: TFunction<"common">): Sheet {
  const name = b.name;
  if (b.key.startsWith("m:")) {
    const machine = machines.find((m) => m.machineId === b.machineId)?.machineName ?? "";
    return {
      kind: "confirm",
      title: t("bots.remove.localTitle", { name }),
      message: t("bots.remove.localMessage", { name, machine }),
      button: t("bots.remove.localButton"),
      done: t("bots.remove.localDone", { name }),
      run: () => local.setAgentHidden({ machineId: b.machineId, agent: b.agent, hidden: true }),
    };
  }
  const c = b.client!;
  return {
    kind: "confirm",
    title: t("bots.remove.title", { name }),
    message: t(c.online ? "bots.remove.onlineMessage" : "bots.remove.offlineMessage", { name }),
    button: t(c.online ? "bots.remove.onlineButton" : "bots.remove.button"),
    done: t("bots.remove.done", { name }),
    run: () => local.revokeClient({ grantId: c.grantId }),
  };
}

/**
 * The sidebar's one content (工单 #63): the pinned bots as tiles, the personal agents, the coding agents, the rooms —
 * groups that fold, dense enough that the usual bots show without scrolling.
 */
export function SidebarRoster() {
  const st = useStore();
  const { t } = useTranslation("common");
  const r = useRoster();
  const [pins, pin] = usePins();
  const [lookBot, setLookBot] = useState<Bot | null>(null);
  const all = allBots(r);
  const sel = st.selection.kind === "bot" ? st.selection.key : "";
  const open = (b: Bot) => st.set({ selection: { kind: "bot", key: b.key } });
  const openSettings = (b: Bot) => st.set({ selection: { kind: "bot", key: b.key, pane: "settings" } });
  const editLook = (b: Bot) => {
    const p = b.personas[0];
    if (p) st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...p } } });
    else if (b.key.startsWith("m:")) st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...lookFields(botLook(b)), machineId: b.machineId, agent: b.agent, name: b.name } } });
    else if (b.client) setLookBot(b);
  };
  const pinned = pins.map((k) => all.find((b) => b.key === k)).filter((b): b is Bot => !!b);
  const group = (id: string, title: string, bots: Bot[], short = false) => {
    const key = `bots:${id}`;
    const shown = !st.collapsed.includes(key);
    if (bots.length === 0) return null;
    const waiting = bots.reduce((n, b) => n + b.waiting, 0);
    return (
      <div key={id} role="group" aria-label={title}>
        <button className={`grp-h ${shown ? "" : "shut"}`} aria-expanded={shown} onClick={() => st.set({ collapsed: shown ? [...st.collapsed, key] : st.collapsed.filter((c) => c !== key) })}>
          {title}
          <Icon name="caret" className="sm" />
          {!shown && waiting > 0 && <span className="cnt-w">{waiting}</span>}
        </button>
        {shown && bots.map((b) => (
          <button
            key={b.key}
            className={`bot-row ${sel === b.key ? "sel" : ""}`}
            aria-current={sel === b.key || undefined}
            onClick={() => open(b)}
            onContextMenu={(e) => botMenu(e, b, pins.includes(b.key), pin, () => open(b), () => openSettings(b), () => editLook(b), () => st.set({ sheet: removeSheet(b, st.machines, t) }), t)}
          >
            <BotFace b={b} size={32} dot />
            <span className="bot-t">
              <span className="bot-l1">
                <b>{short ? b.shortName : b.name}</b>
                <span className="bot-word" data-usable={b.state.usable} data-dot={botDot(b)}>{b.state.word}</span>
              </span>
              {(b.doing || stateDetail(b.state)) && <span className="bot-l2">{b.doing || stateDetail(b.state)}</span>}
            </span>
            {b.waiting > 0 && <span className="cnt-w">{b.waiting}</span>}
          </button>
        ))}
      </div>
    );
  };
  return (
    <section className="side-bots" aria-label={t("bots.title")}>
      {pinned.length > 0 && (
        <div className="bot-tiles" role="list" aria-label={t("bots.pinned")}>
          {pinned.map((b) => (
            <button
              key={b.key}
              role="listitem"
              className={`bot-tile ${sel === b.key ? "sel" : ""}`}
              title={`${b.name} · ${b.state.word}`}
              onClick={() => open(b)}
              onContextMenu={(e) => botMenu(e, b, true, pin, () => open(b), () => openSettings(b), () => editLook(b), () => st.set({ sheet: removeSheet(b, st.machines, t) }), t)}
            >
              <BotFace b={b} size={34} dot />
              <span>{b.name}</span>
            </button>
          ))}
        </div>
      )}
      {group("personal", t("bots.personal"), r.personal)}
      {/* The coding agents by machine (工单 #75): the head is the machine's name, so a row names the agent alone. */}
      {r.machines.map((g) => group(`m:${g.machine.machineId}`, g.machine.machineName, g.bots, true))}
      <SidebarRooms />
      {all.length === 0 && st.status && (
        <div className="side-empty">
          <b>{t("bots.noneTitle")}</b>
          {t("bots.noneBody")}
          <button className="link" onClick={() => window.aide?.openSettings("connect")}>{t("bots.noneConnect")}</button>
        </div>
      )}
      {lookBot?.client && <LookSheet c={lookBot.client} st={st} close={() => setLookBot(null)} />}
    </section>
  );
}

/**
 * A bot's own page (工单 #57, #63, #97): who it is and how it stands at the top, with the way to its settings; its
 * conversations in the middle; beside them its task board. settings: its settings page instead (AgentSettings.tsx).
 */
export function BotPage({ botKey, native, settings = false }: { botKey: string; native?: string; settings?: boolean }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const r = useRoster();
  const [pins, pin] = usePins();
  const b = allBots(r).find((x) => x.key === botKey);
  const { set } = st;
  const pageRef = useRef<HTMLDivElement>(null);
  const [wide, setWide] = useState(true);
  const [boardPref, setBoardPref] = useState(true);
  const [boardPeek, setBoardPeek] = useState(false);
  const allTasks = useTaskRows();
  const boardRows = useMemo(() => {
    if (!b) return [];
    const mine = new Set(botSessions(b, st.sessions).map((s) => s.sessionId));
    return allTasks.filter((row) => mine.has(row.session.sessionId));
  }, [allTasks, b, st.sessions]);
  // Gone (its machine forgot it, its grant was revoked): back to the overview.
  useEffect(() => {
    if (!b && st.status) set({ selection: { kind: "overview" } });
  }, [b, set, st.status]);
  useLayoutEffect(() => {
    const el = pageRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const sync = () => setWide(el.clientWidth === 0 || el.clientWidth >= 820);
    sync();
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, [b?.key, settings]);
  useEffect(() => {
    if (wide) setBoardPeek(false);
  }, [wide]);
  useEffect(() => {
    if (!boardPeek || wide) return;
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setBoardPeek(false);
    document.addEventListener("keydown", esc);
    return () => document.removeEventListener("keydown", esc);
  }, [boardPeek, wide]);
  if (!b) return null;
  const m = st.machines.find((x) => x.machineId === b.machineId);
  const coding = !!m && !!b.agent && !b.key.startsWith("c:");
  if (settings) return <BotSettings b={b} m={m} />;
  const pinned = pins.includes(b.key);
  // Not usable for a reason its machine can fix: the way there, with its state (not a setting of its own).
  const fix = coding && b.state.usable === "no" && b.state.why !== "paused";
  // Claude Code's command line not signed in, or unconfirmed: signed in from here, on its machine (工单 #51, #108).
  const login = coding && b.state.fix === "claudeLogin";
  const hasBoard = boardRows.length > 0;
  const boardShown = hasBoard && (wide ? boardPref : boardPeek);
  return (
    <div ref={pageRef} className="bot-page" role="region" aria-label={b.name}>
      <header className="bot-head drag">
        <BotFace b={b} size={44} dot edit />
        <div className="bot-head-t">
          <div className="bot-head-l1">
            <h1>{b.name}</h1>
            <BotPill b={b} />
          </div>
          <div className="bot-head-l2">
            <span>{stateDetail(b.state)}</span>
            {fix && !login && <button className="link" onClick={() => window.aide?.openSettings(`machines/${m!.machineId}`)}>{t("bots.fixOnDevices")}</button>}
          </div>
          {login && <ClaudeLogin m={m!} waiting={claudeLoginWaiting(m!)} />}
        </div>
        {/* Switching to the task board is a view switch: the one segmented control (C 桌面分段). */}
        {hasBoard && (
          <Segmented
            className="bot-board-seg"
            label={t("bots.view.label")}
            value={boardShown ? "board" : "chat"}
            onChange={(v) => (wide ? setBoardPref(v === "board") : setBoardPeek(v === "board"))}
            options={[{ value: "chat", label: t("bots.view.chat") }, { value: "board", label: t("bots.board.title") }]}
          />
        )}
        {/* 统一稿 A：顶栏右侧只放纯图标按钮，提示与读屏「设置」。 */}
        <button className={`tb ${hasBoard ? "" : "bot-settings"}`} title={t("bots.settings")} aria-label={t("bots.settings")} onClick={() => set({ selection: { kind: "bot", key: b.key, pane: "settings" } })}>
          <Icon name="gear" />
        </button>
        <button className={`tb bot-pin ${pinned ? "on" : ""}`} aria-pressed={pinned} title={t(pinned ? "bots.unpin" : "bots.pin")} aria-label={t(pinned ? "bots.unpin" : "bots.pin")} onClick={() => pin(b.key, !pinned)}>
          <Icon name="pin" />
        </button>
      </header>
      {/* DSH's Aide plugin out of date (工单 #283), or not coming up (工单 #307): the install, right here — where its reminder leads; the head above says why. */}
      {coding && b.state.alert && (
        <section className="bot-alert" role="region" aria-label={b.state.word}>
          {((d) => <Install machineId={m!.machineId} packagePath={d?.packagePath} install={d?.install} reinstall={b.state.fix === "reinstallBridge"} onPrepared={() => void local.checkAgents({ machineId: m!.local ? "" : m!.machineId, onPurpose: true }).catch(() => {})} />)(
            m!.status?.agents.find((a) => a.name === "deepseek")?.dshBridge,
          )}
        </section>
      )}
      <div className="bot-body">
        {coding && native ? <OwnSession b={b} m={m!} id={native} /> : coding ? <Conversations b={b} m={m!} /> : <DirectChat b={b} />}
        {boardShown && !wide && <div className="bot-board-scrim" onClick={() => setBoardPeek(false)} />}
        {boardShown && <TaskBoard rows={boardRows} over={!wide} />}
      </div>
    </div>
  );
}

/**
 * Its task board (工单 #97 补充二): what it is working on — the work handed to it, or that it handed out (a personal
 * agent's) — waiting on the owner or needing a look first, then in progress, then done lately, each with its state.
 * The rows are the work handed out (useTaskRows, TaskItem.tsx) narrowed to this bot's sessions as the roster counts
 * them, so it says of a task what the roster says (工单 #102).
 */
function TaskBoard({ rows, over = false }: { rows: ReturnType<typeof useTaskRows>; over?: boolean }) {
  const { t } = useTranslation("common");
  const now = useNow(5_000);
  const groups = [
    { id: "waiting" as const, rows: rows.filter((r) => r.rank === 0) },
    { id: "running" as const, rows: rows.filter((r) => r.rank === 1) },
    { id: "done" as const, rows: rows.filter((r) => r.rank >= 2) },
  ].filter((g) => g.rows.length > 0);
  // Nothing on it: no column of two sentences (工单 #140 P26: 320 × 919 for "none yet").
  if (groups.length === 0) return null;
  return (
    <aside className={`bot-bench bot-board ${over ? "over" : ""}`} aria-label={t("bots.board.title")}>
      <div className="bot-sec-h">{t("bots.board.title")}</div>
      {groups.map((g) => (
        <section key={g.id} aria-label={t(`bots.board.${g.id}`)}>
          <div className="bot-sec-h">{t(`bots.board.${g.id}`)} · {g.rows.length}</div>
          <ul className="held-list">
            {g.rows.map((r) => <TaskItem key={r.session.sessionId} r={r} now={now} />)}
          </ul>
        </section>
      ))}
    </aside>
  );
}

function WorkRow({ s }: { s: Session }) {
  const st = useStore();
  const now = useNow(30_000);
  return (
    <button className="frow bot-work" onClick={() => st.select(s.sessionId)}>
      <StatusDot s={s} />
      <span className="bot-work-t">
        <b>{displayTitle(s)}</b>
        <span><StateText s={s} /> · {s.projectId}</span>
      </span>
      <span className="bot-work-when">{listTime(updatedDate(s), now)}</span>
    </button>
  );
}

// The conversation the owner chose for each bot on this computer (工单 #67 rule 1): a session id, or "new".
const convKey = (bot: string) => `bot-conv:${bot}`;
function readChoice(bot: string): string | undefined {
  try {
    return localStorage.getItem(convKey(bot)) ?? undefined;
  } catch {
    return undefined;
  }
}
function saveChoice(bot: string, v: string) {
  try {
    localStorage.setItem(convKey(bot), v);
  } catch {
    // Without storage the choice lasts as long as the page.
  }
}

/**
 * A bot page's "全部对话" flyout (#107 §0.5c #4A), a coding agent's conversations' or a personal agent's (工单 #202):
 * opened and shut by its button, shut by a click outside it or Esc, ↑/↓ through its rows.
 */
function useConvList() {
  const [listOpen, setListOpen] = useState(false);
  const flyout = useLeaving(listOpen ? true : null);
  const flyoutRef = useRef<HTMLDivElement>(null);
  const allBtnRef = useRef<HTMLButtonElement>(null);
  // Closed from inside (×, a conversation chosen), focus goes back to the button that opened it, not to the page.
  const closeList = () => {
    if (flyoutRef.current?.contains(document.activeElement)) allBtnRef.current?.focus();
    setListOpen(false);
  };
  useEffect(() => {
    if (!listOpen) return;
    const outside = (e: MouseEvent) => {
      const el = e.target as Node;
      // A sheet over the page (deleting's confirmation, 工单 #199) is not outside: the list stays to say how it went.
      if (document.querySelector('[aria-modal="true"]')) return;
      if (!flyoutRef.current?.contains(el) && !allBtnRef.current?.contains(el)) setListOpen(false);
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      // Esc in a sheet or dialog opened over the page closes that, not this too.
      const dialog = (e.target as Element | null)?.closest?.('[role="dialog"], [role="alertdialog"]');
      if ((dialog && dialog !== flyoutRef.current) || document.querySelector('[aria-modal="true"]')) return;
      e.preventDefault();
      setListOpen(false);
      allBtnRef.current?.focus();
    };
    document.addEventListener("mousedown", outside);
    document.addEventListener("keydown", esc);
    return () => {
      document.removeEventListener("mousedown", outside);
      document.removeEventListener("keydown", esc);
    };
  }, [listOpen]);
  // ↑/↓ through its rows, from the list or from its button while it is open: the list takes focus whether or not it
  // scrolls (工单 #224: folded, a short list is no scroller, which alone would have taken it).
  const onFlyoutKey = (e: ReactKeyboardEvent) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const items = [...(flyoutRef.current?.querySelectorAll<HTMLElement>(".conv-main, .bot-work, .conv-group:not(.static)") ?? [])];
    if (items.length === 0) return;
    e.preventDefault();
    const i = items.indexOf(document.activeElement as HTMLElement);
    const next = e.key === "ArrowDown" ? (i + 1) % items.length : i <= 0 ? items.length - 1 : i - 1;
    items[next]?.focus();
  };
  return { open: listOpen, setOpen: setListOpen, flyout, flyoutRef, btnRef: allBtnRef, close: closeList, onKey: onFlyoutKey };
}

/**
 * A coding agent's conversations (工单 #67) and the box to write to it (工单 #66): which one the next message goes on in
 * (its title and when it started, rule 3), a button for a new one (rule 2), every one to go back to (rule 5), the
 * archived ones apart (rule 6), and the work others handed it.
 */
function Conversations({ b, m }: { b: Bot; m: Machine }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const [chosen, setChosen] = useState(() => readChoice(b.key));
  const choose = (v: string) => (saveChoice(b.key, v), setChosen(v));
  const convs = useMemo(() => botConversations(b, st.sessions), [b, st.sessions]);
  const cur = currentConversation(convs, chosen);
  const current = cur === "new" ? undefined : cur;
  const projects = projectsFor(st.projects.filter((p) => p.machineId === m.machineId), b.agent);
  const persona = b.personas[0];
  const a = withCatalogModels(m.status?.agents.find((x) => x.name === b.agent)); // Antigravity's models: as its sessions offered them (工单 #187 返修)
  // The composer's choices: the current conversation's own, else the contact's presets; a project not named is the
  // agent's default workspace (工单 #230: its machine fills it in, said in the chip), never a list's first.
  const base = (): ConvParams =>
    current ? paramsOf(current, a?.models) : { projectId: persona?.projectId || "", model: persona?.model ?? "", effort: persona?.effort ?? "", mode: persona?.mode ?? "" };
  const defaultProject = projects.find((p) => p.projectId === a?.defaults?.project);
  const [params, setParams] = useState<ConvParams>(base);
  const curId = current?.sessionId ?? cur ?? "";
  // Again once it says the model it runs (工单 #99: read back as it starts), so that is no change. Only another
  // conversation starts the choices over: a model read back takes the place of what it read before, the project, effort
  // and mode changed by hand staying (工单 #291 #24).
  const paramsFor = useRef({ id: curId, from: params });
  useEffect(() => {
    const next = base();
    const was = paramsFor.current;
    paramsFor.current = { id: curId, from: next };
    if (was.id !== curId) return setParams(next);
    setParams((p) => {
      const keep = (k: keyof ConvParams) => (p[k] === was.from[k] ? next[k] : p[k]);
      return { projectId: keep("projectId"), model: keep("model"), effort: keep("effort"), mode: keep("mode") };
    });
  }, [curId, current?.model]); // eslint-disable-line react-hooks/exhaustive-deps
  // Kept per conversation while the owner looks elsewhere, as on its own page (工单 #291 #7).
  const draftKey = current ? `session:${current.sessionId}` : `bot:${b.key}:new`;
  const [text, setText, settleText] = useComposerDraft(draftKey);
  const [key, setKey] = useState(() => crypto.randomUUID());
  const [state, setState] = useState<ComposerState>({ kind: "idle" });
  const attach = useAttachments(draftKey);
  const [showArchived, setShowArchived] = useState(false);
  // 别的 Agent 派给它的: folded as the archived are, its count on it (工单 #224), not a list that only grows.
  const [showOthers, setShowOthers] = useState(false);
  const [showOthersArchived, setShowOthersArchived] = useState(false);
  const { open: listOpen, setOpen: setListOpen, flyout, flyoutRef, btnRef: allBtnRef, close: closeList, onKey: onFlyoutKey } = useConvList();
  // How deleting an archived conversation went, said in the list it was deleted from (工单 #199; handed: among those
  // other agents handed it, 工单 #312), until it closes.
  const [listNote, setListNote] = useState<{ tone: "done" | "error"; text: string; handed: boolean } | null>(null);
  useEffect(() => {
    if (!listOpen) setListNote(null);
  }, [listOpen]);
  // Every one, as the hint under the stream breaks it down (未归档 · 已归档 · 其它).
  const totalConvs = convs.open.length + convs.archived.length + convs.others.length;
  // 全部对话's count, those not archived (工单 #221): the archived count under their own 已归档 (N), not in this.
  const listedConvs = convs.open.length + convs.others.length;
  const stuck = current ? stuckWhy(current, st.projects, m) : undefined;
  const fresh = !current || paramsChanged(current, params, a?.models);
  const changed = current ? changedParams(current, params, a?.models) : [];
  const sendWay = useSendWay(fresh ? undefined : current);
  const usable = b.state.usable !== "no";
  // DSH's permission next to the project's (工单 #89): its default named, a choice above it said before sending.
  const permission = modeChoice(b.agent, params.mode, params.projectId ? projects.find((p) => p.projectId === params.projectId) : defaultProject, a?.modes ?? []);
  const send = async (opts: { withContextOf?: Session } = {}) => {
    const body = text.trim();
    if ((!body && attach.files.length === 0) || state.kind === "sending") return;
    setState({ kind: "sending" });
    // What this send takes, from where: the box may show another conversation by the time it went (工单 #297 #14).
    const from = draftKey;
    const sentFiles = attach.files;
    try {
      const attachments = await attachmentsOf(sentFiles);
      let to: Session | undefined;
      if (current && !fresh && !opts.withContextOf) {
        if (current.status === SessionStatus.ARCHIVED) await local.unarchiveSession({ sessionId: current.sessionId }); // rule 6
        to = (await local.sendMessage({ sessionId: current.sessionId, text: body, attachments, clientMessageId: key, mode: sendMode(sendWay?.way) })).session;
        const route = queuedRoute(to, key); // waiting for the next turn is said so, not as sent (工单 #302)
        const done = route === MessageRoute.QUEUED ? "composer.queuedIn" : route === MessageRoute.STEER_FAILED ? "composer.steerFailedIn" : "composer.sentIn";
        setState({ kind: "done", text: t(done, { title: displayTitle(current) }) });
      } else {
        const prompt = opts.withContextOf ? withContext(opts.withContextOf, displayTitle(opts.withContextOf), body) : body;
        const res = await local.startSession({
          machineId: m.machineId,
          session: { idempotencyKey: key, agent: b.agent, projectId: params.projectId, prompt, model: params.model, effort: params.effort, mode: params.mode, attachments },
        });
        to = res.session;
        if (to) choose(to.sessionId);
        // Rule 4: a new one because a choice changed is said so, here and now.
        setState({ kind: "done", text: current && changed.length ? t("composer.newBecause", { what: changed.map((k) => t(`composer.param.${k}`)).join("、") }) : t("composer.newStarted") });
      }
      // Only what this send took, from its own conversation: words and files added while it went stay (工单 #297 #14 #15).
      settleText(from, text);
      attach.clear(sentFiles.map((d) => d.id), from);
      setKey(crypto.randomUUID());
    } catch (err) {
      setState({ kind: "error", text: errorText(err), retry: () => void send(opts) });
    }
  };
  const archive = (s: Session, on: boolean) =>
    (on ? local.archiveSession({ sessionId: s.sessionId }) : local.unarchiveSession({ sessionId: s.sessionId })).then(
      (res) => setState({ kind: "done", text: t(!on ? "conv.unarchived" : res.session?.workspaceKept ? "conv.archivedKept" : "conv.archived", { title: displayTitle(s) }) }),
      (e) => setState({ kind: "error", text: errorText(e) }),
    );
  // Only an archived conversation is deleted here (工单 #199: archive first, then delete), once confirmed, for good:
  // its record, events and turns go from the machine (Sessions.Delete), its diff notes from this computer.
  const remove = (s: Session) => {
    const title = displayTitle(s);
    const handed = s.createdBy !== "owner";
    setListNote(null);
    confirmDelete(st, s, (failed) =>
      setListNote(failed === undefined ? { tone: "done", text: t("conv.deleted", { title }), handed } : { tone: "error", text: t("conv.deleteFailed", { title, why: failed }), handed }),
    );
  };
  // What the next message does, said over the box before it is sent.
  const why = !usable
    ? { text: t("bots.cantSend", { word: b.state.word, line: b.state.line }), tone: "warn" as const }
    : stuck === "archived"
      ? { text: t("conv.archivedNote"), tone: "quiet" as const, action: { label: t("conv.unarchive"), run: () => void archive(current!, false) } }
      : stuck
        ? { text: t(stuck === "projectGone" ? "conv.stuckProject" : "conv.stuckAgent"), tone: "warn" as const }
        : projects.length === 0
          ? { text: t("bots.noProject"), tone: "quiet" as const, action: { label: t("bots.settings"), run: () => st.set({ selection: { kind: "bot", key: b.key, pane: "settings" } }) } }
          : permission.above
            ? { text: permission.above, tone: "warn" as const }
            : b.state.usable === "unverified"
              ? { text: t("bots.unverified"), tone: "quiet" as const }
              : current && fresh
                ? { text: t("conv.willStartNew", { what: changed.map((k) => t(`composer.param.${k}`)).join("、") }), tone: "quiet" as const }
                : undefined;
  // 工单 #98 / #218: any agent whose models are discovered in a session says so when models list is empty.
  const modelsLater = a && a.models.length === 0 && (!a.capabilities || a.capabilities.selectModel)
    ? t(st.sessions.some((s) => s.machineId === m.machineId && s.agent === b.agent) ? "composer.modelsNone" : "composer.modelsAfterFirst", { agent: codingAgentTitle(b.agent) })
    : undefined;
  const models: PickerOption<string>[] = [...modelOptions(t, a, params.model), ...(modelsLater ? [{ value: "\0later", label: modelsLater, disabled: true }] : [])];
  // The model left at its default takes its default model's efforts (工单 #180 C), not none.
  const efforts = modelEfforts(a, params.model);
  // The default names the mode it is (工单 #180 C: Claude Code's is full access), as the model's default names its model.
  const ownMode = a?.own?.mode ? modeLabel(b.agent, a.modes.find((x) => x.id === a.own?.mode) ?? { id: a.own.mode }) : "";
  const modes: PickerOption<string>[] = [
    { value: "", label: permission.defaultLabel ?? (ownMode ? t("composer.defaultModeIs", { mode: ownMode }) : t("composer.defaultMode")) },
    // One past the project's preset can't be chosen for Claude Code (工单 #200): the line over the box says why.
    ...(a?.modes ?? []).map((x) => ({ value: x.id, label: modeLabel(b.agent, x), disabled: !permission.within(x.id) })),
    // Claude Code's own modes, auto among them (工单 #200): how they run here, and where auto can't, said where they are.
    ...(b.agent === "claude" ? [{ value: "\0note", label: t("composer.claudeModesNote"), disabled: true }] : []),
  ];
  // The same four, in the same order, for every coding agent (工单 #140 P11: three on one page, four on another), each
  // saying what it is; what an agent does not let Aide choose shows as its own default, not as a missing slot.
  // What Aide can't choose opens too (工单 #180 C): its agent's own setting, and in place why and where to change it.
  const fixed = (label: string, icon: ReactNode, why = t("composer.notChosenHow", { agent: codingAgentTitle(b.agent), what: label })) => (
    <Picker chip showLabel size="sm" mark="" leadIcon={icon} label={label} value="" onChange={() => {}}
      options={[{ value: "", label: t("composer.agentsOwn", { agent: codingAgentTitle(b.agent) }) }, { value: "\0why", label: why, disabled: true }]} />
  );
  // A model that takes no effort while others do: choosing one of them is the way (工单 #180 C).
  const effortWhy = params.model && (a?.models.some((x) => x.efforts.length > 0) ?? false) ? t("composer.effortNotThisModel") : undefined;
  const modeLabelText = t(hasPermissionPresets(a?.modes ?? []) ? "composer.permission" : "composer.param.mode");
  const effortChoices = [{ value: "", label: t("composer.defaultEffort") }, ...efforts.map((e) => ({ value: e, label: t(`firstrun:prepare.efforts.${e}`, { defaultValue: e }) }))];
  const effortFooter = efforts.length > 0 ? (
    <div>
      <div className="picker-eff-h" aria-hidden="true">
        <span>{t("composer.param.effort")}</span>
      </div>
      <Segmented
        className="picker-eff-seg"
        label={t("composer.param.effort")}
        value={params.effort}
        onChange={(v) => setParams((prev) => ({ ...prev, effort: v }))}
        options={effortChoices}
      />
    </div>
  ) : undefined;
  const isFullAccess = Boolean(permission.above) || params.mode === "danger-full-access" || params.mode === "bypassPermissions";
  // Icons with a very short mark, as on the phone (工单 #203 B): a long model name never wraps the row; each says it in
  // full in its menu and its tooltip.
  const face = modelFace(a, b.agent, params.model);
  const chips = (
    <>
      {projects.length > 0 && (
        <Picker chip showLabel size="sm" mark="" label={t("composer.param.projectId")} value={params.projectId} onChange={(v) => setParams({ ...params, projectId: v })}
          className={!params.projectId && !defaultProject ? "is-caution" : undefined}
          options={[
            ...(current ? [] : [{ value: "", label: defaultProject ? t("composer.defaultProjectIs", { name: projectTitle(defaultProject) }) : t("composer.noDefaultProject"), icon: <Icon name="folder" className="sm" /> }]),
            ...projects.map((p) => ({ value: p.projectId, label: projectTitle(p), icon: <Icon name="folder" className="sm" /> })),
          ]} />
      )}
      {((a?.models.length ?? 0) > 0 && (!a?.capabilities || a.capabilities.selectModel)) || modelsLater
        ? <Picker chip showLabel size="sm" mark={face.tag || t("composer.defaultMark")} leadIcon={<AgentLogo agent={face.logo} size={14} />} footer={effortFooter} label={t("composer.param.model")} value={params.model} options={models} onChange={(v) => { const nextEff = modelEfforts(a, v); setParams({ ...params, model: v, effort: nextEff.includes(params.effort) ? params.effort : "" }); }} onOpen={() => freshModels(m)} />
        : fixed(t("composer.param.model"), <AgentLogo agent={b.agent} size={14} />)}
      {efforts.length > 0 ? (
        <Picker chip showLabel size="sm" mark={effortMark(t, params.effort)} leadIcon={<Icon name="gauge" className="sm" />} className={params.effort ? "is-tuned" : ""} label={t("composer.param.effort")} value={params.effort} onChange={(v) => setParams({ ...params, effort: v })}
          options={effortChoices} />
      ) : fixed(t("composer.param.effort"), <Icon name="gauge" className="sm" />, effortWhy)}
      {(a?.modes.length ?? 0) > 0
        ? <Picker chip showLabel size="sm" mark="" dot={Boolean(params.mode) || isFullAccess} leadIcon={<Icon name="shield" className="sm" />} className={isFullAccess ? "is-caution" : params.mode ? "is-tuned" : ""} label={modeLabelText} value={params.mode} options={modes} onChange={(v) => setParams({ ...params, mode: v })} />
        : fixed(modeLabelText, <Icon name="shield" className="sm" />)}
    </>
  );
  // What a row in the list does besides: archive, or once archived unarchive and delete.
  const rowActs = (s: Session, archived: boolean) => (
    <>
      <button className="tb" title={t(archived ? "conv.unarchive" : "conv.archive")} aria-label={t(archived ? "conv.unarchive" : "conv.archive")} onClick={() => void archive(s, !archived)}>
        <Icon name={archived ? "unarchive" : "archive"} />
      </button>
      {archived && (
        <button className="tb conv-del" title={t("conv.delete")} aria-label={t("conv.delete")} onClick={() => remove(s)}>
          <Icon name="trash" />
        </button>
      )}
    </>
  );
  const row = (s: Session, archived = false) => {
    const isCur = s.sessionId === current?.sessionId;
    const why = stuckWhy(s, st.projects, m);
    return (
      <div key={s.sessionId} className={`conv-row ${isCur ? "cur" : ""}`} role="listitem" aria-current={isCur || undefined}>
        <button className="conv-main" onClick={() => (choose(s.sessionId), closeList())} title={t("conv.goOnTip")}>
          <StatusDot s={s} />
          <span className="conv-t">
            <b>{displayTitle(s)}</b>
            <span>
              <StateText s={s} /> · {listTime(updatedDate(s), now)}
              {why && why !== "archived" && <em className="conv-stuck"> · {t("conv.readOnly")}</em>}
            </span>
          </span>
          {isCur && <span className="conv-badge">{t("conv.current")}</span>}
        </button>
        <button className="tb" title={t("conv.open")} aria-label={t("conv.open")} onClick={() => (setListOpen(false), st.select(s.sessionId))}><Icon name="expand" /></button>
        {rowActs(s, archived)}
      </div>
    );
  };
  // One another agent handed it (工单 #312): opened by a click, and archived, brought back or deleted as the owner's own
  // are — the machine lets the owner, whoever started it.
  const handedRow = (s: Session, archived = false) => (
    <div key={s.sessionId} className="conv-row" role="listitem">
      <WorkRow s={s} />
      {rowActs(s, archived)}
    </div>
  );
  const noteLine = (n: { tone: "done" | "error"; text: string }) => (
    <div className={`conv-note ${n.tone}`} role={n.tone === "error" ? "alert" : "status"}>
      <Icon name={n.tone === "error" ? "alert" : "check"} className="sm" />
      {n.text}
    </div>
  );
  const curArchived = current?.status === SessionStatus.ARCHIVED;
  const curLive = !!current && (isActive(current) || current.status === SessionStatus.WAITING_INPUT);
  const curPrefixKey = curArchived ? "conv.archivedIs" : curLive ? "conv.currentIs" : "conv.selectedIs";
  const countDetail = [
    convs.open.length > 0 ? t("conv.partOpen", { count: convs.open.length }) : "",
    convs.archived.length > 0 ? t("conv.partArchived", { count: convs.archived.length }) : "",
    convs.others.length > 0 ? t("conv.partOthers", { count: convs.others.length }) : "",
  ].filter(Boolean).join(" · ");
  // The archived stay apart in their group, folded (工单 #66/#67 rule 6); the count under the card says how many
  // there are of each (#135 P33), so the list need not unfold to match it.
  const toggleList = () => setListOpen((v) => !v);
  const recentOthers = current ? convs.open.filter((s) => s.sessionId !== current.sessionId).slice(0, 3) : convs.open.slice(0, 3);
  const shownCount = (current ? 1 : 0) + recentOthers.length;
  const excerpt = current?.progress?.lastMessageExcerpt?.trim() ?? "";
  return (
    <main className="bot-main">
      {/* 对话条（DESIGN-107 §0.5c #4A / #135 P03/P04/P33）：前缀与当前会话真实状态一致，计数与列表口径对齐 */}
      <div className="conv-bar-wrap">
        <div className="conv-head" role="status">
          {current ? (
            <>
              <span className="conv-head-k">{t(curPrefixKey)}</span>
              <button className="link conv-head-t" onClick={() => st.select(current.sessionId)}>{displayTitle(current)}</button>
              <span className="muted">{t("conv.startedAt", { when: listTime(new Date(Number(current.createdAt?.seconds ?? 0n) * 1000), now) })}</span>
            </>
          ) : (
            <span className="conv-head-k">{t(convs.open.length || convs.archived.length ? "conv.nextIsNew" : "conv.firstIsNew")}</span>
          )}
          <button
            ref={allBtnRef}
            className={`btn sm conv-all-btn ${listOpen ? "primary" : ""}`}
            aria-expanded={listOpen}
            aria-haspopup="dialog"
            onClick={toggleList}
            onKeyDown={(e) => listOpen && onFlyoutKey(e)}
          >
            {listedConvs > 0 ? t("bots.allConvsCount", { count: listedConvs }) : t("bots.allConvs")}
          </button>
          <button className="btn sm conv-new" disabled={cur === "new" || !current} onClick={() => (choose("new"), setListOpen(false), setState({ kind: "idle" }))}>
            <Icon name="plus" className="sm" />
            {t("conv.new")}
          </button>
        </div>
        {flyout.shown && (
          <div ref={flyoutRef} className={`conv-flyout ${flyout.leaving ? "leaving" : ""}`} inert={flyout.leaving} role="dialog" aria-label={t("bots.allConvs")} tabIndex={-1} onKeyDown={onFlyoutKey}>
            <div className="conv-flyout-h">
              <span>{listedConvs > 0 ? t("bots.allConvsCount", { count: listedConvs }) : t("bots.allConvs")}</span>
              <button className="tb" aria-label={t("bots.closeList")} onClick={closeList}>
                <Icon name="x" className="sm" />
              </button>
            </div>
            <div role="list" aria-label={t("conv.list")}>
              {convs.open.length === 0 && convs.archived.length === 0 && <div className="bot-empty">{t("bots.noWork", { name: b.name })}</div>}
              {convs.open.map((s) => row(s))}
              {convs.archived.length > 0 && (
                <button className="conv-group" aria-expanded={showArchived} onClick={() => setShowArchived(!showArchived)}>
                  {t("conv.archivedGroup", { count: convs.archived.length })}
                  <Icon name="caret" className={`sm ${showArchived ? "" : "shut"}`} />
                </button>
              )}
              {showArchived && convs.archived.map((s) => row(s, true))}
              {listNote && !listNote.handed && noteLine(listNote)}
              {(convs.others.length > 0 || convs.othersArchived.length > 0) && (
                <button className="conv-group" aria-expanded={showOthers} onClick={() => setShowOthers(!showOthers)}>
                  {t("conv.othersGroup", { count: convs.others.length })}
                  <Icon name="caret" className={`sm ${showOthers ? "" : "shut"}`} />
                </button>
              )}
              {showOthers && convs.others.map((s) => handedRow(s))}
              {showOthers && convs.othersArchived.length > 0 && (
                <button className="conv-group" aria-expanded={showOthersArchived} onClick={() => setShowOthersArchived(!showOthersArchived)}>
                  {t("conv.othersArchivedGroup", { count: convs.othersArchived.length })}
                  <Icon name="caret" className={`sm ${showOthersArchived ? "" : "shut"}`} />
                </button>
              )}
              {showOthers && showOthersArchived && convs.othersArchived.map((s) => handedRow(s, true))}
              {listNote?.handed && noteLine(listNote)}
              <OwnSessions b={b} m={m} />
            </div>
          </div>
        )}
      </div>
      {b.agent === "antigravity" && <AgySearchBox b={b} onPicked={() => setListOpen(false)} />}
      <div className="bot-stream" role="list" aria-label={t("conv.list")}>
        {current ? (
          <>
            <div className="conv-current-card" role="listitem" aria-current="true">
              <div className="conv-current-top">
                <StatusDot s={current} />
                <b>{displayTitle(current)}</b>
                {!curArchived && <span className="conv-badge">{t("conv.current")}</span>}
              </div>
              <div className="conv-current-meta">
                <span><StateText s={current} /></span>
                <span>· {listTime(updatedDate(current), now)}</span>
                {current.projectId && <span>· {current.projectId}</span>}
                {stuck && stuck !== "archived" && <em className="conv-stuck">· {t("conv.readOnly")}</em>}
              </div>
              {excerpt && <p className="conv-current-excerpt">{excerpt}</p>}
              <div className="conv-current-acts">
                <button className="btn sm primary" onClick={() => st.select(current.sessionId)}>
                  <Icon name="expand" className="sm" />
                  {t("conv.open")}
                </button>
                {/* Unarchiving is where the owner meets it, under the composer (工单 #137 P13): not here too. */}
                {!curArchived && (
                  <button className="btn sm" onClick={() => void archive(current, true)}>
                    {t("conv.archive")}
                  </button>
                )}
              </div>
            </div>
            {recentOthers.length > 0 && (
              <div className="conv-recent">
                <div className="conv-recent-h">{t("conv.recentSwitch")}</div>
                {recentOthers.map((s) => row(s))}
              </div>
            )}
            {totalConvs > 1 && countDetail && (
              <div className="conv-count-hint">{t("conv.countHint", { shown: shownCount, total: totalConvs, detail: countDetail })}</div>
            )}
          </>
        ) : recentOthers.length > 0 ? (
          <div className="conv-recent">
            <div className="conv-recent-h">{t("conv.recentSwitch")}</div>
            {recentOthers.map((s) => row(s))}
            {totalConvs > 1 && countDetail && (
              <div className="conv-count-hint">{t("conv.countHint", { shown: shownCount, total: totalConvs, detail: countDetail })}</div>
            )}
          </div>
        ) : null /* No conversation yet: the line above says so, once (工单 #193); its other work is in the list. */}
      </div>
      <Composer
        value={text}
        onChange={(v) => (setText(v), state.kind !== "sending" && state.kind !== "idle" && setState({ kind: "idle" }))}
        onSend={() => void send()}
        placeholder={t("composer.placeholder", { name: b.name })}
        state={state}
        disabled={!usable || projects.length === 0 || (!!stuck && stuck !== "archived")}
        why={
          stuck && stuck !== "archived" && current
            ? { ...why!, action: { label: t("conv.newWithContext"), run: () => void send({ withContextOf: current }) } }
            : why
        }
        way={sendWay && <SendWayChooser agent={b.name} {...sendWay} />}
        sendLabel={sendWay?.label}
        chips={chips}
        telemetry={<ComposerTelemetry machineId={m.machineId} agent={a} modelId={params.model} session={fresh ? undefined : current} />}
        attach={attach}
        images={a?.capabilities?.images ?? true}
        commands={[
          { id: "plan", name: "plan", label: t("composer.cmd.plan"), run: () => setText("!plan ") },
          { id: "implement", name: "implement", label: t("composer.cmd.implement"), run: () => setText("!implement ") },
          ...(current ? [{ id: "new", name: "new", label: t("composer.cmd.new"), run: () => choose("new") }, { id: "open", name: "open", label: t("composer.cmd.open"), run: () => st.select(current.sessionId) }] : []),
        ]}
        plus={[
          { id: "new", label: t("conv.new"), icon: "plus", run: () => choose("new"), disabled: !current },
          ...(current ? [{ id: "open", label: t("conv.open"), icon: "expand", run: () => st.select(current.sessionId) }] : []),
        ]}
      />
    </main>
  );
}

/** A delivery's reason as the machine words it (Chinese, for now): not an error's own text from an older machine. */
export function reasonInWords(reason: string): boolean {
  return /\p{Script=Han}/u.test(reason);
}

/**
 * What became of the owner's message for a member, in words (工单 #71: sent → it took it → it answered); still not
 * taken a day on, that it may not arrive (工单 #160).
 */
export function deliveryWords(t: TFunction<"common">, state: RoomDeliveryState, name: string, reason: string, reminded = false, untaken = false): { text: string; bad: boolean } {
  switch (state) {
    case RoomDeliveryState.SENT:
      if (untaken) return { text: t("bots.delivery.untaken", { name }), bad: true };
      return { text: reminded ? t("bots.delivery.quiet", { name }) : t("bots.delivery.sent", { name }), bad: reminded };
    case RoomDeliveryState.TAKEN:
      return { text: reminded ? t("bots.delivery.quiet", { name }) : t("bots.delivery.taken", { name }), bad: reminded };
    case RoomDeliveryState.QUEUED:
      return { text: t("bots.delivery.queued", { name }), bad: false };
    case RoomDeliveryState.REPLIED:
      return { text: t("bots.delivery.replied", { name }), bad: false };
    case RoomDeliveryState.REFUSED:
    case RoomDeliveryState.FAILED:
    case RoomDeliveryState.SKIPPED: // 工单 #159: not answered in time at a round table, the reason says how long
      // The machine says it in words; a machine from before kept the error's own text ("c_… has no inbox yet"), which is
      // not shown (工单 #235): what it means and what to do instead.
      return { text: reasonInWords(reason) ? reason : t("bots.delivery.failedPlain", { name }), bad: true };
  }
  return { text: "", bad: false };
}

/**
 * The owner's conversation with a personal agent (ROOMS-DESIGN-2026-11-22, G2-a): its direct room, kept on a machine
 * of the owner's (the host). The owner writes; the host sends it the words (unless the owner's information boundary
 * keeps them from its kind) and puts its answers here. Each of the owner's messages says what became of it.
 */
function DirectChat({ b }: { b: Bot }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const [room, setRoom] = useState<Room>();
  const [msgs, setMsgs] = useState<RoomMessage[]>([]);
  // The conversation whose messages have been read once: until then it is reading, not empty (工单 #291 #24).
  const [readFor, setReadFor] = useState("");
  // The room as last read with its messages: its member's name as its connection's now (工单 #101).
  const [fresh, setFresh] = useState<Room>();
  const [error, setError] = useState("");
  const [text, setText, settleText] = useComposerDraft(`room:${room?.roomId ?? `new:${b.key}`}`); // kept per room (工单 #291 #7)
  const [light, setLight] = useState(false);
  const [creating, setCreating] = useState(false);
  const [state, setState] = useState<ComposerState>({ kind: "idle" });
  const [key, setKey] = useState(() => crypto.randomUUID());
  const now = useNow(30_000);
  const clientId = b.client!.clientId;
  // All direct conversations for this bot (newest first) so old rooms stay reviewable (工单 #123).
  const allRooms = useMemo(
    () =>
      st.machines
        .flatMap((m) => m.status?.rooms ?? [])
        .filter((r) => r.direct && !r.shadow && r.members.some((mem) => mem.address === clientId))
        .sort((x, y) => Number(y.updatedAt?.seconds ?? 0n) - Number(x.updatedAt?.seconds ?? 0n)),
    [st.machines, clientId],
  );
  // Read-only agent-to-agent shadow conversations involving this bot (工单 #124).
  const peerShadows = useMemo(() => {
    const online = new Set(st.machines.filter((m) => m.online || m.local).map((m) => m.machineId));
    return oneShadowEach(
      st.machines
        .flatMap((m) => m.status?.rooms ?? [])
        .filter((r) => r.shadow && r.members.some((mem) => mem.botKey === b.key)),
      online,
    ).sort((x, y) => Number(y.updatedAt?.seconds ?? 0n) - Number(x.updatedAt?.seconds ?? 0n));
  }, [st.machines, b.key]);
  // Archived, brought back or deleted here (工单 #202): so at once, until the machines' status says so too.
  const [put, setPut] = useState<Record<string, "archived" | "open" | "deleted">>({});
  const directRooms = useMemo(
    () => allRooms.filter((r) => put[r.roomId] !== "deleted").map((r) => (put[r.roomId] ? { ...r, archived: put[r.roomId] === "archived" } : r)),
    [allRooms, put],
  );
  useEffect(() => {
    const agreed = Object.keys(put).filter((id) => {
      const r = allRooms.find((x) => x.roomId === id);
      return put[id] === "deleted" ? !r : r?.archived === (put[id] === "archived");
    });
    if (agreed.length) setPut((p) => Object.fromEntries(Object.entries(p).filter(([id]) => !agreed.includes(id))));
  }, [allRooms]); // eslint-disable-line react-hooks/exhaustive-deps
  const openRooms = directRooms.filter((r) => !r.archived);
  const archivedRooms = directRooms.filter((r) => r.archived);
  const { open: listOpen, setOpen: setListOpen, flyout, flyoutRef, btnRef: allBtnRef, close: closeList, onKey: onFlyoutKey } = useConvList();
  const [showArchived, setShowArchived] = useState(false);
  // How archiving or deleting one went, said in the list (工单 #199), until it closes.
  const [listNote, setListNote] = useState<{ tone: "done" | "error"; text: string } | null>(null);
  useEffect(() => {
    if (!listOpen) setListNote(null);
  }, [listOpen]);
  const resendKeys = useRef(new Map<string, string>());
  const mutVersion = useRef(0);
  const activeRoomId = useRef("");
  activeRoomId.current = room?.roomId ?? "";
  // Where the page opens: the conversation with news last, not archived, of all the owner's machines' — the phone's
  // too (工单 #202: the same on both).
  const openNewest = () => {
    mutVersion.current++;
    return local.openDirectRoom({ clientId }).then((r) => {
      if (!r.room) return;
      mutVersion.current++;
      setRoom(r.room);
      setFresh(undefined);
      setMsgs([]);
      setLight(r.room.mode === RoomMode.LIGHT);
      setError("");
    }, (e) => setError(errorText(e)));
  };
  useEffect(() => {
    let gone = false;
    mutVersion.current++;
    resendKeys.current.clear();
    local.openDirectRoom({ clientId }).then((r) => {
      if (gone || !r.room) return;
      mutVersion.current++;
      setRoom(r.room);
      setFresh(undefined);
      setMsgs([]);
      setLight(r.room.mode === RoomMode.LIGHT);
      setError("");
    }, (e) => !gone && setError(errorText(e)));
    return () => void (gone = true);
  }, [clientId]);
  // Its answers come in on the host: read again every few seconds while the page is open.
  useEffect(() => {
    if (!room) return;
    let gone = false;
    const rid = room.roomId;
    const hostId = room.hostMachineId;
    const read = () => {
      const v = mutVersion.current;
      return local.listRoomMessages({ machineId: hostId, roomId: rid, limit: 200 }).then((r) => {
        if (gone || mutVersion.current !== v || activeRoomId.current !== rid) return;
        if (r.room && r.room.roomId !== rid) return;
        setMsgs(r.messages);
        setFresh(r.room);
        setReadFor(rid);
      }, () => {});
    };
    read();
    const every = setInterval(read, 3000);
    return () => ((gone = true), clearInterval(every));
  }, [room]);
  const startNewChat = async () => {
    if (creating) return;
    setCreating(true);
    mutVersion.current++;
    try {
      const stamp = new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
      const created = await local.createRoom({
        name: `${b.name} · ${stamp}`,
        members: [{ botKey: b.key, name: b.name }],
        mode: light ? RoomMode.LIGHT : RoomMode.MANUAL,
        maxRounds: 0,
      });
      mutVersion.current++;
      setRoom(created);
      setFresh(created);
      setMsgs([]);
      setReadFor(created.roomId); // new: empty, nothing to read
      // No setText(""): the draft still keyed to the room left would be wiped; the new room's starts empty (工单 #291 #7).
      setKey(crypto.randomUUID());
      setError("");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setCreating(false);
    }
  };
  const toggleMode = (nextLight: boolean) => {
    const was = light;
    setLight(nextLight);
    if (room) {
      mutVersion.current++;
      // Not switched: why is said by the composer, and the mode shown goes back (审计 I).
      local.updateRoom({ machineId: room.hostMachineId, room: { roomId: room.roomId, mode: nextLight ? RoomMode.LIGHT : RoomMode.MANUAL } }).then(setRoom, (e) => {
        setLight(was);
        setState({ kind: "error", text: errorText(e) });
      });
    }
  };
  const send = async () => {
    if (!room || !text.trim() || state.kind === "sending") return;
    setState({ kind: "sending" });
    mutVersion.current++;
    try {
      const m = await local.postRoomMessage({ machineId: room.hostMachineId, roomId: room.roomId, text, idempotencyKey: key, lightChat: light });
      mutVersion.current++;
      setPut((p) => Object.fromEntries(Object.entries(p).filter(([id]) => id !== room.roomId))); // written in, it is back (the host unarchives it, 工单 #202)
      // Into its own conversation only: another one opened while it went shows its own (工单 #297 #7).
      if (activeRoomId.current === room.roomId) setMsgs((x) => [...x.filter((y) => y.messageId !== m.messageId), m]);
      settleText(`room:${room.roomId}`, text);
      setKey(crypto.randomUUID());
      setState({ kind: "idle" });
    } catch (err) {
      setState({ kind: "error", text: errorText(err), retry: () => void send() });
    }
  };
  // A message that reached nobody, sent again in its place (工单 #233; #139 P02 posted a copy and left it failed for good):
  // the same message comes back at the end, delivered or failed anew in words.
  const resend = async (m: RoomMessage) => {
    if (!room || state.kind === "sending") return;
    setState({ kind: "sending" });
    const rkKey = `${room.roomId}:${m.messageId}`;
    let rk = resendKeys.current.get(rkKey);
    if (!rk) {
      rk = crypto.randomUUID();
      resendKeys.current.set(rkKey, rk);
    }
    mutVersion.current++;
    try {
      const again = await local.postRoomMessage({ machineId: room.hostMachineId, roomId: room.roomId, text: m.text, idempotencyKey: rk, lightChat: m.lightChat, resendOf: m.messageId });
      resendKeys.current.delete(rkKey);
      mutVersion.current++;
      setPut((p) => Object.fromEntries(Object.entries(p).filter(([id]) => id !== room.roomId)));
      setMsgs((x) => [...x.filter((y) => y.messageId !== again.messageId), again]);
      setState({ kind: "idle" });
    } catch (err) {
      setState({ kind: "error", text: errorText(err), retry: () => void resend(m) });
    }
  };
  // One that reached nobody, taken back once confirmed (工单 #233): it no longer hangs in the conversation.
  const removeMsg = (m: RoomMessage) => {
    if (!room) return;
    st.set({
      sheet: {
        kind: "confirm",
        title: t("rooms.deleteMsgTitle"),
        message: t("rooms.deleteMsgMessage"),
        button: t("rooms.deleteMsg"),
        run: () => {
          mutVersion.current++;
          return local.deleteRoomMessage({ machineId: room.hostMachineId, roomId: room.roomId, messageId: m.messageId }).then(() => {
            mutVersion.current++;
            setMsgs((x) => x.filter((y) => y.messageId !== m.messageId));
          });
        },
      },
    });
  };
  const activeRoom = fresh ?? room;
  // A conversation by its own title and when it last had news (工单 #202), not by its agent's name they all have.
  const convTitle = (r: Room) => r.title || t("rooms.untitledChat");
  const convWhen = (r: Room) => listTime(new Date(Number(r.updatedAt?.seconds ?? 0n) * 1000), now);
  const pick = (r: Room, close = true) => {
    if (r.roomId !== activeRoom?.roomId) {
      mutVersion.current++;
      setRoom(r);
      setFresh(r);
      setMsgs([]);
      setLight(r.mode === RoomMode.LIGHT);
      setState({ kind: "idle" });
    }
    if (close) closeList();
  };
  // The one shown gone (archived, deleted): the newest of the rest, else a new one (OpenDirectRoom makes it).
  const leave = (id: string) => {
    if (activeRoom?.roomId !== id) return;
    const next = openRooms.find((r) => r.roomId !== id);
    if (next) pick(next, false); // the list stays open, to say how it went
    else void openNewest();
  };
  // Archived (工单 #202, as a session's row is, 工单 #165): off the list at once, said with an undo.
  const archiveRoom = async (r: Room, on: boolean) => {
    const title = convTitle(r);
    setListNote(null);
    setPut((p) => ({ ...p, [r.roomId]: on ? "archived" : "open" }));
    try {
      const res = await local.updateRoom({ machineId: r.hostMachineId, room: { roomId: r.roomId, archived: on } });
      if (res.archived !== on) throw new UserError(t("rooms.archiveNeedsUpdate")); // a host from before 工单 #202
      if (on) {
        st.show(t("conv.archived", { title }), () => void archiveRoom(r, false));
        leave(r.roomId);
      } else st.show(t("conv.unarchived", { title }));
    } catch (e) {
      setPut((p) => Object.fromEntries(Object.entries(p).filter(([id]) => id !== r.roomId)));
      setListNote({ tone: "error", text: errorText(e) });
    }
  };
  // Deleted (only an archived one, as 工单 #199 a session), once confirmed, for good: the room and its messages.
  const removeRoom = (r: Room) => {
    const title = convTitle(r);
    setListNote(null);
    st.set({
      sheet: {
        kind: "confirm",
        title: t("rooms.deleteChatTitle", { title }),
        message: t("rooms.deleteChatMessage"),
        button: t("conv.deleteButton"),
        run: () =>
          local.deleteRoom({ machineId: r.hostMachineId, roomId: r.roomId }).then(
            () => {
              setPut((p) => ({ ...p, [r.roomId]: "deleted" }));
              setListNote({ tone: "done", text: t("conv.deleted", { title }) });
              leave(r.roomId);
            },
            (e) => setListNote({ tone: "error", text: t("conv.deleteFailed", { title, why: errorText(e) }) }),
          ),
      },
    });
  };
  const activeArchived = !!activeRoom && (directRooms.find((r) => r.roomId === activeRoom.roomId)?.archived ?? activeRoom.archived);
  const roomRow = (r: Room) => {
    const isCur = r.roomId === activeRoom?.roomId;
    const title = convTitle(r);
    return (
      <div key={r.roomId} className={`conv-row ${isCur ? "cur" : ""}`} role="listitem" aria-current={isCur || undefined}>
        <button className="conv-main" onClick={() => pick(r)} title={t("conv.goOnTip")}>
          <span className="conv-t">
            <b>{title}</b>
            <span>{convWhen(r)}{r.lastLine ? ` · ${r.lastLine}` : ""}</span>
          </span>
          {isCur && <span className="conv-badge">{t("conv.current")}</span>}
        </button>
        <button className="tb" title={t(r.archived ? "conv.unarchive" : "conv.archive")} aria-label={t(r.archived ? "conv.unarchive" : "conv.archive")} onClick={() => void archiveRoom(r, !r.archived)}>
          <Icon name={r.archived ? "unarchive" : "archive"} />
        </button>
        {r.archived && (
          <button className="tb conv-del" title={t("conv.delete")} aria-label={t("conv.delete")} onClick={() => removeRoom(r)}>
            <Icon name="trash" />
          </button>
        )}
      </div>
    );
  };
  // A message can't go to it now (its inbox not set up, 工单 #161): said over the box before one is written, not found
  // out by sending.
  const cant = b.state.usable === "no" ? { text: b.state.line, tone: "warn" as const } : undefined;
  // Archived, the one shown says so; writing in it brings it back (the host does, 工单 #202).
  const why = cant ?? (activeArchived ? { text: t("conv.archivedNote"), tone: "quiet" as const, action: { label: t("conv.unarchive"), run: () => void archiveRoom(activeRoom!, false) } } : undefined);
  return (
    <main className="bot-main bot-chat">
      <div className="bot-chat-bar">
        {/* Which conversation this is, by its title and when (工单 #202); the others are in 全部对话, not a list that grows. */}
        <span className="bot-chat-title" role="status">
          {activeRoom ? (
            <>
              <span className="conv-head-k">{t(activeArchived ? "conv.archivedIs" : "conv.currentIs")}</span>
              <b>{convTitle(activeRoom)}</b>
              <span className="muted"> · {convWhen(activeRoom)}</span>
            </>
          ) : b.name}
        </span>
        <div className="bot-chat-acts">
          <button
            ref={allBtnRef}
            className={`btn sm conv-all-btn ${listOpen ? "primary" : ""}`}
            aria-expanded={listOpen}
            aria-haspopup="dialog"
            onClick={() => setListOpen((v) => !v)}
            onKeyDown={(e) => listOpen && onFlyoutKey(e)}
          >
            {openRooms.length > 0 ? t("bots.allConvsCount", { count: openRooms.length }) : t("bots.allConvs")}
          </button>
          {/* What each mode does, said where it is chosen (工单 #140 P27). */}
          <Segmented
            label={t("rooms.chatMode")}
            value={light ? "light" : "task"}
            onChange={(v) => toggleMode(v === "light")}
            options={[{ value: "task", label: t("rooms.taskMode"), title: t("rooms.taskModeHint") }, { value: "light", label: t("rooms.light"), title: t("rooms.lightHint") }]}
          />
          {activeRoom && (
            <button type="button" className="btn sm" title={t("rooms.hooksTip")} onClick={() => st.set({ sheet: { kind: "hooks", machineId: activeRoom.hostMachineId, roomId: activeRoom.roomId, name: convTitle(activeRoom) } })}>
              {t("rooms.hooks")}
            </button>
          )}
          <button type="button" className="btn sm" disabled={creating} onClick={() => void startNewChat()}>
            <Icon name="plus" className="sm" />
            {t("rooms.newChat")}
          </button>
        </div>
        {flyout.shown && (
          <div ref={flyoutRef} className={`conv-flyout ${flyout.leaving ? "leaving" : ""}`} inert={flyout.leaving} role="dialog" aria-label={t("bots.allConvs")} tabIndex={-1} onKeyDown={onFlyoutKey}>
            <div className="conv-flyout-h">
              <span>{openRooms.length > 0 ? t("bots.allConvsCount", { count: openRooms.length }) : t("bots.allConvs")}</span>
              <button className="tb" aria-label={t("bots.closeList")} onClick={closeList}>
                <Icon name="x" className="sm" />
              </button>
            </div>
            <div role="list" aria-label={t("conv.list")}>
              {openRooms.map(roomRow)}
              {archivedRooms.length > 0 && (
                <button className="conv-group" aria-expanded={showArchived} onClick={() => setShowArchived(!showArchived)}>
                  {t("conv.archivedGroup", { count: archivedRooms.length })}
                  <Icon name="caret" className={`sm ${showArchived ? "" : "shut"}`} />
                </button>
              )}
              {showArchived && archivedRooms.map(roomRow)}
              {listNote && (
                <div className={`conv-note ${listNote.tone}`} role={listNote.tone === "error" ? "alert" : "status"}>
                  <Icon name={listNote.tone === "error" ? "alert" : "check"} className="sm" />
                  {listNote.text}
                </div>
              )}
            </div>
          </div>
        )}
      </div>
      {peerShadows.length > 0 && (
        <div className="bot-peer-strip" role="region" aria-label={t("rooms.peerChats")}>
          <span className="muted">{t("rooms.peerChatsLead")}</span>
          {peerShadows.map((sr) => (
            <button key={sr.roomId} type="button" className="chip" onClick={() => st.set({ selection: { kind: "room", machineId: sr.hostMachineId, roomId: sr.roomId } })}>
              {sr.name} · {t("rooms.shadowBadge")}
            </button>
          ))}
        </div>
      )}
      <div className="bot-stream chat-log" role="log" aria-label={t("bots.chat")}>
        {error && <div className="bot-empty warn" role="alert">{error}</div>}
        {!error && activeRoom && msgs.length === 0 && (
          <div className="bot-empty">{readFor === activeRoom.roomId ? t("bots.chatEmpty", { name: b.name }) : t("bots.chatReading")}</div>
        )}
        {activeRoom && <RoomTimeline room={activeRoom} msgs={msgs} resend={(m) => void resend(m)} remove={removeMsg} />}
      </div>
      <p className="bot-mode-note">{t(light ? "rooms.lightHint" : "rooms.taskModeHint")}</p>
      <Composer value={text} onChange={setText} onSend={() => void send()} placeholder={t("composer.placeholder", { name: b.name })} state={state} disabled={!room || !!cant} why={why} />
    </main>
  );
}
