import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { Picker } from "./Picker";
import { useTranslation } from "react-i18next";
import { SessionStatus, type Session } from "@aide/proto/session";
import { codingAgentTitle, displayTitle, searchSessions, sessionFilter, shortTime, updatedDate, type SessionFilter } from "@aide/core";
import { i18n } from "../../shared/i18n";
import { StatusDot } from "./components";
import { Icon } from "./icons";
import { addActions, openAdd } from "./overview/actions";
import { keys } from "./platform";
import { grantLabel, machineName, senderLine } from "./names";
import { useStore, type Store } from "./store";
import { BotFace } from "./bots/BotFace";
import { useRoster } from "./bots/roster";
import { useRooms } from "./bots/Rooms";
import { allBots } from "@aide/core";
import { pickNamed } from "./searchPick";

type Action = { label: string; shortcut: string; run: (st: Store) => void };

/** A bot, a room or a page the palette found by its name (工单 #291 #49). */
type Named = { key: string; label: string; sub?: string; mark: ReactNode; run: (st: Store) => void };

/** The pages the app has, as the sidebar and the account menu open them. */
const pages = (): Named[] => [
  { key: "p:overview", label: i18n.t("common:sidebar.overview"), mark: <Icon name="grid" className="sm" />, run: (st) => st.set({ selection: { kind: "overview" } }) },
  { key: "p:sessions", label: i18n.t("common:accountMenu.sessions"), mark: <Icon name="checklist" className="sm" />, run: (st) => st.set({ selection: { kind: "sessions" } }) },
  { key: "p:held", label: i18n.t("common:accountMenu.held"), mark: <Icon name="bell" className="sm" />, run: (st) => st.set({ selection: { kind: "held" } }) },
  { key: "p:botcomms", label: i18n.t("common:botComms.title"), mark: <Icon name="persons" className="sm" />, run: (st) => st.set({ selection: { kind: "botcomms" } }) },
  { key: "p:devices", label: i18n.t("common:accountMenu.devices"), mark: <Icon name="devices" className="sm" />, run: () => window.aide?.openSettings("machines") },
];

const actions = (): Action[] => [
  ...addActions.map((a) => ({ label: a.label, shortcut: a.shortcut, run: (st: Store) => openAdd(st, a.id) })),
  { label: i18n.t("common:search.openSettings"), shortcut: keys("CmdOrCtrl+,"), run: () => window.aide?.openSettings() },
];

