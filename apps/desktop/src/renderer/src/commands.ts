import { useEffect, useRef } from "react";
import { SessionStatus, type Session } from "@aide/proto/session";
import { useAfterAnswer } from "./afterAnswer";
import { agentBotKey } from "./bots/OwnSessions";
import { displayTitle, isActive, isArchivable, isInterruptible, nextPending, pendingQuestion } from "@aide/core";
import type { Command, MenuState } from "../../shared/bridge";
import { i18n } from "../../shared/i18n";
import { local } from "./api";
import { layoutOf, setCard, setSidebar } from "./layout";
import { openChat } from "./session/openChat";
import { copySessionId, focusAnswer, interrupt } from "./session/actions";
import { openSide } from "./session/openSide";
import { archive, listSections } from "./Sidebar";
import { grantLabel } from "./names";
import { useStore, useStored, type Store } from "./store";

// The app menu's and the menu bar's commands (main/menu.ts, main/tray.ts,
// notifications), and what the menus need to know about the window.
// searchGrant: and searchMachine: are MainWindow's. listed: the list of
// every session is beside the page (MainWindow), so the card docks only
// in a wider window (layout.ts).
export function useCommands(listed = false) {
  const st = useStore();
  const latest = useRef({ st, listed });
  latest.current = { st, listed };
  useAfterAnswer(st);
  useEffect(() => window.aide?.onCommand((c) => runCommand(latest.current.st, c, latest.current.listed)), []);

  const key = useStored((x) => JSON.stringify(menuState(x, listed)));
  useEffect(() => window.aide?.setMenuState(JSON.parse(key)), [key]);
  useEffect(() => () => window.aide?.setMenuState({ main: false, session: null, sidebar: true, undo: false }), []);
}

function menuState(st: Store, listed: boolean): MenuState {
  const s = selected(st);
  return {
    main: true,
    session: s
      ? {
          interruptible: isInterruptible(s),
          answerable: pendingQuestion(s) !== undefined,
          archivable: isArchivable(s),
          archived: s.status === SessionStatus.ARCHIVED,
          inspector: !listed && layoutOf(st, { listed }).card !== "hidden",
          // With the task column beside the session there is no list on the right to show (工单 #195).
          canToggleInspector: !listed,
          grant: s.createdBy,
          grantLabel: grantLabel(st, s),
          project: s.projectId,
        }
      : null,
    sidebar: layoutOf(st, { listed }).sidebar !== "hidden",
    undo: st.toast?.undo !== undefined,
  };
}

/** The session open in the window, as far as it is loaded. */
export function selected(st: Store): Session | undefined {
  const sel = st.selection;
  return sel.kind === "session" ? st.sessions.find((s) => s.sessionId === sel.id) : undefined;
}

export function runCommand(st: Store, c: Command, listed = false) {
  const s = selected(st);
  // A room's notification (工单 #69): its page.
  if (c.startsWith("room:")) {
    const [machineId, roomId] = c.slice("room:".length).split("/");
    if (machineId && roomId) st.set({ selection: { kind: "room", machineId, roomId } });
    return;
  }
  switch (c) {
    case "overview":
      return st.set({ selection: { kind: "overview" } });
    case "find":
      // In the conversation on the page, if one is in sight; else, and again from its find bar, every task.
      if (!st.sheet && !st.searching && openChat.find?.()) return;
      return st.set({ searching: true });
    case "prevTurn":
    case "nextTurn":
      return openChat.step?.(c === "prevTurn" ? -1 : 1);
    case "search":
      return st.set({ searching: true });
    case "nextAttention":
      // 下一个待处理 (工单 #295 条目 3): the queue the overview's 需要你处理 lists, as the session page's button goes.
      return goNextPending(st);
    case "nextActive":
      return next(st, isActive);
    case "toggleInspector":
      // With the task column beside the session there is no list on the right to show (工单 #193).
      return s && !listed && setCard(st, layoutOf(st, { listed }).card === "hidden", listed);
    case "toggleSidebar":
      return setSidebar(st, layoutOf(st, { listed }).sidebar === "hidden");
    case "newGrant":
    case "newSession":
    case "addMachine":
    case "addProject":
      return st.set({ sheet: { kind: c } });
    case "sideChat":
      return s && openSide.toggle?.();
    case "answer":
      if (!s || !pendingQuestion(s)) return;
      return setTimeout(focusAnswer);
    case "interrupt":
      return s && isInterruptible(s) && interrupt(st, s);
    case "archive":
      return s && isArchivable(s) && archive(st, s);
    case "unarchive":
      return s?.status === SessionStatus.ARCHIVED && st.run(() => local.unarchiveSession({ sessionId: s.sessionId }), i18n.t("common:sidebar.unarchived", { title: displayTitle(s) }));
    case "copySessionId":
      return s && copySessionId(st, s);
    case "undo":
      return undo(st);
    case "upgrade":
      return st.status?.machineOnly && st.set({ upgrading: true });
    case "dsh":
    case "claude": {
      // Their own sessions are on their bot's page (工单 #76).
      const key = agentBotKey(st.machines, c === "dsh" ? "deepseek" : "claude");
      return key && st.set({ selection: { kind: "bot", key } });
    }
  }
  const [verb, arg] = [c.slice(0, c.indexOf(":")), c.slice(c.indexOf(":") + 1)];
  switch (verb) {
    case "open":
      return open(st, arg);
    case "botSettings":
      return st.set({ selection: { kind: "bot", key: arg, pane: "settings" } });
    case "bot":
      return st.set({ selection: { kind: "bot", key: arg } });
  }
}

/** The session after the selected one (from the top) that matches, in the sidebar's order. */
function next(st: Store, matches: (s: Session) => boolean) {
  const list = listSections(st, new Date())
    .flatMap((x) => x.sessions)
    .filter(matches);
  if (!list.length) return;
  const i = list.findIndex((s) => s.sessionId === selected(st)?.sessionId);
  st.select(list[(i + 1) % list.length].sessionId);
}

/** The next session waiting on the owner after the one open (packages/core nextPending), opened; none, nothing. */
export function goNextPending(st: Store) {
  const s = nextPending(st.sessions, selected(st)?.sessionId);
  if (s) st.select(s.sessionId);
}

/** A session from a notification or the menu bar. One newer than the list is fetched first (the window would go back to the overview otherwise). */
async function open(st: Store, id: string) {
  const s = st.sessions.find((x) => x.sessionId === id);
  if (!s) await st.refresh();
  else if (s.status === SessionStatus.ARCHIVED && !st.archived) st.set({ archived: true });
  st.select(id);
}

/** ⌘Z: the text field's own undo while typing, otherwise what the toast offers to undo. */
function undo(st: Store) {
  const el = document.activeElement;
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || (el instanceof HTMLElement && el.isContentEditable)) {
    document.execCommand("undo");
    return;
  }
  const t = st.toast;
  if (!t?.undo) return;
  st.set({ toast: null });
  t.undo();
}
