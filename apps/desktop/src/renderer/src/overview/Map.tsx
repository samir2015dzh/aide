import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode, type Ref } from "react";
import { Trans, useTranslation } from "react-i18next";
import type { Client, Machine } from "@aide/proto/local";
import { SessionStatus, type Session } from "@aide/proto/session";
import { agoText, codingAgentTitle, codingBotState, createdDate, clientCategory, dateOf, isActive, isAideClient, isFailed, longLived, machineConnections, monthDay, sameDay, todayStats } from "@aide/core";
import { AgentLogo, agentName, kindNamed, Mark, type GrantLook } from "@aide/ui";
import { i18n } from "../../../shared/i18n";
import { GrantFaceAt } from "../components";
import { problemShort, problemsOf, severe } from "../health";
import { Icon } from "../icons";
import { hostOf } from "../sheets/common";
import { useSessions, useStore, useStored, type Store } from "../store";
import { buildProjectSlots, projectKey, type MapProject } from "./projectSlots";

// "Connections": who may use this computer (grants: a personal agent connects only
// while it runs a command, so they are never drawn offline), Aide in the middle, the
// machines, and their projects; each session that is live runs along its
// grant → machine → project path. On a machine only it is this Mac's: the
// grants that cover it, this Mac in the middle, its projects; one that never
// came is drawn faint, and a grant clicked opens a card of what it may do
// here. Drawn on a fixed stage that is scaled to the width, so the lines
// (SVG) and the nodes (HTML) stay together.

const W = 820;
/** Running paths that carry comets at most (工单 #291 #32). */
const MAX_COMETS = 4;
const GAP = 64;
const TOP = 13;
const MAX = 6;
// The projects' column is wide enough for "DSH · work-pc" on one line beside its state (工单 #119), and as tall as
// the grants' on the left: the machines' column sits a little to the left to make the room.
const COL = { g: 24, m: 432, p: 636 };
const WIDTH = { g: 164, m: 168, p: 168 };
const HEIGHT = { g: 42, m: 46, p: 42 };
const HUB = { x: 318, s: 36 };
/**
 * The stage's least height: the hub centred at cy = TOP + (H - TOP) / 2 - 19, its icon (HUB.s each way) and its two
 * lines of label (about 44) under it, 8 to spare: H >= 2 * (HUB.s + 44 + 8 - 19) + TOP, about 151. It was 190, which left
 * a band of nothing above the legend when the columns are short (工单 #140 P22).
 */
const MIN_H = 152;
// A machine only's map: grants, this Mac (the hub), projects.
const ONE = { g: { x: 24, w: 196 }, p: { x: 640, w: 150 }, hub: 410 };

type Kind = "g" | "m" | "p";
type Spot = { key: string; kind: Kind; x: number; y: number; w: number; h: number };
type GrantNode = Spot & { kind: "g"; client: Client };
type MachineNode = Spot & { kind: "m"; machine: Machine };
type ProjectNode = Spot & { kind: "p"; machineId: string; projectId: string; online: boolean; name: string; agent?: string; machineName: string };
type ClusterNode = Spot & { kind: "p"; machineId: string; machineName: string; online: boolean; hasActive: boolean; projects: MapProject[] };
type Extra = Spot & ExtraItem;
type ExtraItem = { key: string; label: string; action?: () => void; open?: () => void };
type Path = { s: Session; keys: string[]; d: string };

/** A session the map shows: a turn in progress, a question open, or a failure. */
export function liveOnMap(s: Session): boolean {
  return s.status !== SessionStatus.ARCHIVED && (isActive(s) || s.status === SessionStatus.WAITING_INPUT || isFailed(s));
}

/** Whether the map draws a session as it did: where it runs, for whom, and its state (not each of its steps). */
const sameOnMap = (a: Session, b: Session) =>
  a.sessionId === b.sessionId && a.status === b.status && isFailed(a) === isFailed(b) &&
  a.createdBy === b.createdBy && a.machineId === b.machineId && a.projectId === b.projectId && a.agent === b.agent;

const grantKey = (id: string) => `g:${id}`;
const machineKey = (id: string) => `m:${id}`;
const curve = (x1: number, y1: number, x2: number, y2: number) => {
  const k = (x2 - x1) * 0.55;
  return `C${x1 + k} ${y1} ${x2 - k} ${y2} ${x2} ${y2}`;
};

/** What of the store the map's layout reads: it is laid out again when these change, not with all the store (工单 #291 #32). */
type LayoutOf = Pick<Store, "machines" | "clients" | "projects" | "set"> & { only: boolean };

