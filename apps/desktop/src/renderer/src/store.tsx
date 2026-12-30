import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { Code, ConnectError } from "@connectrpc/connect";
import { ErrorReasonSchema, type AutomationEntry, type AutomationZone, type Client, type Device, type GetStatusResponse, type Machine, type Project, type Unreachable, type Wake } from "@aide/proto/local";
import type { Session } from "@aide/proto/session";
import { sessionView, stateLimitsOf, unreachableMachines, withKnownState, type SessionFilter, type SessionView, type StateLimits } from "@aide/core";
import { widthTier, type Peek } from "./layout";
import type { PersonaDraft } from "./sheets/Contacts";
import { startPage } from "./start";
import { useWorld } from "./useWorld";
import { i18n } from "../../shared/i18n";
import { needsUpdate } from "./skew";
import { toastLife } from "./toast";
import { keepSame, tracked } from "./tracked";
import { errorKind } from "./errorWords";
import { useDoorbells, type Doorbells } from "./doorbells";

// What the window knows: the owner's world as aided pushes it
// (useWorld: no polling), plus the window's own state (selection, list
// view, open sheet, toast).

export type Data = {
  /** undefined until the first answer; null when aided cannot be reached and never answered this window. */
  status: GetStatusResponse | null | undefined;
  /**
   * aided answered, then its watch went down (工单 #87): the window keeps what it knew, says the link is being restored,
   * and calls nobody offline for it until it is back.
   */
  reconnecting: boolean;
  clients: Client[];
  machines: Machine[];
  projects: Project[];
  projectsUnreachable: Unreachable[];
  devices: Device[];
};

export type Selection =
  | { kind: "overview" }
  | { kind: "session"; id: string }
  /** The messages held for the owner before they reach a session (held/HeldMessages.tsx). */
  | { kind: "held" }
  /** Every session, as the sidebar listed them before 工单 #63: a page of its own, its list beside the one open. */
  | { kind: "sessions" }
  /**
   * A bot's own page (工单 #57): a coding agent on a machine ("m:<machine>/<agent>") or a personal agent ("c:<client>");
   * pane "settings": its settings, a page of their own (工单 #97).
   */
  | { kind: "bot"; key: string; native?: string; pane?: "settings" }
  /** A room (ROOMS-DESIGN, G2-b): its host and id. */
  | { kind: "room"; machineId: string; roomId: string }
  /** Bot-to-bot communications ledger and directional permission matrix (工单 #257). */
  | { kind: "botcomms" };

/** What New Session held when it went to add a project (工单 #291 #4). */
export type NewSessionDraft = { prompt: string; files: File[]; project?: string };