// The ⌘K search palette: find a session by its title, project, grant,
// coding agent or machine, narrowed by its filters; a bot, a room or a page by its name; or run an action.
export function SearchPalette({ leaving = false }: { leaving?: boolean }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<SessionFilter>(() => sessionFilter(st.searchFor));
  const [index, setIndex] = useState(0);
  const list = useRef<HTMLDivElement>(null);

  const text = (s: Session) => [displayTitle(s), s.projectId, grantLabel(st, s), codingAgentTitle(s.agent), machineName(st, s.machineId)].join(" ");
  const found = searchSessions(st.sessions, query, filter, text);
  const sessions = found.slice(0, 100);
  const q = query.trim().toLowerCase();
  const acts = actions().filter((a) => q === "" || a.label.toLowerCase().includes(q));
  // Bots, rooms and pages by their names, once something is typed (工单 #291 #49).
  const bots = pickNamed(allBots(useRoster()), query, (b) => [b.name, b.shortName, codingAgentTitle(b.agent), ...b.personas.map((p) => p.name)]);
  const rooms = pickNamed(useRooms(), query, (r) => [r.name]);
  const named: { group: string; items: Named[] }[] = [
    { group: t("search.bots"), items: bots.map((b) => ({ key: `b:${b.key}`, label: b.name, sub: b.state.word, mark: <BotFace b={b} size={18} still />, run: (st: Store) => st.set({ selection: { kind: "bot", key: b.key } }) })) },
    { group: t("search.rooms"), items: rooms.map((r) => ({ key: `r:${r.hostMachineId}/${r.roomId}`, label: r.name, mark: <Icon name="bubble" className="sm" />, run: (st: Store) => st.set({ selection: { kind: "room", machineId: r.hostMachineId, roomId: r.roomId } }) })) },
    { group: t("search.pages"), items: pickNamed(pages(), query, (p) => [p.label]) },
  ];
  const others = named.flatMap((g) => g.items);
  const count = sessions.length + others.length + acts.length;
  // The result chosen, read out as it changes while the field keeps the keyboard (工单 #291 #49).
  const ids = useId();
  const optionId = (i: number) => `${ids}-o${i}`;

  const close = () => st.set({ searching: false, searchFor: {} });
  const open = (i: number) => {
    const s = sessions[i];
    if (s) {
      // An archived session shows in the list only with archived ones.
      if (s.status === SessionStatus.ARCHIVED) st.set({ archived: true });
      close();
      st.select(s.sessionId);
      return;
    }
    const o = others[i - sessions.length];
    if (o) {
      close();
      o.run(st);
      return;
    }
    const a = acts[i - sessions.length - others.length];
    if (a) {
      close();
      a.run(st);
    }
  };
  // The palette has the keyboard while it is open (but not while an input
  // method composes), from the frame it first shows in: an Escape pressed
  // at once closes it.
  useLayoutEffect(() => {
    // Going (closed, fading out), it no longer takes keys.
    if (leaving) return;
    const h = (e: KeyboardEvent) => {
      if (e.isComposing) return;
      if (e.key === "Escape") close();
      else if (e.key === "ArrowDown" || e.key === "ArrowUp") setIndex(Math.max(0, Math.min(count - 1, index + (e.key === "ArrowDown" ? 1 : -1))));
      else if (e.key === "Enter") open(index);
      else return;
      e.preventDefault();
      e.stopPropagation();
    };
    document.addEventListener("keydown", h, true);
    return () => document.removeEventListener("keydown", h, true);
  });
  useEffect(() => {
    list.current?.querySelector(".pr.on")?.scrollIntoView({ block: "nearest" });
  }, [index]);

  const change = (patch: Partial<SessionFilter>) => {
    setFilter({ ...filter, ...patch });
    setIndex(0);
  };
  const picker = (key: "grant" | "agent" | "project" | "machine", label: string, options: [string, string][]) => (
    <Picker chip size="sm" className={filter[key] ? "set" : ""} label={label} value={filter[key] ?? ""} onChange={(v) => change({ [key]: v })}
      options={[{ value: "", label: t("search.all", { label }) }, ...options.map(([v, l]) => ({ value: v, label: l }))]} />
  );
  const agents = [...new Set(st.sessions.map((s) => s.agent))].sort();
  const projects = [...new Set(st.projects.map((p) => p.projectId))].sort();
  const now = new Date();

  return (
    <>
      <div className={`scrim ${leaving ? "leaving" : ""}`} onClick={close} />
      <div className={`pal ${leaving ? "leaving" : ""}`} inert={leaving} role="dialog" aria-label={t("search.title")}>
        <div className="pal-in">
          <Icon name="search" />
          <input
            autoFocus
            placeholder={t("search.placeholder")}
            aria-label={t("search.title")}
            aria-controls={`${ids}-list`}
            aria-activedescendant={count > 0 ? optionId(Math.min(index, count - 1)) : undefined}
            autoComplete="off"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setIndex(0);
            }}
          />
          <span className="kbd">{t("search.esc")}</span>
        </div>
        <div className="pal-f">
          {picker("grant", t("filter.grant"), st.clients.map((c) => [c.clientId, c.label]))}
          {picker("agent", t("filter.agent"), agents.map((a) => [a, codingAgentTitle(a)]))}
          {picker("project", t("filter.project"), projects.map((p) => [p, p]))}
          {picker("machine", t("filter.machine"), st.machines.map((m) => [m.machineId, m.machineName]))}
          <button
            className={`cb ${filter.archived ? "on" : ""}`}
            role="checkbox"
            aria-checked={filter.archived}
            style={{ marginLeft: 6, fontSize: 12 }}
            onClick={() => change({ archived: !filter.archived })}
          >
            <span className={`chk ${filter.archived ? "on" : ""}`} aria-hidden="true">{filter.archived && <Icon name="check" className="sm" />}</span>
            {t("search.includeArchived")}
          </button>
        </div>
        <div className="pal-r" ref={list} id={`${ids}-list`} role="listbox" aria-label={t("search.results")}>
          {sessions.length > 0 ? (
            <div className="pal-h">{t("search.found", { n: found.length })}</div>
          ) : others.length > 0 ? null : (
            <>
              <div className="pal-h">{t("search.none")}</div>
              <div className="muted" style={{ padding: "4px 10px 10px", fontSize: 12 }}>{t("search.noneHint")}</div>
            </>
          )}
          {sessions.map((s, i) => (
            <Row key={s.sessionId} id={optionId(i)} on={i === index} onPick={() => open(i)} onHover={() => setIndex(i)}>
              <StatusDot s={s} />
              <span className="t">{displayTitle(s)}</span>
              <span className="muted">
                {senderLine(st, s)} · {s.status === SessionStatus.ARCHIVED ? t("search.archived") : shortTime(updatedDate(s), now)}
              </span>
            </Row>
          ))}
          {named.map((g, k) => {
            const from = sessions.length + named.slice(0, k).reduce((n, x) => n + x.items.length, 0);
            return (
              g.items.length > 0 && [
                <div key={`h:${g.group}`} className="pal-h">{g.group}</div>,
                ...g.items.map((o, j) => (
                  <Row key={o.key} id={optionId(from + j)} on={from + j === index} onPick={() => open(from + j)} onHover={() => setIndex(from + j)}>
                    {o.mark}
                    <span className="t">{o.label}</span>
                    {o.sub && <span className="muted">{o.sub}</span>}
                  </Row>
                )),
              ]
            );
          })}
          {acts.length > 0 && <div className="pal-h">{t("search.actions")}</div>}
          {acts.map((a, j) => {
            const i = sessions.length + others.length + j;
            return (
              <Row key={a.label} id={optionId(i)} on={i === index} onPick={() => open(i)} onHover={() => setIndex(i)}>
                <Icon name="bolt" className="sm" />
                <span className="t">{a.label}</span>
                <span className="kbd">{a.shortcut}</span>
              </Row>
            );
          })}
        </div>
        <div className="pal-foot">
          <span>{t("search.select")}</span>
          <span>{t("search.open")}</span>
        </div>
      </div>
    </>
  );
}

function Row({ id, on, onPick, onHover, children }: { id: string; on: boolean; onPick: () => void; onHover: () => void; children: ReactNode }) {
  const last = useRef<{ x: number; y: number } | null>(null);
  return (
    <button
      id={id}
      className={`pr ${on ? "on" : ""}`}
      role="option"
      aria-selected={on}
      tabIndex={-1}
      onClick={onPick}
      onMouseMove={
        on
          ? undefined
          : (e) => {
              const p = last.current;
              last.current = { x: e.clientX, y: e.clientY };
              if (p && (p.x !== e.clientX || p.y !== e.clientY)) onHover();
            }
      }
    >
      {children}
    </button>
  );
}