/** Lays out the columns around the hub's height, the busiest first, at most MAX a column. */
function layout(st: LayoutOf, live: Session[], pick: string) {
  const only = st.only;
  const count = (k: (s: Session) => string) => {
    const n = new Map<string, number>();
    for (const s of live) n.set(k(s), (n.get(k(s)) ?? 0) + 1);
    return n;
  };
  const byGrant = count((s) => s.createdBy);
  const byMachine = count((s) => s.machineId);
  const byProject = count((s) => projectKey(s.machineId, s.projectId));

  const machines = only ? [] : [...st.machines].sort((a, b) => Number(b.local) - Number(a.local) || Number(b.online) - Number(a.online));
  // The two kinds of agent (所有者 2026-11-22): personal ones on the account's side (the left column); a coding
  // agent on a machine that connects with a grant of its own (DSH on …) is drawn in its machine's node, its
  // sessions starting there, so where it sits says whose it is (工单 #50).
  const homeOf = new Map<string, string>();
  for (const c of st.clients) {
    const k = clientCategory(c, st.machines); // what the owner set wins over the name (工单 #52)
    const m = k.category === "local" ? st.machines.find((x) => x.machineName === k.machine) : undefined;
    if (m && !only) homeOf.set(c.clientId, m.machineId);
  }
  // Aide's own client on a machine (client@…) is no agent (工单 #64): it is not drawn as one.
  const clients = st.clients
    .filter((c) => !c.revoked && !homeOf.has(c.clientId) && !isAideClient(c))
    .sort((a, b) => (byGrant.get(b.clientId) ?? 0) - (byGrant.get(a.clientId) ?? 0));

  const extras: Extra[] = [];
  const column = <T,>(items: T[], kind: Kind, ghost: ExtraItem | null, more: "moreGrants" | "moreMachines") => {
    const shown = items.length > MAX ? items.slice(0, MAX - 1) : items;
    const rest = items.length - shown.length;
    const tail: ExtraItem[] = [];
    if (rest > 0) tail.push({ key: `more:${kind}`, label: i18n.t(`overview:map.${more}`, { count: rest }), open: () => window.aide?.openSettings(kind === "g" ? "grants" : "machines") });
    else if (ghost) tail.push(ghost);
    return { shown, tail };
  };
  const g = column(clients, "g", !only && clients.length < 3 ? { key: "ghost:g", label: i18n.t("overview:map.connectMore"), action: () => st.set({ sheet: { kind: "newGrant" } }) } : null, "moreGrants");
  const m = column(machines, "m", !only && machines.length < 3 ? { key: "ghost:m", label: i18n.t("overview:map.addMachine"), action: () => st.set({ sheet: { kind: "addMachine" } }) } : null, "moreMachines");

  // Projects grouped per machine: active/picked projects stay expanded, while >= 3 idle folders on a machine fold into
  // one cluster card so multiple machines never overflow the stage.
  const built = buildProjectSlots({ machines: only ? st.machines : machines, projects: st.projects, live, only, pick, maxSlots: MAX });
  const pTail: ExtraItem[] = built.overflow.length > 0 ? [{ key: "more:p", label: i18n.t("overview:map.moreProjects", { count: built.overflow.length }) }] : [];

  const rows = Math.max(g.shown.length + g.tail.length, m.shown.length + m.tail.length, built.slots.length + pTail.length, 1);
  // No taller than the hub needs when the columns are short (工单 #140 P22: a band of nothing above the legend): the hub's
  // icon and its two lines of label, centred as below, with the columns' own room otherwise.
  const H = Math.max(MIN_H, rows * GAP + TOP + 44);
  // The hub with its label (about 127 tall, the icon on top) is what sits in the middle.
  const cy = TOP + (H - TOP) / 2 - 19;
  const y = (i: number, n: number) => cy + (i - (n - 1) / 2) * GAP;
  const col = (kind: Kind) => (only && kind !== "m" ? ONE[kind] : { x: COL[kind], w: WIDTH[kind] });
  const spot = (kind: Kind, i: number, n: number) => ({ kind, x: col(kind).x, y: y(i, n), w: col(kind).w, h: HEIGHT[kind] });

  const gn = g.shown.length + g.tail.length;
  const grants: GrantNode[] = g.shown.map((c, i) => ({ ...spot("g", i, gn), kind: "g", key: grantKey(c.clientId), client: c }));
  g.tail.forEach((t, i) => extras.push({ ...spot("g", g.shown.length + i, gn), ...t }));
  const mn = m.shown.length + m.tail.length;
  const machineNodes: MachineNode[] = m.shown.map((x, i) => ({ ...spot("m", i, mn), kind: "m", key: machineKey(x.machineId), machine: x }));
  m.tail.forEach((t, i) => extras.push({ ...spot("m", m.shown.length + i, mn), ...t }));
  const pn = built.slots.length + pTail.length;
  const projectNodes: ProjectNode[] = [];
  const clusterNodes: ClusterNode[] = [];
  built.slots.forEach((slot, i) => {
    const sp = spot("p", i, pn);
    if (slot.kind === "project") projectNodes.push({ ...sp, kind: "p", ...slot.project });
    else clusterNodes.push({ ...sp, kind: "p", key: slot.key, machineId: slot.machineId, machineName: slot.machineName, online: slot.online, hasActive: slot.hasActive, projects: slot.projects });
  });
  pTail.forEach((t, i) => extras.push({ ...spot("p", built.slots.length + i, pn), ...t }));

  const hx = only ? ONE.hub : HUB.x;
  const hub = { x: hx, y: cy, l: hx - HUB.s - 4, r: hx + HUB.s + 4 };
  const at = new Map<string, Spot>([...grants, ...machineNodes, ...projectNodes, ...clusterNodes].map((n) => [n.key, n]));
  const edges: { keys: string[]; d: string; off: boolean }[] = [];
  for (const n of grants) edges.push({ keys: [n.key], off: only && !n.client.lastSeen, d: `M${n.x + n.w} ${n.y} ${curve(n.x + n.w, n.y, hub.l, hub.y)}` });
  for (const n of machineNodes) edges.push({ keys: [n.key], off: !n.machine.online, d: `M${hub.r} ${hub.y} ${curve(hub.r, hub.y, n.x, n.y)}` });
  for (const n of [...projectNodes, ...clusterNodes]) {
    if (only) {
      edges.push({ keys: [n.key], off: !n.online, d: `M${hub.r} ${hub.y} ${curve(hub.r, hub.y, n.x, n.y)}` });
      continue;
    }
    const mm = at.get(machineKey(n.machineId));
    if (mm) edges.push({ keys: [mm.key, n.key], off: !n.online, d: `M${mm.x + mm.w} ${mm.y} ${curve(mm.x + mm.w, mm.y, n.x, n.y)}` });
  }
  const paths: Path[] = [];
  for (const s of live) {
    const b = at.get(machineKey(s.machineId));
    const c = at.get(projectKey(s.machineId, s.projectId));
    // Started by a coding agent on this machine: from its machine to the project.
    if (homeOf.get(s.createdBy) === s.machineId && b && c) {
      paths.push({ s, keys: [b.key, b.key, c.key], d: `M${b.x + b.w} ${b.y} ${curve(b.x + b.w, b.y, c.x, c.y)}` });
      continue;
    }
    const a = at.get(grantKey(s.createdBy));
    if (only && a && c) {
      paths.push({ s, keys: [a.key, c.key], d: `M${a.x + a.w} ${a.y} ${curve(a.x + a.w, a.y, hub.l, hub.y)} L${hub.r} ${hub.y} ${curve(hub.r, hub.y, c.x, c.y)}` });
      continue;
    }
    if (!a || !b || !c) continue;
    const d =
      `M${a.x + a.w} ${a.y} ${curve(a.x + a.w, a.y, hub.l, hub.y)} L${hub.r} ${hub.y} ` +
      `${curve(hub.r, hub.y, b.x, b.y)} L${b.x + b.w} ${b.y} ${curve(b.x + b.w, b.y, c.x, c.y)}`;
    paths.push({ s, keys: [a.key, b.key, c.key], d });
  }
  return { H, hub, grants, machines: machineNodes, projects: projectNodes, clusters: clusterNodes, extras, edges, paths, byGrant, byMachine, byProject, at, homeOf };
}