export type Sheet =
  | { kind: "newGrant" }
  | { kind: "addMachine" }
  /** `back`: the sheet it was opened from, shown again when it is done or cancelled (工单 #291 #4). */
  | { kind: "addProject"; machineId?: string; agent?: string; back?: Sheet }
  /** New Session (docs/technical-design.md §3.4): a machine and agent picked first when given; `draft`, what was typed before it went to add a project. */
  | { kind: "newSession"; machineId?: string; agent?: string; draft?: NewSessionDraft }
  /** Contacts (docs/personas.md): write to one, which goes on in its task or starts one. */
  /** A contact, from its bot's page (工单 #57); a blank one adds. */
  | { kind: "persona"; draft: PersonaDraft }
  /** Making a room of several bots (G2-b). */
  | { kind: "newRoom" }
  | { kind: "addDevice" }
  | { kind: "scope"; clientId: string; renew: boolean }
  /** The projects a coding agent of a machine may work in (工单 #93). */
  | { kind: "agentScope"; machineId: string; agent: string }
  /**
   * An agent's doorbell (docs/agent-names.md §7): with wake, see and change it;
   * with code, set one up from the agent's wake link (name: the bot it is for).
   */
  | { kind: "wake"; clientId: string; agent: string; wake?: Wake; code?: string; requestId?: string; name?: string }
  /**
   * With herData, removing a machine that still holds Her's data (from before Aide dropped her): the choice to
   * erase it too, given to run, or a line that it stays while the machine is offline.
   */
  | { kind: "confirm"; title: string; message: string; button: string; run: (eraseHer: boolean) => Promise<unknown>; done?: string; herData?: { name: string; offline: boolean } }
  /**
   * Rolling a session back to the end of turn `to` (0: its base) of `last`, after a look at what that does to its files
   * (工单 #310); messageSeq, prompt: see confirmRollback.
   */
  | { kind: "rollback"; sessionId: string; title: string; to: number; last: number; prompt?: string; messageSeq?: bigint }
  /** Forking a session from the end of a turn (0: its base), its first message prefilled to edit. */
  | { kind: "fork"; sessionId: string; turn: number; prompt: string; shareWorkspace?: boolean }
  /** Erase Everything (docs/erase-everything.md). */
  | { kind: "erase" }
  /** Making an automation (工单 #189), or changing the one given; zones: each machine's time zone, which schedules are in. */
  | { kind: "automation"; entry?: AutomationEntry; zones: AutomationZone[] }
  /** An automation's run history (工单 #275). */
  | { kind: "automationRuns"; entry: AutomationEntry; zones: AutomationZone[] }
  /** Deleting a room (工单 #73): its members' sessions listed, what becomes of them chosen. */
  | { kind: "deleteRoom"; machineId: string; roomId: string; name: string; members: { name: string; sessionId: string }[] }
  /** A chat's inbound webhooks (工单 #281): made, tested, renewed and deleted here; the room is on its host. */
  | { kind: "hooks"; machineId: string; roomId: string; name: string }
  /** Viewing and editing a project's .antigravityignore context ignore rules (工单 #216). */
  | { kind: "projectIgnore"; machineId: string; projectId: string; projectName: string }
  /** Forwarding a session's latest message (seq, text), with its attachments, to another session (工单 #263). */
  | { kind: "forward"; s: Session; seq: bigint; text: string }
  /** Handing a session off to another engine or machine (工单 #266). */
  | { kind: "handoff"; s: Session }
  /** Sending a prompt into a session at a time, once or again (工单 #265). */
  | { kind: "schedule"; s: Session }
  /** The owner's chat commands (工单 #268); reload: the composer's chips, after a change. */
  | { kind: "chatCommands"; projectId: string; reload: () => void };

/** What an action said: done (its check), or failed ("error": a warning, not a check). */
export type Toast = { text: string; undo?: () => void; id: number; tone?: "error" };

/** The list by status, titles alone, until the owner picks a view (docs/her-team.md §16). */
export const defaultView = () => sessionView({ metadata: false });

type UI = {
  selection: Selection;
  inspector: boolean;
  sidebar: boolean;
  /** What shows over the conversation for now, though there is no room for it beside it (layout.ts). */
  peek: Peek;
  /** How the session list is laid out, and whether it shows archived sessions. */
  view: SessionView;
  /** The owner picked the view in its menu: otherwise the list is the default one. */
  viewChosen: boolean;
  archived: boolean;
  /** The list's collapsed groups, as "grouping:key" (each grouping keeps its own). */
  collapsed: string[];
  searching: boolean;
  /** The session whose title is being edited in the list. */
  renaming: string | null;
  /** What the search palette opens narrowed to ("Show in Main Window" in the settings). */
  searchFor: Partial<SessionFilter>;
  sheet: Sheet | null;
  toast: Toast | null;
  /** A machine only asked to become one of the owner's devices too: logging in again shows. */
  upgrading: boolean;
};

export type Store = Data &
  UI & {
    /** The window's width as its breakpoint tier (layout.ts widthTier), which lays it out: not each pixel (工单 #291 #27). */
    width: number;
    /** The sessions loaded so far: the newest page, older pages the list asked for, and every change since. */
    sessions: Session[];
    /**
     * A session as last known, even while its machine cannot be read (sessions shows its state as unknown then):
     * what states.ts works the two-part state out from (docs/session-states.md).
     */
    lastKnown: (id: string) => Session | undefined;
    /** The limits sessions' states are worked out with. */
    stateLimits: StateLimits;
    /** Moves when the counts of work changed (QueryWork). */
    workVersion: number;
    sessionsUnreachable: Unreachable[];
    /** Doorbells the owner's agents asked for, and the owner's doorbells (工单 #228, #229). */
    doorbells: Doorbells;
    /** The first page of sessions arrived. */
    sessionsLoaded: boolean;
    /** Older sessions than those loaded exist. */
    moreSessions: boolean;
    loadOlderSessions: () => void;
    set: (patch: Partial<UI>) => void;
    select: (id: string, session?: Session) => void;
    /** Takes in a session as a change to it returned it, before the watch tells of it. */
    noteSession: (session: Session) => void;
    refresh: () => Promise<void>;
    /** Runs a change against aided, then refreshes; failures become a toast. Resolves to whether it worked. */
    run: (action: () => Promise<unknown>, done?: string) => Promise<boolean>;
    /** A note at the bottom; tone "error" for one that reports something that failed (工单 #291 #16). */
    show: (text: string, undo?: () => void, tone?: "error") => void;
    /** Says that an action failed: why, as errorText words it, with a warning, never a check. */
    fail: (e: unknown) => void;
    /** Holds the toast while the pointer or focus is on it; false lets its time run on (工单 #291 #34). */
    holdToast: (hold: boolean) => void;
  };

