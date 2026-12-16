import { useEffect, useMemo, useSyncExternalStore } from "react";
import { silentBurnsOf, silentBurnText, type SilentBurnEntry, type SilentBurnText } from "@aide/core";
import { local } from "../api";
import { i18n } from "../../../shared/i18n";
import { useStore } from "../store";

/** How long a stopped alert stays in place, saying so, once its machine has dropped it (工单 #243: feedback in place). */
const stoppedShownMs = 8_000;

export type BurnRow = SilentBurnEntry & {
  text: SilentBurnText;
  /** "" as it stands; stopping while 立即停止 runs; stopped once it took (note says what became of it). */
  state: "" | "stopping" | "stopped";
  note: string;
};

type Held = { entry: SilentBurnEntry; state: "stopping" | "stopped"; note: string; until: number };

/**
 * The alerts being stopped or just stopped, one for the whole window (工单 #291 #20): Needs You and Usage show the
 * same row in the same state, and one 立即停止 is sent once whichever is pressed.
 */
let heldNow: ReadonlyMap<string, Held> = new Map();
const watchers = new Set<() => void>();
function setHeld(f: (m: ReadonlyMap<string, Held>) => ReadonlyMap<string, Held>) {
  heldNow = f(heldNow);
  for (const w of watchers) w();
}
const watch = (w: () => void) => (watchers.add(w), () => void watchers.delete(w));

/**
 * The silent burn alerts as every screen shows them (Needs You, usage), each in words (core
 * silentBurnText), with 立即停止: while it runs the row says so, and once it took the row stays a moment saying what
 * became of it (the turn interrupted, or the agent process let go) though the machine has dropped the alert.
 */
export function useBurns(now: Date): { rows: BurnRow[]; stop: (entry: SilentBurnEntry) => void } {
  const st = useStore();
  const held = useSyncExternalStore(watch, () => heldNow);
  const live = useMemo(() => silentBurnsOf(st.machines), [st.machines]);

  // A stopped row goes once its moment is over.
  useEffect(() => {
    const next = Math.min(...[...held.values()].filter((h) => h.state === "stopped").map((h) => h.until));
    if (!Number.isFinite(next)) return;
    const timer = setTimeout(() => setHeld((m) => new Map([...m].filter(([, h]) => h.state !== "stopped" || h.until > Date.now()))), Math.max(0, next - Date.now()));
    return () => clearTimeout(timer);
  }, [held]);

  const rows: BurnRow[] = live.map((e) => {
    const h = held.get(e.key);
    return { ...e, text: silentBurnText(e.alert, now), state: h?.state ?? "", note: h?.note ?? "" };
  });
  for (const [key, h] of held) {
    if (h.state === "stopped" && !live.some((e) => e.key === key)) rows.push({ ...h.entry, text: silentBurnText(h.entry.alert, now), state: "stopped", note: h.note });
  }

  const stop = (entry: SilentBurnEntry) => {
    const { alert } = entry;
    // Read from the shared map, not this render's: the other screen may have just pressed it.
    if (!alert.sessionId || heldNow.get(entry.key)?.state === "stopping") return;
    setHeld((m) => new Map(m).set(entry.key, { entry, state: "stopping", note: "", until: 0 }));
    local
      .interruptSession({ sessionId: alert.sessionId })
      .then(() => {
        const note = i18n.t(alert.kind === "unattended_session" ? "common:tasks.stoppedTurn" : "common:tasks.stoppedHere");
        setHeld((m) => new Map(m).set(entry.key, { entry, state: "stopped", note, until: Date.now() + stoppedShownMs }));
        void st.refresh();
      })
      .catch((e: unknown) => {
        setHeld((m) => {
          const n = new Map(m);
          n.delete(entry.key);
          return n;
        });
        st.fail(e);
      });
  };
  return { rows, stop };
}