/** Whether the person asked for less motion, kept up to date as they change it (comets then stand still). */
function useReducedMotion(): boolean {
  const [still, setStill] = useState(() => matchMedia("(prefers-reduced-motion: reduce)").matches);
  useEffect(() => {
    const q = matchMedia("(prefers-reduced-motion: reduce)");
    const on = () => setStill(q.matches);
    q.addEventListener("change", on);
    return () => q.removeEventListener("change", on);
  }, []);
  return still;
}

/** The keys of the nodes a session runs through: its grant, machine and project. */
export function sessionKeys(s: Session): string[] {
  return [grantKey(s.createdBy), machineKey(s.machineId), projectKey(s.machineId, s.projectId)];
}

/**
 * The map; pick is the node the owner clicked (its links stay lit and
 * Working Now narrows to the sessions through it), onPick toggles it ("" for
 * none).
 */
export function LinkMap({ pick, onPick, now }: { pick: string; onPick: (key: string) => void; now: Date }) {
  const { t } = useTranslation("overview");
  const st = useStore();
  const live = useSessions((x) => x.sessions.filter(liveOnMap), sameOnMap);
  const machineOnly = st.status?.machineOnly === true;
  const L = useMemo(
    () => layout({ only: machineOnly, machines: st.machines, clients: st.clients, projects: st.projects, set: st.set }, live, pick),
    [machineOnly, st.machines, st.clients, st.projects, st.set, live, pick],
  );
  const running = live.filter((s) => s.status === SessionStatus.RUNNING || s.status === SessionStatus.PREPARING || s.status === SessionStatus.QUEUED);
  const waiting = live.filter((s) => s.status === SessionStatus.WAITING_INPUT);
  const failed = live.filter(isFailed);
  const offline = st.machines.some((m) => !m.online);
  const only = st.status?.machineOnly === true;
  // A machine only: grants that never came here, and the card of the one picked.
  const unseen = only && L.grants.some((n) => !n.client.lastSeen);

  // Scale the stage to the card's width.
  const box = useRef<HTMLDivElement>(null);
  const [scale, setScale] = useState(1);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setScale(Math.min(1.15, el.clientWidth / W)));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Hovering a node lights what it is linked to; without a hover, the picked node does.
  const [hover, setHover] = useState<string | null>(null);
  const [openCluster, setOpenCluster] = useState<string | null>(null);
  const cluster = L.clusters.find((c) => c.key === openCluster);
  const clusterRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!cluster) return;
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setOpenCluster(null);
    const away = (e: MouseEvent) => {
      const el = e.target as Element;
      if (!clusterRef.current?.contains(el) && !el.closest?.(".lm-node.cluster")) setOpenCluster(null);
    };
    document.addEventListener("keydown", esc);
    document.addEventListener("mousedown", away);
    return () => {
      document.removeEventListener("keydown", esc);
      document.removeEventListener("mousedown", away);
    };
  }, [cluster]);
  const focus = hover ?? openCluster ?? (pick || null);
  const toggle = (key: string) => (setOpenCluster(null), onPick(pick === key ? "" : key));
  // A machine only: a grant's card shows while the pointer rests on it (or
  // on the card), and stays while the grant is picked.
  const [peek, setPeek] = useState<string | null>(null);
  const overCard = useRef(false);
  useEffect(() => {
    if (!only) return;
    if (hover?.startsWith("g:")) {
      const t = setTimeout(() => setPeek(hover), 350);
      return () => clearTimeout(t);
    }
    // A moment to move onto the card.
    const t = setTimeout(() => !overCard.current && setPeek(null), 150);
    return () => clearTimeout(t);
  }, [hover, only]);
  const card = only ? L.grants.find((n) => n.key === (peek ?? pick)) : undefined;
  const cardRef = useRef<HTMLDivElement>(null);
  // Esc, or a click anywhere but the card and the grants, unpicks a grant.
  useEffect(() => {
    if (!pick.startsWith("g:") || !only) return;
    const esc = (e: KeyboardEvent) => e.key === "Escape" && onPick("");
    const away = (e: MouseEvent) => {
      const el = e.target as Element;
      if (!cardRef.current?.contains(el) && !el.closest?.(".lm-node.g")) onPick("");
    };
    document.addEventListener("keydown", esc);
    document.addEventListener("mousedown", away);
    return () => {
      document.removeEventListener("keydown", esc);
      document.removeEventListener("mousedown", away);
    };
  }, [pick, only, onPick]);
  // A grant in focus also shows where it may work: the machines and projects its grant allows.
  const reach = useMemo(() => {
    const c = focus?.startsWith("g:") ? st.clients.find((x) => grantKey(x.clientId) === focus) : undefined;
    if (!c) return null;
    const allows = (scope: string[] | undefined, v: string) => !!scope && (scope.includes("*") || scope.includes(v));
    const keys = new Set<string>();
    for (const n of L.machines) if (allows(c.spec?.machineIds, n.machine.machineId)) keys.add(n.key);
    for (const n of L.projects) if (allows(c.spec?.machineIds, n.machineId) && allows(c.spec?.projectIds, n.projectId)) keys.add(n.key);
    for (const n of L.clusters) if (allows(c.spec?.machineIds, n.machineId) && n.projects.some((p) => allows(c.spec?.projectIds, p.projectId))) keys.add(n.key);
    return keys;
  }, [focus, L, st.clients]);
  const lit = useMemo(() => {
    if (!focus) return null;
    const keys = new Set([focus]);
    for (const p of L.paths) if (p.keys.includes(focus)) p.keys.forEach((k) => keys.add(k));
    for (const e of L.edges) if (e.keys.includes(focus)) e.keys.forEach((k) => keys.add(k));
    reach?.forEach((k) => keys.add(k));
    return keys;
  }, [focus, L, reach]);
  const on = (keys: string[]) => (lit && (keys.includes(focus ?? "") || (lit.size > 1 && keys.every((k) => lit.has(k)))) ? "on" : "");
  const inScope = (keys: string[]) => (reach && keys.every((k) => reach.has(k)) ? "scope" : "");
  const lightNode = (key: string) => (lit?.has(key) ? "on" : "");
  const onPath = (keys: string[]) => (lit && keys.includes(focus ?? "") ? "on" : "");

  // Comets: a dot and its fading tail along each running session's path. At
  // u (0–1, from the document's time) a comet's dots sit at u, u − 0.011, …
  // along it, faded in and out at its ends. Each path is sampled once and
  // each dot gets a track of it, so the compositor moves them, not the page.
  // Made after the map is drawn; the dots stay hidden until then.
  const isRunning = (s: Session) => isActive(s);
  // At most MAX_COMETS running paths carry comets (12 animations each): the rest are lit, still (工单 #291 #32).
  const flying = new Set(L.paths.filter((p) => isRunning(p.s)).slice(0, MAX_COMETS).map((p) => p.s.sessionId));
  const comets = useRef<HTMLDivElement>(null);
  const still = useReducedMotion();
  const flights = L.paths.map((p, i) => (flying.has(p.s.sessionId) ? `${i}:${p.d}` : "")).join("|");
  useEffect(() => {
    if (!comets.current) return;
    const anims: Animation[] = [];
    const now = new Map<string, Track>();
    comets.current.querySelectorAll<HTMLElement>("[data-i]").forEach((g) => {
      const d = L.paths[Number(g.dataset.i)].d;
      const t = now.get(d) ?? tracks.get(d) ?? track(d);
      now.set(d, t);
      const { at, keep, n } = t;
      const dur = Number(g.dataset.dur);
      const o = Number(g.dataset.o);
      g.querySelectorAll<HTMLElement>("i").forEach((c) => {
        const lag = Number(c.dataset.t) * 0.011;
        const base = Number(c.dataset.a);
        if (still) {
          c.style.transform = at(0.62 - o * 0.3 - lag);
          c.style.opacity = String(base);
          return;
        }
        // Where the head is at u, the dot is at u − lag (held at the start before), its opacity the comet's.
        const frames: Keyframe[] = [{ offset: 0, transform: at(0), opacity: 0 }];
        for (const k of keep) if (k / n <= 1 - lag) frames.push({ offset: lag + k / n, transform: at(k / n) });
        frames.push({ offset: 1, transform: at(1 - lag), opacity: 0 });
        for (const [offset, opacity] of [[0.1, base], [0.9, base]]) frames.splice(frames.findIndex((f) => (f.offset as number) > offset), 0, { offset, opacity });
        const a = c.animate(frames, { duration: dur, iterations: Infinity });
        a.startTime = -o * dur; // u = (t / dur + o) % 1
        anims.push(a);
      });
    });
    tracks = now;
    return () => anims.forEach((a) => a.cancel());
  }, [flights, still]);

  // The card floats over the map and what follows it, under its grant (the
  // stage is scaled about its top centre), so the map keeps its height.
  const machineLabel = (id: string, fallback: string) => (st.machines.find((m) => m.machineId === id)?.local ? t("thisMac") : fallback);
  const b = box.current;
  const cardAt = card && b ? { left: b.offsetLeft + b.clientWidth / 2 + (card.x - W / 2) * scale, top: b.offsetTop + (card.y + card.h / 2 + 8) * scale } : null;
  const clusterAt: CSSProperties | null = (() => {
    if (!cluster || !b) return null;
    const left = Math.max(12, b.offsetLeft + b.clientWidth / 2 + (cluster.x - W / 2) * scale - 236);
    const nodeTop = b.offsetTop + (cluster.y - cluster.h / 2) * scale;
    const estH = 44 + Math.min(220, 10 + cluster.projects.reduce((sum, p) => sum + (p.agent ? 48 : 34), 0));
    if (nodeTop - 8 + estH > b.offsetTop + b.clientHeight + 16) return { left, bottom: 12 };
    return { left, top: Math.max(8, nodeTop - 8) };
  })();
  return (
    <div className="lmap-wrap">
    <div className={`lmap ${lit ? "focus" : ""}`}>
      <div className="lmap-top">
        <b>{t("map.title")}</b>
        <Today now={now} running={running.length > 0} />
      </div>
      <div className="lmap-box" ref={box} style={{ height: L.H * scale }}>
        <div className="lmap-stage" style={{ width: W, height: L.H, transform: `scale(${scale})` }}>
          <div
            className={`lmap-aura ${running.length ? "on" : ""}`}
            style={{ left: L.hub.x - HUB.s - 22, top: L.hub.y - HUB.s - 16, width: (HUB.s + 22) * 2, height: (HUB.s + 16) * 2 }}
            aria-hidden="true"
          />
          <svg className="lmap-back" viewBox={`0 0 ${W} ${L.H}`} width={W} height={L.H} aria-hidden="true">
            <defs>
              <linearGradient id="lm-grad-run" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2={W} y2="0">
                <stop offset="0%" stopColor="var(--lm-grad-a)" />
                <stop offset="48%" stopColor="var(--live)" />
                <stop offset="100%" stopColor="var(--lm-grad-b)" />
              </linearGradient>
              <linearGradient id="lm-grad-up" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2={W} y2="0">
                <stop offset="0%" stopColor="var(--lm-up-a)" />
                <stop offset="50%" stopColor="var(--lm-up)" />
                <stop offset="100%" stopColor="var(--lm-up-b)" />
              </linearGradient>
            </defs>
            {L.edges.map((e, i) => (
              <path key={i} className={`lm-edge ${e.off ? "off" : "up"} ${on(e.keys)} ${inScope(e.keys)}`} d={e.d} />
            ))}
            {L.paths.map((p) =>
              isRunning(p.s) ? (
                <path key={`glow:${p.s.sessionId}`} className={`lm-glow ${onPath(p.keys)}`} d={p.d} />
              ) : null,
            )}
            {L.paths.map((p) => (
              <path
                key={p.s.sessionId}
                className={`lm-flow ${isRunning(p.s) ? "run" : p.s.status === SessionStatus.WAITING_INPUT ? "wait" : "fail"} ${onPath(p.keys)}`}
                d={p.d}
              />
            ))}
          </svg>
          <div className="lmap-comets" ref={comets} aria-hidden="true">
            {L.paths.map((p, i) =>
              !flying.has(p.s.sessionId)
                ? null
                : [0, 1].map((j) => (
                    <div key={`${p.s.sessionId}-${j}`} className="lm-comet" style={cometColor(st, p.s)} data-i={i} data-o={j / 2} data-dur={4200 + i * 600}>
                      {[5, 4, 3, 2, 1, 0].map((t) => (
                        <i key={t} data-t={t} data-a={t ? 0.4 - t * 0.07 : 1} style={dot(t)} />
                      ))}
                    </div>
                  )),
            )}
          </div>

          {/* With a node picked, the hub goes back to all: a button then, for the keyboard too (工单 #291 #52). */}
          <div
            className={`lmap-hub ${pick ? "back" : ""}`}
            style={{ left: L.hub.x - HUB.s, top: L.hub.y - HUB.s, width: HUB.s * 2 }}
            title={pick ? t("map.backToAll") : undefined}
            role={pick ? "button" : undefined}
            tabIndex={pick ? 0 : undefined}
            aria-label={pick ? t("map.backToAll") : undefined}
            onClick={() => (setOpenCluster(null), pick && onPick(""))}
            onKeyDown={(e) => pick && (e.key === "Enter" || e.key === " ") && (e.preventDefault(), setOpenCluster(null), onPick(""))}
          >
            {only ? (
              <ThisMacHub />
            ) : (
              <>
                <i className={`lmap-orbit ${running.length ? "on" : ""}`} aria-hidden="true" />
                {/* At work while a task runs through it: the mark turns now and then; idle, it is still (工单 #47). */}
                <div className="lmap-icon" style={{ width: HUB.s * 2, height: HUB.s * 2 }}>
                  <span className={running.length ? "is-working lmap-mark" : "lmap-mark"}>
                    <Mark size={46} />
                  </span>
                </div>
                <b>Aide</b>
                <span className="lmap-enc">
                  <Icon name="lock" className="sm" />
                  {t("map.encrypted")}
                </span>
              </>
            )}
          </div>

          {L.grants.map((n) => (
            <Node
              key={n.key}
              n={n}
              className={`g ${only && !n.client.lastSeen ? "off" : ""} ${lightNode(n.key)}`}
              pinned={pick === n.key}
              label={n.client.label}
              onFocus={setHover}
              onClick={() => toggle(n.key)}
            >
              <GrantIcon c={n.client} />
              <span className="lm-t">
                <b>{agentName(n.client.label)}</b>
                {only && !n.client.lastSeen ? <small>{t("map.notYet")}</small> : <Expiry c={n.client} now={now} local={clientCategory(n.client, st.machines).category === "local"} />}
              </span>
              <Tail online quiet running={runningCount(L.paths, n.key)} />
            </Node>
          ))}
          {L.machines.map((n) => (
            <Node
              key={n.key}
              n={n}
              className={`m ${n.machine.online ? "" : "off"} ${lightNode(n.key)}`}
              label={n.machine.local ? t("thisMac") : n.machine.machineName}
              pinned={pick === n.key}
              onFocus={setHover}
              onClick={() => toggle(n.key)}
              onMenu={() => machineMenu(n.machine)}
            >
              <span className="lm-ic"><Icon name={machineIcon(n.machine)} /></span>
              <span className="lm-t">
                <b>{n.machine.local ? t("thisMac") : n.machine.machineName}</b>
                <span className="lm-agents">
                  {/* Greyed by the one state of it (工单 #56), as the roster and Hand Work To say it: not ready now, or not known. */}
                  {(n.machine.status?.agents ?? []).filter((a) => a.available && !a.hidden).map((a) => {
                    const b = codingBotState(n.machine, a.name, now);
                    return (
                      <span key={a.name} className={st.reconnecting || b?.usable === "yes" ? "" : "out"} title={b ? `${codingAgentTitle(a.name)} · ${b.word}` : codingAgentTitle(a.name)}>
                        <AgentLogo agent={a.name} size={13} />
                      </span>
                    );
                  })}
                  {/* Coding agents of this machine with a grant of their own (DSH on …): drawn here, where they run. */}
                  {st.clients.filter((c) => L.homeOf.get(c.clientId) === n.machine.machineId && !c.revoked).map((c) => (
                    <span key={c.clientId} className="lm-home" title={`${agentName(c.label)} · ${t("map.localAgent")}`}>
                      <GrantIcon c={c} size={13} />
                    </span>
                  ))}
                </span>
              </span>
              <MachineMeta m={n.machine} running={runningCount(L.paths, n.key)} now={now} />
            </Node>
          ))}
          {L.projects.map((n) => (
            <Node
              key={n.key}
              n={n}
              className={`p ${n.online ? "" : "off"} ${lightNode(n.key)}`}
              label={n.name}
              pinned={pick === n.key}
              onFocus={setHover}
              onClick={() => toggle(n.key)}
            >
              <span className="lm-ic">{n.agent ? <AgentLogo agent={n.agent} size={14} /> : <Icon name="folder" />}</span>
              <span className="lm-t">
                <b>{n.name}</b>
                {L.machines.length > 1 && <small title={`${n.agent ? `${codingAgentTitle(n.agent)} · ` : ""}${n.machineName}`}>{n.agent ? `${codingAgentTitle(n.agent)} · ` : ""}{n.machineName}</small>}
              </span>
              <Tail online={n.online} running={runningCount(L.paths, n.key)} />
            </Node>
          ))}
          {L.clusters.map((n) => {
            const title = t(n.hasActive ? "map.otherProjects" : "map.projectsCount", { count: n.projects.length });
            const sep = t("listSeparator");
            const preview = n.projects.slice(0, 2).map((p) => p.name).join(sep) + (n.projects.length > 2 ? "…" : "");
            const fullNames = n.projects.map((p) => p.name).join(sep);
            const isOpen = openCluster === n.key;
            const mName = machineLabel(n.machineId, n.machineName);
            return (
              <Node
                key={n.key}
                n={n}
                className={`p cluster ${n.online ? "" : "off"} ${lightNode(n.key)}`}
                label={`${mName ? `${mName} · ` : ""}${title}`}
                pinned={isOpen}
                expanded={isOpen}
                onFocus={setHover}
                onClick={() => setOpenCluster(isOpen ? null : n.key)}
              >
                <span className="lm-ic"><Icon name="folder" /></span>
                <span className="lm-t">
                  <b>{title}</b>
                  <small title={fullNames}>{preview}</small>
                </span>
                <span className={`lm-chev ${isOpen ? "open" : ""}`} aria-hidden="true">
                  <Icon name="chevD" className="sm" />
                </span>
              </Node>
            );
          })}
          {L.extras.map((n) =>
            n.action ? (
              <button key={n.key} className="lm-node ghost" style={pos(n)} onClick={n.action}>
                + {n.label}
              </button>
            ) : n.open ? (
              // "还有 N 台机器" opens where all of them are listed (工单 #291 #52).
              <button key={n.key} type="button" className="lm-node more" style={pos(n)} onClick={n.open}>{n.label}</button>
            ) : (
              <div key={n.key} className="lm-node more" style={pos(n)}>{n.label}</div>
            ),
          )}

          {/* A question's ping, under its dots (drawn by the compositor, as the comets). */}
          <div className="lmap-pings" aria-hidden="true">
            {L.paths.map((p) => {
              const a = L.at.get(p.keys[0])!;
              return p.s.status === SessionStatus.WAITING_INPUT ? (
                <span key={p.s.sessionId} className={`lm-mark wait ${onPath(p.keys)}`} style={{ left: a.x + a.w, top: a.y }}>
                  <i className="ping" />
                </span>
              ) : null;
            })}
          </div>
          <svg className="lmap-front" viewBox={`0 0 ${W} ${L.H}`} width={W} height={L.H} aria-hidden="true">
            {L.paths.map((p) => {
              const a = L.at.get(p.keys[0])!;
              // The project is the last node: a machine-only path has two (工单 #291 #1).
              const c = L.at.get(p.keys[p.keys.length - 1])!;
              if (p.s.status === SessionStatus.WAITING_INPUT)
                return (
                  <g key={p.s.sessionId} className={`lm-mark wait ${onPath(p.keys)}`}>
                    <circle cx={a.x + a.w} cy={a.y} r={3.5} />
                    <circle cx={c.x} cy={c.y} r={3.5} />
                  </g>
                );
              if (isFailed(p.s))
                return (
                  <g key={p.s.sessionId} className={`lm-mark fail ${onPath(p.keys)}`}>
                    <circle cx={c.x} cy={c.y} r={7} />
                    <text x={c.x} y={c.y + 3.5} textAnchor="middle">!</text>
                  </g>
                );
              return null;
            })}
          </svg>
        </div>
      </div>
      <div className="lmap-foot">
        {running.length > 0 && <span><i className="run" />{t("map.running")}</span>}
        {waiting.length > 0 && <span><i className="wait" />{t("map.waiting")}</span>}
        {failed.length > 0 && <span><i className="fail" />{t("map.failed")}</span>}
        {offline && <span><i className="off" />{t("map.offline")}</span>}
        {unseen && <span><i className="off" />{t("map.notYet")}</span>}
        {live.length > 0 && <span className="hint">{pick ? t("map.hintPicked") : t("map.hintPick")}</span>}
      </div>
    </div>
    {card && cardAt && (
      <ClientCard
        ref={cardRef}
        c={card.client}
        now={now}
        style={cardAt}
        onMouseEnter={() => (overCard.current = true)}
        onMouseLeave={() => {
          overCard.current = false;
          setPeek(null);
        }}
      />
    )}
    {cluster && clusterAt && (
      <ClusterCard
        ref={clusterRef}
        cluster={cluster}
        machineLabel={machineLabel(cluster.machineId, cluster.machineName)}
        pick={pick}
        style={clusterAt}
        onPick={(key) => (setOpenCluster(null), onPick(pick === key ? "" : key))}
        onClose={() => setOpenCluster(null)}
      />
    )}
    </div>
  );
}