/** The store as last drawn, and who reads it: the context hands out this, which never changes, so a change draws only its readers. */
type Hub = { store: Store; subs: Set<() => void>; subscribe: (f: () => void) => () => void };
const Ctx = createContext<Hub | null>(null);

function useHub(): Hub {
  const h = useContext(Ctx);
  if (!h) throw new Error("useStore outside AideProvider");
  return h;
}

/** The store, for a component that is drawn again only when a field it has read of it changed (tracked.ts: read field by field, never spread). */
export function useStore(): Store {
  const hub = useHub();
  const read = useMemo(() => tracked(() => hub.store), [hub]);
  return useSyncExternalStore(hub.subscribe, read);
}

/** What pick makes of the store, drawn again only when that changed: a value, or an object the store holds. */
export function useStored<T>(pick: (st: Store) => T): T {
  const hub = useHub();
  return useSyncExternalStore(hub.subscribe, () => pick(hub.store));
}

/**
 * The sessions pick takes, the same list while each of them is (`same`: what counts as it), so a step of a running one
 * draws only what shows it. pick is given the store and reads nothing else.
 */
export function useSessions(pick: (st: Store) => Session[], same: (a: Session, b: Session) => boolean = Object.is): Session[] {
  const last = useRef<{ of?: Store; list: Session[] }>({ list: [] });
  return useStored((st) => {
    const l = last.current;
    if (l.of !== st) last.current = { of: st, list: keepSame(l.list, pick(st), same) };
    return last.current.list;
  });
}

/** Message of an error from aided, for the person. */
export function errorText(e: unknown): string {
  // The owner's server has no contacts yet (a relay older than them answers 404): said as such, never raw (工单 #42).
  if (contactsUnavailable(e)) return i18n.t("common:contactsUnavailable");
  if (needsUpdate(e)) return i18n.t("common:needsUpdate.text");
  if (e instanceof ConnectError) {
    const r = reasonText(e);
    if (r) return r;
  }
  // Never an internal exception's own text (工单 #223): what was worded for people is said, the rest in a plain
  // sentence, its detail logged.
  const k = errorKind(e);
  if (k.kind === "said") return k.text;
  console.warn("unexpected error", e);
  return i18n.t(k.kind === "unreachable" ? "common:errorUnreachable" : "common:errorUnexpected");
}

/**
 * An error's reason in the owner's language (工单 #60): aided puts a key on the errors it knows (ErrorReason), each
 * said here as common:errors.<key> with its args; one this app has no words for is said as aided worded it.
 */
export function reasonText(e: ConnectError): string | undefined {
  const r = e.findDetails(ErrorReasonSchema)[0];
  if (!r?.reason) return undefined;
  const key = `common:errors.${r.reason}`;
  return i18n.exists(key) ? i18n.t(key as never, { ...r.args, raw: e.rawMessage }) : undefined;
}

/** The error says the owner's server keeps no contacts yet (its relay is older than them). */
export function contactsUnavailable(e: unknown): boolean {
  return e instanceof ConnectError && e.code === Code.Unimplemented && e.rawMessage.startsWith("contacts_unavailable");
}

function saved(key: string, fallback: boolean): boolean {
  try {
    const v = localStorage.getItem(key);
    return v === null ? fallback : v === "1";
  } catch {
    return fallback;
  }
}

export function save(key: string, v: boolean) {
  try {
    localStorage.setItem(key, v ? "1" : "0");
  } catch {
    // Preferences are a convenience; without storage they just don't stick.
  }
}

