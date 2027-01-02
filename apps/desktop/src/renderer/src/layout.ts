import { useEffect } from "react";
import type { Store } from "./store";

// How the window lays itself out as it narrows. The conversation keeps at
// least `conversationMin`; what is beside it gives way, the right side
// first: the info card goes (its room is kept no longer), then the sidebar
// (工单 #141, as upstream hermesh 1bb33f4b: no rail of icons, hidden is hidden).
// Whether the sidebar shows or is hidden is the person's choice, kept
// as pages change: only a window too narrow changes it. What gave way can
// still be asked for: it then shows over the conversation instead of beside
// it (a peek) until it is put away, or the selection changes.

/**
 * Widths (px): the sidebar's column, the session list column (全部任务), and the room the info card keeps on the right,
 * as the styles draw them (--size-nav-pane, --size-list-pane: 工单 #291 #56 #57), so a conversation is never squeezed
 * under conversationMin by what was counted narrower than it is.
 */
export const sidebarWidth = 280;
export const listWidth = 288;
export const cardRoom = 288;

/** The least a conversation needs: a composer with its controls, and a message column that still reads as one. */
export const conversationMin = 560;
/** The least it is given beside a side chat: a little less, for the panel would otherwise lie over its message box. */
export const besideSideMin = 440;

/**
 * The widths where the layout can change (工单 #291 #27): the conversation with the card, with the sidebar, with both,
 * and each with the task column. Between two of them layoutOf gives the same, whatever the person chose.
 */
const breakpoints = [
  conversationMin + cardRoom,
  sidebarWidth + conversationMin,
  sidebarWidth + conversationMin + cardRoom,
  listWidth + conversationMin + cardRoom,
  sidebarWidth + listWidth + conversationMin + cardRoom,
  // The same with a side chat in the card's room.
  besideSideMin + cardRoom,
  sidebarWidth + besideSideMin + cardRoom,
  listWidth + besideSideMin + cardRoom,
  sidebarWidth + listWidth + besideSideMin + cardRoom,
].sort((a, b) => a - b);

/**
 * The window's width as the layout needs it: the widest breakpoint it reaches (0 below all). Kept in place of the
 * pixels, so that a window being resized lays the page out again only when it crosses one (工单 #291 #27).
 */
export function widthTier(px: number): number {
  let tier = 0;
  for (const b of breakpoints) if (px >= b) tier = b;
  return tier;
}

/** What is over the conversation for now, though there is no room for it beside it. */
export type Peek = "sidebar" | "card" | null;

export type Layout = {
  /** The sidebar: beside the conversation, over it for now, or not shown. */
  sidebar: "docked" | "over" | "hidden";
  /** The info card: beside the conversation, over it, or not shown. */
  card: "docked" | "over" | "hidden";
};

type Laid = Pick<Store, "sidebar" | "inspector" | "peek">;

/** The layout at the window's width, as the person's choices and the peek have it; over: beside the task column, or with other choices. */
export function layoutOf(now: Laid & { width: number }, over: Partial<Laid> & { listed?: boolean } = {}): Layout {
  const width = now.width;
  const st = { sidebar: now.sidebar, inspector: now.inspector, peek: now.peek, ...over };
  const sidebarFits = width >= sidebarWidth + conversationMin;
  const sidebar = sidebarFits ? (st.sidebar ? "docked" : "hidden") : st.peek === "sidebar" ? "over" : "hidden";
  const content = width - (sidebar === "docked" ? sidebarWidth : 0) - (st.listed ? listWidth : 0);
  // The card gives way first: where the expanded sidebar (and task column, when open) leaves room, the card docks.
  const cardFits = sidebarFits && content >= conversationMin + cardRoom;
  const card = cardFits ? (st.inspector ? "docked" : "hidden") : st.peek === "card" ? "over" : "hidden";
  return { sidebar, card };
}

/** Whether a side chat has room in the card's place beside the conversation; else it shows over it. */
export function sideFits(now: Laid & { width: number }, listed = false): boolean {
  const beside = (layoutOf(now, { listed }).sidebar === "docked" ? sidebarWidth : 0) + (listed ? listWidth : 0);
  return now.width >= beside + besideSideMin + cardRoom;
}

/** Ends a peek once what it showed fits beside the conversation again (where the person's own choice then holds). */
export function usePeekEnd(st: Store, listed = false) {
  const ended =
    st.peek === "sidebar"
      ? layoutOf(st, { listed, sidebar: true, peek: null }).sidebar === "docked"
      : st.peek === "card" && layoutOf(st, { listed, inspector: true, peek: null }).card === "docked";
  useEffect(() => {
    if (ended) st.set({ peek: null });
  }, [ended, st.set]);
}

/** Shows or hides the sidebar: beside the conversation when there is room (the person's choice, kept), else over it for now. */
export function setSidebar(st: Store, expand: boolean) {
  const fits = layoutOf(st, { sidebar: true, peek: null }).sidebar === "docked";
  st.set(fits ? { sidebar: expand, peek: null } : { peek: expand ? "sidebar" : null });
}

/** Shows or hides the info card: kept beside the conversation when there is room, else over it for now. */
export function setCard(st: Store, show: boolean, listed = false) {
  const fits = layoutOf(st, { listed, inspector: true, peek: null }).card === "docked";
  st.set(fits ? { inspector: show, peek: null } : { peek: show ? "card" : null });
}