function Node({ n, className, pinned, expanded, label, onFocus, onClick, onMenu, children }: {
  n: Spot; className: string; pinned: boolean; expanded?: boolean; label: string; onFocus: (k: string | null) => void; onClick: () => void; onMenu?: () => void; children: ReactNode;
}) {
  return (
    <button
      className={`lm-node ${className} ${pinned ? "pin" : ""}`}
      style={pos(n)}
      aria-label={label}
      aria-pressed={expanded === undefined ? pinned : undefined}
      aria-expanded={expanded}
      onContextMenu={onMenu && ((e) => (e.preventDefault(), onMenu()))}
      onMouseEnter={() => onFocus(n.key)}
      onMouseLeave={() => onFocus(null)}
      onFocus={() => onFocus(n.key)}
      onBlur={() => onFocus(null)}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

/** The map's headline: today's sessions and how they ended; the dot beats while one runs. Today's tokens are Usage's to say (工单 #193). */
function Today({ now, running }: { now: Date; running: boolean }) {
  const { t } = useTranslation("overview");
  const [sessions, done, failed] = useStored((x) => {
    const n = todayStats(x.sessions, now);
    return `${n.sessions} ${n.done} ${n.failed}`;
  }).split(" ").map(Number);
  return (
    <span className={`lmap-pill ${running ? "" : "quiet"}`} role="status" aria-label={t("map.today")}>
      <i />
      <Trans
        t={t}
        i18nKey="map.todayStats"
        count={sessions}
        values={{ done, failed }}
        components={{ b: <b />, bad: <b className={failed ? "bad" : ""} /> }}
      />
    </span>
  );
}

/** A grant's second line: Personal agent, or how soon it expires once that is within a week. */
function Expiry({ c, now, local }: { c: Client; now: Date; local?: boolean }) {
  const { t } = useTranslation("overview");
  const until = dateOf(c.expiresAt);
  const days = until ? Math.ceil((until.getTime() - now.getTime()) / 86_400_000) : Infinity;
  // Its kind, never a guess from how long it lasts: a coding agent on a machine is not a personal agent (工单 #50).
  if (days > 7) return <small>{local ? t("map.localAgent") : t("map.personalAgent")}</small>;
  return <small className="soon">{days <= 0 ? t("map.expiresToday") : t("map.expiresIn", { count: days })}</small>;
}

/** A machine only's hub: this Mac, whether it is online and takes new sessions. */
function ThisMacHub() {
  const { t } = useTranslation("overview");
  const st = useStore();
  const m = st.machines.find((x) => x.local);
  const online = st.status?.relayConnected === true;
  const paused = m?.status?.paused === true;
  // What keeps it from working says so first.
  const p = m ? problemsOf(m)[0] : undefined;
  return (
    <>
      <div className="lmap-icon mac" style={{ width: HUB.s * 2, height: HUB.s * 2 }} onContextMenu={(e) => (e.preventDefault(), m && machineMenu(m))}>
        <Icon name="laptop" />
      </div>
      <b>{t("thisMac")}</b>
      {p ? (
        <span className={severe(p) ? "bad" : "warn"}>
          <i className={`dotc ${severe(p) ? "bad" : "warn"}`} />
          {problemShort(p)}
        </span>
      ) : (
        <span>
          <i className={`dotc ${online && !paused ? "on" : paused ? "warn" : ""}`} />
          {!online ? t("map.offline") : paused ? t("map.paused") : t("map.accepting")}
        </span>
      )}
    </>
  );
}

/** A machine node's last word: what keeps it from working, paused, offline, or how many run. */
function MachineMeta({ m, running, now }: { m: Machine; running: number; now: Date }) {
  const { t } = useTranslation("overview");
  const p = problemsOf(m)[0];
  if (p && m.online) return <small className={`lm-meta ${severe(p) ? "bad" : "warn"}`}>{problemShort(p)}</small>;
  if (m.status?.paused) return <small className="lm-meta">{t("map.paused")}</small>;
  // What its agents are connected to, the same account as its page's (工单 #49): a gap shows as a mark, the rows on hover.
  const c = machineConnections(m, now);
  const gap = m.online && (c.state === "missing" || c.state === "partial");
  return (
    <span className="lm-tail" title={c.summary}>
      {gap && <i className={`lm-gap ${c.state}`} aria-label={c.summary} />}
      <Tail online={m.online} running={running} />
    </span>
  );
}

/**
 * What a grant lets its agent do on this Mac (a machine only), under its
 * node: how much it is trusted, the projects and coding agents it may use
 * here, how long, and what it did here.
 */
function ClientCard({ c, now, style, ref, onMouseEnter, onMouseLeave }: {
  c: Client; now: Date; style: CSSProperties; ref: Ref<HTMLDivElement>; onMouseEnter: () => void; onMouseLeave: () => void;
}) {
  const { t } = useTranslation("overview");
  const st = useStore();
  const until = dateOf(c.expiresAt);
  const seen = dateOf(c.lastSeen);
  const today = st.sessions.filter((s) => s.createdBy === c.clientId && sameDay(createdDate(s), now)).length;
  const projects = c.spec?.projectIds ?? [];
  const agents = c.spec?.agents ?? [];
  const chips = (all: boolean, items: string[], allText: string) =>
    all || items.length === 0 ? <span>{allText}</span> : <span className="lm-chips">{items.map((x) => <em key={x}>{x}</em>)}</span>;
  return (
    <div className="lm-card" ref={ref} style={style} role="dialog" aria-label={agentName(c.label)} onMouseEnter={onMouseEnter} onMouseLeave={onMouseLeave}>
      <div className="lm-card-h">
        <GrantIcon c={c} />
        <b>{agentName(c.label)}</b>
      </div>
      <p className="lm-card-sub">{c.custodian ? t("card.custodian", { host: hostOf(c.custodian) }) : t("card.ownKey")}</p>
      <div className="lm-card-full">
        <Icon name="shield" />
        <span>{t("card.fullAccess")}</span>
      </div>
      <dl className="lm-card-kv">
        <dt>{t("card.projects")}</dt>
        <dd>{chips(projects.includes("*"), projects, t("card.allProjects"))}</dd>
        <dt>{t("card.agents")}</dt>
        <dd>{chips(agents.includes("*"), agents.map(codingAgentTitle), t("card.allAgents"))}</dd>
        <dt>{t("card.expiry")}</dt>
        <dd>{c.herMachineId || longLived(c) ? t("card.noExpiry") : until ? t("card.daysLeft", { count: Math.max(0, Math.ceil((until.getTime() - now.getTime()) / 86_400_000)), date: monthDay(until) }) : "—"}</dd>
        <dt>{t("card.here")}</dt>
        <dd>{seen ? t("card.seen", { count: today, ago: agoText(seen, now) }) : t("map.notYet")}</dd>
      </dl>
      <p className="lm-card-note">{t("card.revokeElsewhere")}</p>
    </div>
  );
}

/** A machine's folded projects, floating beside its cluster node so the map keeps its height. */
function ClusterCard({ cluster, machineLabel, pick, style, ref, onPick, onClose }: {
  cluster: ClusterNode;
  machineLabel: string;
  pick: string;
  style: CSSProperties;
  ref: Ref<HTMLDivElement>;
  onPick: (key: string) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("overview");
  const heading = t(cluster.hasActive ? "map.otherProjects" : "map.projectsCount", { count: cluster.projects.length });
  const label = machineLabel ? `${machineLabel} · ${heading}` : heading;
  return (
    <div className="lm-card lm-cluster-card" ref={ref} style={style} role="dialog" aria-label={label}>
      <div className="lm-cluster-h">
        <b title={label}>{label}</b>
        <button type="button" className="lm-cluster-x" aria-label={t("map.close")} onClick={onClose}>
          <Icon name="x" className="sm" />
        </button>
      </div>
      <div className="lm-cluster-list" role="list">
        {/* The list's item holds the row, so the row stays a button for screen readers (工单 #291 #52). */}
        {cluster.projects.map((p) => (
          <div key={p.key} className="lm-cluster-li" role="listitem">
          <button
            type="button"
            className={`lm-cluster-row ${pick === p.key ? "pin" : ""} ${p.online ? "" : "off"}`}
            onClick={() => onPick(p.key)}
          >
            <span className="lm-ic">{p.agent ? <AgentLogo agent={p.agent} size={14} /> : <Icon name="folder" />}</span>
            <span className="lm-t">
              <b>{p.name}</b>
              {p.agent && <small>{codingAgentTitle(p.agent)}</small>}
            </span>
            <Tail online={p.online} running={0} />
          </button>
          </div>
        ))}
      </div>
    </div>
  );
}

/** A machine node's context menu: its settings (a click on it drills down). */
async function machineMenu(m: Machine) {
  const id = await window.aide?.popupMenu([{ id: "settings", label: i18n.t("overview:map.machineSettings") }]);
  if (id === "settings") window.aide?.openSettings(`machines/${m.machineId}`);
}

/** Offline, or how many of its sessions run now; else online, said, not left to a colour (工单 #43). quiet: say nothing then. */
function Tail({ online, running, quiet }: { online: boolean; running: number; quiet?: boolean }) {
  const { t } = useTranslation("overview");
  if (!online) return <small className="lm-meta">{t("map.offline")}</small>;
  if (!running) return quiet ? null : <small className="lm-meta up"><i className="dotc on" />{t("map.online")}</small>;
  return (
    <span className="lm-badge" aria-label={t("runningCount", { count: running })}>
      <i />
      {running}
    </span>
  );
}

function GrantIcon({ c, size = 26 }: { c: GrantLook; size?: number }) {
  return <GrantFaceAt c={c} size={size} />;
}

/** A comet in the colour of who acts (the grant that started the session), when it has one of its own (工单 #47). */
function cometColor(st: Store, s: Session): CSSProperties | undefined {
  const c = st.clients.find((x) => x.clientId === s.createdBy);
  const k = c ? kindNamed(c.label) : undefined;
  // Too dark to see on the dark map (Grok Bot's near-black): the map's own ink.
  if (!k?.color.startsWith("#") || parseInt(k.color.slice(1, 3), 16) + parseInt(k.color.slice(3, 5), 16) + parseInt(k.color.slice(5, 7), 16) < 120) return undefined;
  return { "--c": k.color } as CSSProperties;
}

const pos = (n: Spot) => ({ left: n.x, top: n.y - n.h / 2, width: n.w, height: n.h });

/**
 * A dot's way along a path of the map's (M, L and C commands) at even speed:
 * at(u) is where it is when it has gone u (0–1) of the length, and keep the
 * steps (of n) where its track must turn for a straight move between them to
 * stay within 0.05 px of the curve.
 */
type Track = { at: (u: number) => string; keep: number[]; n: number };
/** The tracks of the comets on the map now, kept for when it is drawn again. */
let tracks = new Map<string, Track>();

function track(d: string): Track {
  const line: [number, number][] = [];
  for (const [, cmd, args] of d.matchAll(/([MLC])([^MLC]*)/g)) {
    const v = args.trim().split(/\s+/).map(Number);
    if (cmd !== "C") {
      line.push([v[0], v[1]]);
      continue;
    }
    const [x0, y0] = line.at(-1)!;
    for (let j = 1; j <= 48; j++) {
      const t = j / 48;
      const u = 1 - t;
      const b = [u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t];
      line.push([b[0] * x0 + b[1] * v[0] + b[2] * v[2] + b[3] * v[4], b[0] * y0 + b[1] * v[1] + b[2] * v[3] + b[3] * v[5]]);
    }
  }
  const at0 = [0];
  for (let j = 1; j < line.length; j++) at0.push(at0[j - 1] + Math.hypot(line[j][0] - line[j - 1][0], line[j][1] - line[j - 1][1]));
  const len = at0.at(-1)!;
  // Points 1 px apart by length.
  const n = Math.max(24, Math.ceil(len));
  const pts: [number, number][] = [];
  for (let k = 0, j = 1; k <= n; k++) {
    const want = (k / n) * len;
    while (j < line.length - 1 && at0[j] < want) j++;
    const f = at0[j] === at0[j - 1] ? 0 : (want - at0[j - 1]) / (at0[j] - at0[j - 1]);
    pts.push([line[j - 1][0] + (line[j][0] - line[j - 1][0]) * f, line[j - 1][1] + (line[j][1] - line[j - 1][1]) * f]);
  }
  const keep = new Set([0, n]);
  const simplify = (a: number, b: number) => {
    let worst = 0;
    let at = -1;
    for (let k = a + 1; k < b; k++) {
      const f = (k - a) / (b - a);
      const e = Math.hypot(pts[a][0] + (pts[b][0] - pts[a][0]) * f - pts[k][0], pts[a][1] + (pts[b][1] - pts[a][1]) * f - pts[k][1]);
      if (e > worst) [worst, at] = [e, k];
    }
    if (worst <= 0.05) return;
    keep.add(at);
    simplify(a, at);
    simplify(at, b);
  };
  simplify(0, n);
  const at = (u: number) => {
    const f = Math.min(1, Math.max(0, u)) * n;
    const k = Math.min(n - 1, Math.floor(f));
    const x = pts[k][0] + (pts[k + 1][0] - pts[k][0]) * (f - k);
    const y = pts[k][1] + (pts[k + 1][1] - pts[k][1]) * (f - k);
    return `translate(${x.toFixed(2)}px,${y.toFixed(2)}px)`;
  };
  return { at, keep: [...keep].sort((a, b) => a - b), n };
}

/** A comet's dot t (0 its head, 1–5 its tail, smaller; data-a, fainter), centred on where its track puts it. */
const dot = (t: number) => {
  const r = t ? 2.2 - t * 0.3 : 2.6;
  return { left: -r, top: -r, width: r * 2, height: r * 2 };
};

function runningCount(paths: Path[], key: string): number {
  return paths.filter((p) => isActive(p.s) && p.keys.includes(key)).length;
}

function machineIcon(m: Machine): string {
  if (m.local) return "laptop";
  const p = (m.status?.platform ?? "").toLowerCase();
  return p.includes("darwin") || p.includes("mac") ? "mini" : "server";
}