type SavedView = Pick<UI, "selection" | "sidebar" | "view" | "viewChosen" | "archived" | "collapsed">;
function savedView(): Partial<SavedView> {
  if (location.hash.startsWith("#settings")) return {};
  try {
    const v: Partial<SavedView> = JSON.parse(localStorage.getItem("main-view") ?? "{}");
    const chosen = v.viewChosen === true;
    // The list's column of earlier versions is gone: its place is the sidebar. So are Her's pages.
    const selection = ["list", "her", "progress"].includes(v.selection?.kind as string) ? undefined : v.selection;
    return { selection, sidebar: v.sidebar, view: chosen ? sessionView(v.view) : undefined, viewChosen: chosen, archived: v.archived, collapsed: Array.isArray(v.collapsed) ? v.collapsed : undefined };
  } catch {
    return {};
  }
}

export function AideProvider({ children }: { children: ReactNode }) {
  const world = useWorld();
  // Each part changes only when its own list does: a session's change leaves them all.
  const unreachable = useMemo(() => unreachableMachines(world.machines), [world.machines]);
  const reconnecting = world.down && world.loaded;
  const status = world.down && !world.loaded ? null : world.loaded ? world.status : undefined;
  const data = useMemo<Data>(
    () => ({ status, reconnecting, clients: world.clients, machines: world.machines, projects: world.projects, projectsUnreachable: unreachable, devices: world.devices }),
    [status, reconnecting, world.clients, world.machines, world.projects, unreachable, world.devices],
  );
  const stateLimits = useMemo(() => stateLimitsOf(world.status), [world.status]);
  // The same list while each of its sessions is: a machine heard from again changes none of them.
  const shown = useRef<Session[]>([]);
  const sessions = useMemo(
    () => (shown.current = keepSame(shown.current, withKnownState(world.sessions, world.machines, stateLimits))),
    [world.sessions, world.machines, stateLimits],
  );
  const lastKnown = useMemo(() => {
    const by = new Map(world.sessions.map((s) => [s.sessionId, s]));
    return (id: string) => by.get(id);
  }, [world.sessions]);
  const [ui, setUI] = useState<UI>(() => ({
    selection: { kind: "overview" },
    inspector: saved("inspector", true),
    sidebar: true,
    peek: null,
    view: defaultView(),
    viewChosen: false,
    archived: false,
    collapsed: [],
    searching: false,
    renaming: null,
    searchFor: {},
    sheet: null,
    toast: null,
    upgrading: false,
    ...Object.fromEntries(Object.entries(savedView()).filter(([, v]) => v !== undefined)),
  }));
  // The start page, chosen once from an initialized owner's world, unless something
  // (a notification, a click) chose a page since the window opened.
  const opened = useRef(ui.selection);
  const started = useRef(false);
  useEffect(() => {
    const s = world.status;
    if (started.current || location.hash.startsWith("#settings") || !world.loaded || !s || !(s.initialized || s.machineOnly)) return;
    started.current = true;
    const kind = startPage({ onSession: opened.current.kind === "session" });
    if (kind) setUI((u) => (u.selection === opened.current ? { ...u, selection: { kind } } : u));
  }, [world.loaded, world.status]);
  useEffect(() => {
    if (location.hash.startsWith("#settings")) return;
    try { localStorage.setItem("main-view", JSON.stringify({ selection: ui.selection, sidebar: ui.sidebar, view: ui.view, viewChosen: ui.viewChosen, archived: ui.archived, collapsed: ui.collapsed })); }
    catch { /* Main-window context is optional when storage is unavailable. */ }
  }, [ui.selection, ui.sidebar, ui.view, ui.viewChosen, ui.archived, ui.collapsed]);
  // Only a breakpoint crossed changes it: dragging the window's edge does not draw the app again at every frame (工单 #291 #27).
  const [width, setWidth] = useState(() => widthTier(window.innerWidth));
  useEffect(() => {
    const resize = () => setWidth(widthTier(window.innerWidth));
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  const toastTimer = useRef<ReturnType<typeof setTimeout>>(undefined);

  // Watch brings every change; a step that waits on one (signing in) reads the status at once.
  const refresh = world.refreshStatus;

  const set = useCallback((patch: Partial<UI>) => {
    if (patch.inspector !== undefined) save("inspector", patch.inspector);
    setUI((u) => ({ ...u, ...patch }));
  }, []);

  // What is left of the toast's time while it is held (工单 #291 #34).
  const toastClock = useRef<{ id: number; left: number; at: number; held: boolean } | null>(null);
  const runToast = useCallback((id: number, ms: number) => {
    clearTimeout(toastTimer.current);
    toastClock.current = { id, left: ms, at: Date.now(), held: false };
    toastTimer.current = setTimeout(() => setUI((u) => (u.toast?.id === id ? { ...u, toast: null } : u)), ms);
  }, []);
  const toast = useCallback((text: string, undo?: () => void, tone?: "error") => {
    const id = Date.now();
    setUI((u) => ({ ...u, toast: { text, undo, id, tone } }));
    runToast(id, toastLife(tone, !!undo));
  }, [runToast]);
  const holdToast = useCallback((hold: boolean) => {
    const c = toastClock.current;
    if (!c || c.held === hold) return;
    if (hold) {
      clearTimeout(toastTimer.current);
      c.left -= Date.now() - c.at;
      c.held = true;
    } else runToast(c.id, Math.max(c.left, 2_000)); // a moment to read it once let go
  }, [runToast]);
  const show = useCallback((text: string, undo?: () => void, tone?: "error") => toast(text, undo, tone), [toast]);
  const fail = useCallback((e: unknown) => toast(errorText(e), undefined, "error"), [toast]);

  const run = useCallback(
    async (action: () => Promise<unknown>, done?: string) => {
      try {
        await action();
        if (done) show(done);
        await refresh();
        return true;
      } catch (e) {
        fail(e);
        return false;
      }
    },
    [refresh, show, fail],
  );

  const select = useCallback(
    (id: string, session?: Session) => {
      if (session) world.noteSession(session);
      setUI((u) => ({ ...u, selection: { kind: "session", id } }));
    },
    [world.noteSession],
  );

  const doorbells = useDoorbells(!!world.status?.initialized && !world.status.machineOnly && !world.status.signedOut && !world.status.removed && !world.down, ui.sheet !== null, world.status?.version ?? "");
  const store = useMemo<Store>(
    () => ({
      ...data,
      doorbells,
      sessions,
      lastKnown,
      stateLimits,
      sessionsUnreachable: data.projectsUnreachable,
      sessionsLoaded: world.loaded && world.status !== undefined && (world.status.initialized || world.status.machineOnly),
      moreSessions: world.next !== undefined,
      loadOlderSessions: world.loadOlder,
      workVersion: world.workVersion,
      ...ui,
      width,
      set,
      select,
      noteSession: world.noteSession,
      refresh,
      run,
      show,
      fail,
      holdToast,
    }),
    // loadingOlder: whoever waits for an older page hears that it came or failed, and may ask again.
    [data, doorbells, sessions, lastKnown, stateLimits, world.loaded, world.status, world.next, world.loadingOlder, world.loadOlder, world.noteSession, world.workVersion, ui, width, set, select, refresh, run, show, fail, holdToast],
  );
  // Another one once aided has answered: the first full screen is drawn with it, and shows before what follows (a reader told below is drawn at once).
  const hub = useMemo<Hub>(() => {
    const subs: Hub["subs"] = new Set();
    return { store, subs, subscribe: (f) => (subs.add(f), () => subs.delete(f)) };
  }, [world.loaded]);
  // Told before the window is painted: what reads the store and this change show in one frame.
  useLayoutEffect(() => {
    if (hub.store === store) return;
    hub.store = store;
    hub.subs.forEach((f) => f());
  }, [hub, store]);
  return <Ctx.Provider value={hub}>{children}</Ctx.Provider>;
}

/**
 * The current time, ticking every interval ms (for elapsed times and
 * countdowns). One clock per interval for the whole window, so everything
 * on the same interval changes in the same frame. Ticks fall halfway
 * between wall-clock multiples of interval, so a clock counting whole
 * seconds (elapsedSeconds) moves by exactly one on each, however late a
 * tick comes.
 */
export function useNow(interval = 1000): Date {
  const c = clock(interval);
  return useSyncExternalStore(c.subscribe, c.now);
}

const clocks = new Map<number, { subscribe: (f: () => void) => () => void; now: () => Date }>();

function clock(interval: number) {
  let c = clocks.get(interval);
  if (c) return c;
  const subs = new Set<() => void>();
  let now = new Date();
  let timer: ReturnType<typeof setTimeout> | undefined;
  c = {
    subscribe(f) {
      if (subs.size === 0) {
        now = new Date();
        const next = () => {
          timer = setTimeout(() => {
            now = new Date();
            subs.forEach((g) => g());
            next();
          }, interval - ((Date.now() + interval / 2) % interval));
        };
        next();
      }
      subs.add(f);
      return () => {
        subs.delete(f);
        if (subs.size === 0) clearTimeout(timer);
      };
    },
    now: () => now,
  };
  clocks.set(interval, c);
  return c;
}
