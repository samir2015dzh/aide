import { useHeldCount } from "./held/HeldMessages";
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type RefObject, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { SessionLink, SessionStatus, type Session } from "@aide/proto/session";
import {
  backgroundChip, backgroundWaiting, unfinishedChip, unfinishedLine, unfinishedShown, bucketTitle, clockText, elapsedSeconds, codingAgentShort, codingAgentTitle, createdDate, dateOf, displayTitle, interruptions, isActive, isArchivable, isDue, isFailed, isPutOff, listTime,
  durationText, pendingUpdates, sessionSections, t as coreT, updatedDate, type SessionBucket, type SessionSection, type SessionView } from "@aide/core";
import { AgentLogo, DeviceFace } from "@aide/ui";
import { i18n } from "../../shared/i18n";
import { UpdateReminder } from "./update";
import { archiveFinished, BulkActions } from "./BulkActions";
import { finishedOf } from "./bulk";
import { continuable, pickMachine } from "./ContinueOn";
import { laterEntry, LaterMark } from "./Later";
import { local } from "./api";
import { forgetNotes } from "./diffNotes";
import { forgetDraft } from "./session/drafts";
import { Glide, growFrom, Thumb, useGoes } from "./glide";
import { Icon } from "./icons";
import { needsYou } from "./overview/Attention";
import { machineTag, manyMachines } from "./machineScope";
import { keys } from "./platform";
import { errorText, useNow, useStore, useStored, type Store } from "./store";
import { ConnectLink, menuKeys, StateText, useStateView } from "./components";
import { SidebarRoster } from "./bots/Bots";
import { machineName, senderName } from "./names";

export function archive(st: Store, s: Session) {
  let kept = false; // the machine kept its worktree: it has changes no turn's snapshot has
  return st.run(async () => {
    kept = (await local.archiveSession({ sessionId: s.sessionId })).session?.workspaceKept ?? false;
  }).then((ok) => {
    if (ok) st.show(i18n.t(kept ? "common:sidebar.archivedKept" : "common:sidebar.archived", { title: displayTitle(s) }), () => unarchive(st, s));
  });
}

export function unarchive(st: Store, s: Session) {
  st.run(() => local.unarchiveSession({ sessionId: s.sessionId }));
}

/** Pins a session to the top of the list, or unpins it (工单 #295): kept by its machine, so every device agrees. */
export function setPinned(st: Store, s: Session, pinned: boolean) {
  st.run(() => local.setSessionPinned({ sessionId: s.sessionId, pinned }));
}

/**
 * A project's group's menu (工单 #292 条目 5), from its ⋯ or a right-click on its header: 归档该项目全部已完成, what finished
 * of the project's sessions (as 归档全部已完成 takes them, bulk.ts), nothing at work or waiting.
 */
export async function projectMenu(st: Store, project: string) {
  const done = finishedOf(st.sessions, project, new Set(interruptions(st.sessions).map((i) => i.session.sessionId)));
  const id = await window.aide?.popupMenu([{ id: "archiveDone", label: i18n.t("common:bulk.projectArchive", { count: done.length }), enabled: done.length > 0 }]);
  if (id === "archiveDone") await archiveFinished(st, done);
}

/**
 * Delete, once confirmed: what goes for good, what stays (the branch), and that a turn in progress is interrupted.
 * With inPlace (工单 #199: the archived conversations' list), how it went is said there, not in a toast: inPlace() once
 * deleted, inPlace(why) when it wasn't.
 */
export function confirmDelete(st: Store, s: Session, inPlace?: (failed?: string) => void) {
  const title = displayTitle(s);
  const message = [
    i18n.t(s.branch ? "common:sessionMenu.deleteMessage" : "common:sessionMenu.deleteMessageNoBranch", { branch: s.branch }),
    isActive(s) ? i18n.t("common:sessionMenu.deleteRunning") : "",
    s.workspaceKept ? i18n.t("common:sessionMenu.deleteKept") : "",
  ].filter(Boolean).join(" ");
  st.set({
    sheet: {
      kind: "confirm",
      title: i18n.t("common:sessionMenu.deleteTitle", { title }),
      message,
      button: i18n.t("common:sessionMenu.deleteButton"),
      run: () => {
        // Its notes and what was being written to it go with it (工单 #297 #35).
        const deleted = local.deleteSession({ sessionId: s.sessionId }).then(() => (forgetNotes(s.sessionId), forgetDraft(`session:${s.sessionId}`)));
        return inPlace ? deleted.then(() => inPlace(), (e) => inPlace(errorText(e))) : deleted;
      },
      done: inPlace ? undefined : i18n.t("common:sessionMenu.deleted", { title }),
    },
  });
}

/**
 * The list as the sidebar shows it, in the owner's view; machines this Mac first, then by name. By status, the
 * running group stays while nothing runs, empty, so it is always there to look at (docs/her-team.md §16).
 */
export function listSections(st: Pick<Store, "sessions" | "view" | "archived" | "machines" | "clients" | "lastKnown">, now: Date): SessionSection[] {
  const machines = [...st.machines].sort((a, b) => Number(b.local) - Number(a.local) || a.machineName.localeCompare(b.machineName)).map((m) => m.machineId);
  return sessionSections(st.sessions, st.view, { archived: st.archived, now, machines, alwaysActive: true, lastKnown: st.lastKnown });
}

export function sectionTitle(st: Store, sec: SessionSection): string {
  if (sec.grouping === "project") return sec.key;
  if (sec.grouping === "agent") return codingAgentTitle(sec.key);
  if (sec.grouping === "machine") return st.machines.find((m) => m.machineId === sec.key)?.local ? i18n.t("overview:thisMac") : machineName(st, sec.key);
  if (sec.grouping === "sender") return sec.key === "owner" ? i18n.t("common:sidebar.sentByYou") : i18n.t("common:sidebar.sentBy", { name: senderName(st, sec.key) });
  return bucketTitle(sec.key as SessionBucket);
}

export function Sidebar() {
  const st = useStore();
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const owner = !st.status?.machineOnly;
  return (
    <aside className="side" aria-label={t("sidebar.label")}>
      <SideNav />
      {/*
        The owner's sidebar is the overview and Bot 通信 at its top (工单 #102, #257), then bots alone (工单 #63): the
        roster, then settings and the account at the foot. Every session, the devices and the Connect guide are in the
        account menu there; each bot's sessions are on its own page. A machine only (no roster) keeps its own sessions here.
      */}
      {owner ? (
        <SidebarRoster />
      ) : (
        <>
          <div className="side-h">
            <span>{t("sidebar.sessions")}</span>
            <ListViewMenu />
          </div>
          <Sessions now={now} />
        </>
      )}
      <UpdateReminder />
      <AccountMenu />
    </aside>
  );
}

/**
 * Every session (the page 全部任务, 工单 #63): the list the sidebar had, as it had it — grouped by the view, archived
 * on request, older ones as the end shows — in a column of its own at the page's left, the session open beside it.
 */
export function TaskColumn() {
  const st = useStore();
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  return (
    <aside className="side tasks-col" aria-label={t("sidebar.sessions")}>
      <div className="side-h drag">
        <span>{t("sidebar.sessions")}</span>
        {/* 工单 #242: what finished, of every session listed (archived ones are not). */}
        <BulkActions sessions={st.sessions} />
        <button className="tb side-new" title={`${t("sidebar.newSession")} ${keys("CmdOrCtrl+N")}`} aria-label={t("sidebar.newSession")} onClick={() => st.set({ sheet: { kind: "newSession" } })}>
          <Icon name="plus" />
        </button>
        <ListViewMenu />
      </div>
      <Sessions now={now} />
    </aside>
  );
}

/** A small ring that turns: something is at work. */
export function Ring({ label, quiet = false }: { label: string; quiet?: boolean }) {
  return (
    <span className={quiet ? "busy quiet" : "busy"} role="img" aria-label={label}>
      <i aria-hidden="true" />
    </span>
  );
}

/**
 * Every session, as the view lays them out (docs/her-team.md §16): grouped, each group collapsible, older ones
 * loaded as the end comes into view; archived ones on request.
 */
export function Sessions({ now }: { now: Date }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const { sessions, view, archived, machines, clients, lastKnown } = st;
  const sections = useMemo(() => listSections({ sessions, view, archived, machines, clients, lastKnown }, now), [sessions, view, archived, machines, clients, lastKnown, now]);
  const total = sections.reduce((n, x) => n + x.sessions.length, 0);
  const list = useRef<HTMLDivElement>(null);
  const end = useRef<HTMLDivElement>(null);
  // The rows get the store as of a click, so a change elsewhere doesn't render them again.
  const latest = useRef(st);
  latest.current = st;
  // Older sessions load as the end of the list comes into view (again after each page, until the list is full or there are no more).
  const { moreSessions, loadOlderSessions } = st;
  useEffect(() => {
    if (!moreSessions || !end.current) return;
    const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && loadOlderSessions(), { root: list.current, rootMargin: "200px" });
    io.observe(end.current);
    return () => io.disconnect();
  }, [moreSessions, loadOlderSessions, sessions]);
  const sel = st.selection;
  // A row on another machine says which, inline (工单 #292 条目 2; the owner, 2026-12-30: this one's own go without).
  const machineOf = (id: string) => {
    if (!manyMachines(machines)) return "";
    const m = machineTag(machines, id);
    return m.local ? "" : m.name;
  };
  const openIn = (sec: SessionSection) => !st.collapsed.includes(`${sec.grouping}:${sec.key}`);
  const order = [JSON.stringify([view, archived]).replaceAll(" ", ""), ...sections.flatMap((sec) => [`${sec.grouping}:${sec.key}`, ...(openIn(sec) ? sec.sessions.map((s) => s.sessionId) : [])])].join(" ");
  return (
    <div className="side-list" ref={list}>
      <Glide of={list} order={order}>
      <div className="side-sessions" role="list" aria-label={t("sidebar.sessions")}>
        {sections.map((sec) => {
          const id = `${sec.grouping}:${sec.key}`;
          const open = openIn(sec);
          return (
            <div key={id} role="group" aria-label={sectionTitle(st, sec)}>
              <GroupHead project={sec.grouping === "project" ? sec.key : undefined}>
                <button
                  className={`grp-h grp-${sec.grouping}-${sec.key} ${open ? "" : "shut"}`}
                  data-glide={id}
                  aria-expanded={open}
                  onClick={() => st.set({ collapsed: open ? [...st.collapsed, id] : st.collapsed.filter((c) => c !== id) })}
                >
                  {sectionTitle(st, sec)}
                  <Icon name="caret" className="sm" />
                </button>
              </GroupHead>
              {open && sec.sessions.length === 0 && <div className="side-none">{t("sidebar.noneNow")}</div>}
              {open && sec.sessions.map((s) => (
                <SessionRow
                  key={s.sessionId}
                  s={s}
                  sel={sel.kind === "session" && sel.id === s.sessionId}
                  sender={senderName(st, s.createdBy)}
                  machine={machineOf(s.machineId)}
                  meta={view.metadata}
                  renaming={st.renaming === s.sessionId}
                  store={latest}
                />
              ))}
            </div>
          );
        })}
        {!st.sessionsLoaded ? null : moreSessions ? (
          <div className="endrow" data-glide="end" ref={end}>{t("sidebar.loadingOlder")}</div>
        ) : total === 0 ? (
          <div className="side-empty">
            <b>{t("sidebar.emptyTitle")}</b>
            {t(st.status?.machineOnly ? "sidebar.emptyMachine" : "sidebar.emptyBody")}
            {!st.status?.machineOnly && <ConnectLink>{t("sidebar.howToConnect")}</ConnectLink>}
          </div>
        ) : (
          <div className="endrow" data-glide="end">
            {t("sidebar.noOlder")}
            {" · "}
            <button className="link" onClick={() => st.set({ archived: !st.archived })}>{t(st.archived ? "sidebar.hideArchived" : "sidebar.showArchived")}</button>
          </div>
        )}
      </div>
      </Glide>
    </div>
  );
}

/** A group's header; a project's has its menu (工单 #292 条目 5): a ⋯ beside it, and a right-click on it. */
function GroupHead({ project, children }: { project?: string; children: ReactNode }) {
  const st = useStore();
  const { t } = useTranslation("common");
  if (project === undefined) return children;
  return (
    <div className="grp-h-row" onContextMenu={(e) => (e.preventDefault(), void projectMenu(st, project))}>
      {children}
      <button className="tb grp-act" title={t("bulk.projectMenu", { project })} aria-label={t("bulk.projectMenu", { project })} aria-haspopup="menu" onClick={() => void projectMenu(st, project)}>
        <Icon name="more" className="sm" />
      </button>
    </div>
  );
}

/**
 * The pages opened every day, first in the sidebar (工单 #102): the overview (⌘1, said on hover) and the Bot 通信 page,
 * each one click from opening the app, never in a menu; what needs the owner counted beside each. A machine only has its
 * overview alone. (任务动态, 并排看板, 团队协作 and 主控工单 went, 工单 #270.)
 */
function SideNav() {
  const st = useStore();
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const waits = useStored((x) => needsYou(x, now).count);
  const items = [
    { id: "overview" as const, icon: "grid", shortcut: keys("CmdOrCtrl+1"), count: waits, updates: st.status?.machineOnly ? 0 : pendingUpdates(st.machines).length },
    ...(st.status?.machineOnly
      ? []
      : [
          { id: "botcomms" as const, icon: "mail", shortcut: "", count: 0, updates: 0 },
        ]),
  ];
  return (
    <nav className="side-nav" aria-label={t("sidebar.nav")}>
      {items.map((it) => {
        const sel = st.selection.kind === it.id;
        return (
          <button key={it.id} className={`nav-i ${sel ? "sel" : ""}`} aria-current={sel || undefined} title={[t(`sidebar.${it.id}`), it.shortcut].filter(Boolean).join(" ")} onClick={() => st.set({ selection: { kind: it.id } })}>
            {sel && <Thumb group="side" className="selbar" />}
            <Icon name={it.icon} />
            <span>{t(`sidebar.${it.id}`)}</span>
            {it.count > 0 && <span className="nav-count cnt-w">{it.count}</span>}
            {/* What can be updated (所有者 2026-12-16, 样式 A): blue, apart from what waits on the owner. */}
            {it.updates > 0 && <span className={`nav-count cnt-u ${it.count > 0 ? "after" : ""}`} aria-label={t("sidebar.updates", { count: it.updates })} role="img">{it.updates}</span>}
          </button>
        );
      })}
    </nav>
  );
}

type AccountItem = { id: "settings" | "account" | "newGrant" | "addMachine" | "connect" | "sessions" | "devices" | "held" | "newSession"; icon: string; shortcut?: string; count?: number } | null;

/**
 * The account menu, from the avatar at the sidebar's foot: it opens upward, as wide as the foot, with what adds
 * something and the settings.
 */
export function AccountMenu() {
  const st = useStore();
  const { t } = useTranslation("common");
  // "key": opened from the keyboard, so the first item is chosen at once, as in a native menu.
  const [open, setOpen] = useState<false | "mouse" | "key">(false);
  const ref = useRef<HTMLDivElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const foot = useRef<HTMLButtonElement>(null);
  useGoes(menu, open);
  const held = useHeldCount(!!st.status && !st.reconnecting);
  // The pages that left the sidebar (工单 #63) are here, beside settings and the account (BotArk: at the foot) — but the
  // overview, at the sidebar's top (工单 #102). A machine only has settings and the account (null: a separator).
  const items: AccountItem[] = st.status?.machineOnly
    ? [
        { id: "settings", icon: "gear", shortcut: keys("CmdOrCtrl+,") },
        { id: "account", icon: "user" },
      ]
    : [
        { id: "sessions", icon: "checklist" },
        { id: "devices", icon: "devices" },
        ...(held > 0 || st.selection.kind === "held" ? [{ id: "held" as const, icon: "bell", count: held }] : []),
        null,
        { id: "newSession", icon: "plus", shortcut: keys("CmdOrCtrl+N") },
        { id: "newGrant", icon: "key", shortcut: keys("Shift+CmdOrCtrl+N") },
        { id: "addMachine", icon: "laptop" },
        { id: "connect", icon: "link" },
        null,
        { id: "settings", icon: "gear", shortcut: keys("CmdOrCtrl+,") },
        { id: "account", icon: "user" },
      ];
  const due = held;
  useEffect(() => {
    if (!open) return;
    (open === "key" ? menu.current?.querySelector<HTMLElement>("[role=menuitem]") : menu.current)?.focus();
    const close = (e: MouseEvent) => ref.current && !ref.current.contains(e.target as Node) && setOpen(false);
    const blur = () => setOpen(false);
    document.addEventListener("mousedown", close);
    window.addEventListener("blur", blur);
    return () => {
      document.removeEventListener("mousedown", close);
      window.removeEventListener("blur", blur);
    };
  }, [open]);
  const choose = (id: NonNullable<AccountItem>["id"]) => {
    setOpen(false);
    if (id === "settings") window.aide?.openSettings();
    else if (id === "account") window.aide?.openSettings("account");
    else if (id === "connect") window.aide?.openSettings("connect");
    else if (id === "devices") window.aide?.openSettings("machines");
    else if (id === "held" || id === "sessions") st.set({ selection: { kind: id } });
    else st.set({ sheet: { kind: id } });
  };
  // The keyboard, as in a native menu: arrows move, Esc closes back to the avatar.
  const onKeyDown = (e: ReactKeyboardEvent) => void menuKeys(e, menu.current, () => setOpen(false), foot.current); // 工单 #291 #47
  return (
    <div className="acct" ref={ref}>
      {open && (
        <div className="vmenu acct-menu" role="menu" aria-label={t("sidebar.account")} tabIndex={-1} ref={menu} onKeyDown={onKeyDown} onMouseLeave={() => menu.current?.focus()}>
          {items.map((it, i) =>
            it ? (
              <button key={it.id} className="mi" role="menuitem" tabIndex={-1} onMouseEnter={(e) => e.currentTarget.focus()} onClick={() => choose(it.id)}>
                <Icon name={it.icon} />
                <span>{t(`accountMenu.${it.id}`)}</span>
                {!!it.count && <span className="nav-count cnt-w">{it.count}</span>}
                {it.shortcut && <span className="kbd">{it.shortcut}</span>}
              </button>
            ) : (
              <div key={i} className="msep" role="separator" />
            ),
          )}
        </div>
      )}
      <button className="side-foot" ref={foot} aria-label={t("sidebar.account")} aria-haspopup="menu" aria-expanded={!!open} onClick={(e) => setOpen(open ? false : e.detail ? "mouse" : "key")}>
        <DeviceFace kind="person" size={32} />
        {/* Something waits for the owner in a page the menu opens: a dot on the avatar. */}
        {due > 0 && <i className="acct-due" aria-label={t("sidebar.attention", { count: due })} role="img" />}
        <span className="who">
          <b>{window.aide?.userName ?? "Aide"}</b>
          <span>
            {/* A dot only when it is worth noticing: not connected. */}
            {!st.status?.relayConnected && <i className="dotc" />}
            {st.status?.relayConnected ? t("sidebar.connected") : t("sidebar.notConnected")}
            {st.machines.length > 0 && <> · {t("sidebar.machinesOnline", { online: st.machines.filter((m) => m.online).length, total: st.machines.length })}</>}
          </span>
        </span>
        <Icon name="chevD" className="sm chev" />
      </button>
    </div>
  );
}

/**
 * A session in the sidebar (docs/her-team.md §16): the coding agent's logo, the title, and one mark (an orange dot
 * while it waits for the owner, a red one when it failed, a ring while it runs); with metadata, who sent the work
 * to which agent, the project and the time. ⋯ in the mark's place on hover; right-click for the native menu.
 */
export const SessionRow = memo(function SessionRow({ s, sel, sender, machine = "", meta, renaming, store }: {
  s: Session; sel: boolean; sender: string; machine?: string; meta: boolean; renaming: boolean; store: RefObject<Store>;
}) {
  const { t } = useTranslation("common");
  const archived = s.status === SessionStatus.ARCHIVED;
  // Where the ⋯ menu opens (under its button), while it is open.
  const [menu, setMenu] = useState<{ x: number; y: number; key: boolean } | null>(null);
  const more = useRef<HTMLButtonElement>(null);
  return (
    <div
      className={`srow has-act ${sel ? "sel" : ""} ${menu ? "menu-open" : ""} ${archived ? "arch" : ""} ${s.status === SessionStatus.WAITING_INPUT && !isPutOff(s) ? "needy" : ""}`}
      role="listitem"
      data-glide={s.sessionId}
      aria-current={sel || undefined}
      tabIndex={0}
      onClick={() => !renaming && store.current.select(s.sessionId)}
      onKeyDown={(e) => !renaming && e.key === "Enter" && store.current.select(s.sessionId)}
      onContextMenu={(e) => {
        e.preventDefault();
        sessionMenu(store.current, s, { x: e.clientX, y: e.clientY });
      }}
    >
      {sel && <Thumb group="tasks" className="selbar" />}
      <span className="slogo"><AgentLogo agent={s.agent} size={16} /></span>
      <div className="smain">
        <div className="sl1">
          {renaming ? <RenameField s={s} store={store} /> : <span className="stitle" title={displayTitle(s)}>{displayTitle(s)}</span>}
          {/* Its machine, when another one (工单 #292 条目 2): in the row, whatever the view shows of it. */}
          {machine && <span className="smach" title={i18n.t("common:machineTag.on", { name: machine })}>{machine}</span>}
          <span className="smeta"><RowMark s={s} /><BackgroundChip s={s} /><UnfinishedChip s={s} /></span>
          <button
            ref={more}
            className="rowact"
            title={t("sessionMenu.more")}
            aria-label={t("sessionMenu.more")}
            aria-haspopup="menu"
            aria-expanded={!!menu}
            onClick={(e) => {
              e.stopPropagation();
              const r = e.currentTarget.getBoundingClientRect();
              setMenu(menu ? null : { x: r.right, y: r.bottom + 4, key: e.detail === 0 });
            }}
          >
            <Icon name="more" className="sm" />
          </button>
          {menu && <RowMenu s={s} at={menu} store={store} back={more.current} onClose={() => setMenu(null)} />}
        </div>
        {meta && (
          <div className="sl2">
            <span className="sl2t">{sender} → {codingAgentShort(s.agent)} · {s.projectId}</span>
            <RowTime s={s} />
          </div>
        )}
      </div>
    </div>
  );
});

/** The session's context menu (native): open, rename, archive, copy its id, delete; the overview's cards have it too (工单 #165). */
export async function sessionMenu(st: Store, s: Session, at?: { x: number; y: number }) {
  const archived = s.status === SessionStatus.ARCHIVED;
  const point = at ?? { x: innerWidth / 2 - 120, y: innerHeight / 3 };
  const later = laterEntry(st, s, () => point);
  const id = await window.aide?.popupMenu([
    { id: "open", label: i18n.t("common:sessionMenu.open") },
    { separator: true },
    { id: "rename", label: i18n.t("common:sessionMenu.rename") },
    ...(continuable(st, s) ? [{ id: "continue", label: i18n.t("common:continueOn.menuItem") + "…" }] : []),
    ...(later ? [{ id: later.id, label: later.label + (later.pick ? "…" : "") }] : []),
    ...(archived ? [] : [{ id: s.pinned ? "unpin" : "pin", label: i18n.t(s.pinned ? "common:sessionMenu.unpin" : "common:sessionMenu.pin") }]),
    { id: archived ? "unarchive" : "archive", label: i18n.t(archived ? "common:sessionMenu.unarchive" : "common:sessionMenu.archive"), enabled: archived || isArchivable(s) },
    { separator: true },
    { id: "copy", label: i18n.t("common:sessionMenu.copyId") },
    { separator: true },
    { id: "delete", label: i18n.t("common:sessionMenu.delete") },
  ]);
  switch (id) {
    case "open":
      return st.select(s.sessionId);
    case "rename":
      return st.set({ renaming: s.sessionId });
    case "archive":
      return archive(st, s);
    case "unarchive":
      return unarchive(st, s);
    case "pin":
    case "unpin":
      return setPinned(st, s, id === "pin");
    case "delete":
      return confirmDelete(st, s);
    case "copy":
      return navigator.clipboard.writeText(s.sessionId);
    case "continue":
      return pickMachine(s, point);
    case later?.id:
      return later?.run();
  }
}

/**
 * A row's ⋯ menu: rename, archive (or unarchive), and delete after a
 * separator. Drawn like the view menu, right-aligned under its button;
 * clicks stay in the menu, not the row. Drawn on the page itself, as PopMenu is: in the row, fixed would place it by the
 * row while that glides.
 */
function RowMenu({ s, at, store, onClose, back }: { s: Session; at: { x: number; y: number; key: boolean }; store: RefObject<Store>; onClose: () => void; back: HTMLElement | null }) {
  const { t } = useTranslation("common");
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<CSSProperties>({ left: -9999, top: at.y });
  useGoes(ref);
  const archived = s.status === SessionStatus.ARCHIVED;
  // A menu beside this one, at the item that opens it.
  const beside = (el: HTMLElement) => ({ x: el.closest(".vmenu")!.getBoundingClientRect().right + 2, y: el.getBoundingClientRect().top - 6, key: at.key, back: back ?? undefined });
  const later = (el?: HTMLElement) => laterEntry(store.current, s, () => beside(el!));
  const entry = later();
  const items: ({ id: string; label: string; run: (el: HTMLElement) => void; disabled?: boolean; danger?: boolean; sub?: boolean } | null)[] = [
    { id: "rename", label: t("sessionMenu.rename"), run: () => store.current.set({ renaming: s.sessionId }) },
    // Continue On (工单 #250): the machines, in a menu beside this one.
    ...(continuable(store.current, s) ? [{ id: "continue", label: t("continueOn.menuItem"), sub: true, run: (el: HTMLElement) => pickMachine(s, beside(el)) }] : []),
    // 稍后再看: the times, in a menu beside this one.
    ...(entry ? [{ id: entry.id, label: entry.label, sub: entry.pick, run: (el: HTMLElement) => later(el)?.run() }] : []),
    // 置顶 (工单 #295), beside archiving.
    ...(archived ? [] : [{ id: s.pinned ? "unpin" : "pin", label: t(s.pinned ? "sessionMenu.unpin" : "sessionMenu.pin"), run: () => setPinned(store.current, s, !s.pinned) }]),
    archived
      ? { id: "unarchive", label: t("sessionMenu.unarchive"), run: () => unarchive(store.current, s) }
      : { id: "archive", label: t("sessionMenu.archive"), run: () => archive(store.current, s), disabled: !isArchivable(s) },
    null,
    { id: "delete", label: t("sessionMenu.delete"), run: () => confirmDelete(store.current, s), danger: true },
  ];
  useLayoutEffect(() => {
    const el = ref.current!;
    const top = at.y + el.offsetHeight > innerHeight - 8 ? at.y - el.offsetHeight - 30 : at.y;
    const left = Math.max(8, at.x - el.offsetWidth);
    setPos({ left, top, transformOrigin: growFrom(el, left, top, at.x, at.y) });
    (at.key ? el.querySelector<HTMLElement>("[role=menuitem]:not(:disabled)") : el)?.focus();
  }, [at]);
  useEffect(() => {
    // Its own button toggles it (on click), so a press there isn't outside.
    const outside = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && !(e.target as Element).closest?.(".rowact[aria-expanded=true]") && onClose();
    document.addEventListener("mousedown", outside);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", outside);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);
  const onKeyDown = (e: ReactKeyboardEvent) => {
    e.stopPropagation();
    // The app's menu keys, Esc back on ⋯ (工单 #291 #47); → opens the one beside.
    if (menuKeys(e, ref.current, onClose, back)) return;
    if (e.key === "ArrowRight" && (document.activeElement as HTMLElement)?.getAttribute("aria-haspopup")) {
      e.preventDefault();
      (document.activeElement as HTMLElement).click();
    }
  };
  return createPortal(
    <div className="vmenu" role="menu" aria-label={t("sessionMenu.more")} tabIndex={-1} ref={ref} style={pos} onClick={(e) => e.stopPropagation()} onKeyDown={onKeyDown} onContextMenu={(e) => e.stopPropagation()}>
      {items.map((it, i) =>
        it ? (
          <button
            key={it.id}
            className={`mi ${it.danger ? "danger" : ""}`}
            role="menuitem"
            tabIndex={-1}
            disabled={it.disabled}
            aria-haspopup={it.sub ? "menu" : undefined}
            onMouseMove={(e) => e.currentTarget.focus()}
            onClick={(e) => {
              const el = e.currentTarget;
              it.run(el);
              onClose();
            }}
          >
            {it.label}
            {it.sub && <Icon name="chevR" className="sm val" />}
          </button>
        ) : (
          <div key={i} className="msep" role="separator" />
        ),
      )}
    </div>,
    document.body,
  );
}

/** A row's title, edited in place: ↩ or leaving the field keeps it, Esc puts it back. */
function RenameField({ s, store }: { s: Session; store: RefObject<Store> }) {
  const { t } = useTranslation("common");
  const [value, setValue] = useState(displayTitle(s));
  const done = useRef(false);
  const finish = (keep: boolean) => {
    if (done.current) return;
    done.current = true;
    const st = store.current;
    st.set({ renaming: null });
    const title = value.trim();
    if (keep && title && title !== displayTitle(s)) st.run(() => local.renameSession({ sessionId: s.sessionId, title }));
  };
  return (
    <input
      className="srename"
      aria-label={t("sessionMenu.renameLabel")}
      autoFocus
      value={value}
      onFocus={(e) => e.currentTarget.select()}
      onChange={(e) => setValue(e.target.value)}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.nativeEvent.isComposing) return;
        if (e.key === "Enter") finish(true);
        else if (e.key === "Escape") finish(false);
      }}
      onBlur={() => finish(true)}
    />
  );
}

/** A row's one mark, its state in words for screen readers; an idle or archived session has none. */
export function RowMark({ s }: { s: Session }) {
  const { t } = useTranslation("common");
  if (isPutOff(s) && !isActive(s)) return <LaterMark s={s} now={new Date()} />;
  if (s.status === SessionStatus.WAITING_INPUT) return <span className="dot-w" role="img" aria-label={t("status.waiting")} />;
  if (isFailed(s)) return <span className="dot-r" role="img" aria-label={t(s.status === SessionStatus.CRASHED ? "status.crashed" : "status.failed")} />;
  // Put off and due (稍后再看): it waits for the owner, nothing else says why.
  if (isDue(s)) return <span className="dot-w" role="img" aria-label={coreT("later.due")} title={coreT("later.due")} />;
  if (s.status === SessionStatus.RUNNING) return <RunningRing s={s} label={t("status.running")} />;
  if (isActive(s)) return <Ring label={t(s.status === SessionStatus.QUEUED ? "status.queued" : "status.preparing")} />;
  // Its machine cannot be read now: say what was last known, and since when (docs/session-states.md).
  if (s.status === SessionStatus.UNSPECIFIED) return <span className="slost"><StateText s={s} /></span>;
  return null;
}

/** Between its turns, the work its agent left running in the background, as a chip (工单 #276): 「后台 · 1」. */
export function BackgroundChip({ s }: { s: Session }) {
  const tasks = backgroundWaiting(s);
  if (tasks.length === 0) return null;
  return (
    <span className="bgchip" title={tasks.join("\n")}>
      <Icon name="clock" />
      {backgroundChip(tasks.length)}
    </span>
  );
}

/**
 * Its last turn ended without its work done (工单 #277), as a chip in the caution's tint: 「未做完」, why in its tooltip.
 * Not for work still running in the background, which the background chip shows and which ends by itself.
 */
export function UnfinishedChip({ s }: { s: Session }) {
  const why = unfinishedShown(s);
  if (why.length === 0) return null;
  return (
    <span className="ufchip" title={why.map(unfinishedLine).join("\n")}>
      <Icon name="warn" />
      {unfinishedChip()}
    </span>
  );
}

/** The second line's right end, under the status: how long a running turn has run, else when the session last changed. */
function RowTime({ s }: { s: Session }) {
  const running = s.status === SessionStatus.RUNNING;
  const now = useNow(running ? 1000 : 30_000);
  const text = running ? clockText(elapsedSeconds(dateOf(s.progress?.turnStartedAt) ?? createdDate(s), now)) : listTime(updatedDate(s), now);
  return (
    <span className="stime">
      {running && <Quiet s={s} />}
      {text}
    </span>
  );
}

/** A running turn's ring: amber, and saying so, once the turn is quiet past the stall limit (docs/session-states.md §3). */
function RunningRing({ s, label }: { s: Session; label: string }) {
  const v = useStateView(s);
  const stalled = v.link === SessionLink.STALLED;
  return <Ring label={stalled ? `${label} · ${coreT("link.quiet", { ago: durationText(v.quietMs) })}` : label} quiet={stalled} />;
}

/** A running turn quiet past the stall limit: for how long, before its clock (docs/session-states.md §3). */
function Quiet({ s }: { s: Session }) {
  const v = useStateView(s);
  if (v.link !== SessionLink.STALLED) return null;
  return <span className="squiet">{coreT("link.quiet", { ago: durationText(v.quietMs) })} · </span>;
}

type ViewPane = "group" | "sort" | "show";
type ViewChoice = { label: string; on: boolean; role: "menuitemradio" | "menuitemcheckbox"; patch: Partial<SessionView> } | null;

/**
 * The list's view menu, by "Sessions": grouping, sorting by last activity
 * and whether rows show their metadata, each a submenu. Drawn like the
 * account menu but opaque, over the list; the keyboard works as in a native
 * menu (→ opens a submenu, ← and Esc go back). Rows follow the mouse only as
 * it moves, so a menu opening under a resting pointer keeps the keyboard's choice.
 */
export function ListViewMenu() {
  const st = useStore();
  const { t } = useTranslation("common");
  const v = st.view;
  const [open, setOpen] = useState<false | "mouse" | "key">(false);
  const [pane, setPane] = useState<{ id: ViewPane; key: boolean } | null>(null);
  const [at, setAt] = useState({ x: 0, y: 0, sx: 0, sy: 0 });
  const btn = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const sub = useRef<HTMLDivElement>(null);
  useGoes(menu, open);
  useGoes(sub, open && pane?.id);
  const close = (back: boolean) => {
    setOpen(false);
    setPane(null);
    if (back) btn.current?.focus();
  };
  useEffect(() => {
    if (!open) return;
    (open === "key" ? menu.current?.querySelector<HTMLElement>("[role=menuitem]") : menu.current)?.focus();
    const outside = (e: MouseEvent) => ![btn, menu, sub].some((r) => r.current?.contains(e.target as Node)) && close(false);
    const blur = () => close(false);
    document.addEventListener("mousedown", outside);
    window.addEventListener("blur", blur);
    return () => {
      document.removeEventListener("mousedown", outside);
      window.removeEventListener("blur", blur);
    };
  }, [open]);
  // The submenu beside its row, on the left when there's no room on the right; from the keyboard its first item takes focus.
  useLayoutEffect(() => {
    if (!pane || !menu.current || !sub.current) return;
    const m = menu.current.getBoundingClientRect();
    const r = menu.current.querySelector(`[data-pane=${pane.id}]`)!.getBoundingClientRect();
    const w = sub.current.offsetWidth;
    setAt((a) => ({ ...a, sx: m.right + w + 4 > innerWidth ? m.left - w - 2 : m.right + 2, sy: r.top - 5 }));
    if (pane.key) sub.current.querySelector<HTMLElement>("[role^=menuitem]")?.focus();
  }, [pane]);
  const toggle = (e: { detail: number }) => {
    if (open) return close(false);
    const r = btn.current!.getBoundingClientRect();
    // Right-aligned to the button, so it opens leftward, over the sidebar.
    setAt({ x: innerWidth - r.right, y: r.bottom + 4, sx: 0, sy: 0 });
    setOpen(e.detail ? "mouse" : "key");
  };
  const choose = (patch: Partial<SessionView>) => {
    st.set({ view: { ...v, ...patch }, viewChosen: true });
    close(true);
  };
  const groups = { sender: t("listView.bySender"), status: t("listView.byStatus"), date: t("listView.byDate"), project: t("listView.byProject"), agent: t("listView.byAgent"), machine: t("listView.byMachine") };
  const panes: { id: ViewPane; label: string; value: string }[] = [
    { id: "group", label: t("listView.group"), value: groups[v.group] },
    { id: "sort", label: t("listView.sort"), value: t(v.newestFirst ? "listView.newestFirst" : "listView.oldestFirst") },
    { id: "show", label: t("listView.show"), value: t(v.metadata ? "listView.metadata" : "listView.titleOnly") },
  ];
  const choices: Record<ViewPane, ViewChoice[]> = {
    group: (Object.keys(groups) as SessionView["group"][]).map((g) => ({ label: groups[g], on: v.group === g, role: "menuitemradio", patch: { group: g } })),
    sort: [
      { label: t("listView.lastActive"), on: true, role: "menuitemradio", patch: {} },
      null,
      { label: t("listView.newestFirst"), on: v.newestFirst, role: "menuitemradio", patch: { newestFirst: true } },
      { label: t("listView.oldestFirst"), on: !v.newestFirst, role: "menuitemradio", patch: { newestFirst: false } },
    ],
    show: [{ label: t("listView.metadata"), on: v.metadata, role: "menuitemcheckbox", patch: { metadata: !v.metadata } }],
  };
  // The app's menu keys (工单 #291 #47); → opens a pane, ← and Esc in one go back to its row.
  const onMenuKey = (e: ReactKeyboardEvent) => {
    const id = (document.activeElement as HTMLElement | null)?.dataset.pane as ViewPane | undefined;
    if (id && (e.key === "ArrowRight" || e.key === "Enter" || e.key === " ")) {
      e.preventDefault();
      setPane({ id, key: true });
    } else if (menuKeys(e, menu.current, () => close(false), btn.current) && e.key !== "Escape" && e.key !== "Tab") setPane(null);
  };
  const onSubKey = (e: ReactKeyboardEvent) => {
    e.stopPropagation();
    if (e.key === "ArrowLeft" || e.key === "Escape") {
      e.preventDefault();
      const id = pane?.id;
      setPane(null);
      menu.current?.querySelector<HTMLElement>(`[data-pane=${id}]`)?.focus();
    } else menuKeys(e, sub.current, () => close(false), btn.current);
  };
  return (
    <>
      <button ref={btn} className={`tb ${open ? "on" : ""}`} title={t("listView.title")} aria-label={t("listView.title")} aria-haspopup="menu" aria-expanded={!!open} onClick={toggle}>
        <Icon name="filter" />
      </button>
      {/* On the page itself, as PopMenu is: in the column, fixed would place them by it while it slides in. */}
      {open &&
        createPortal(
          <>
            <div className="vmenu" role="menu" aria-label={t("listView.title")} tabIndex={-1} ref={menu} style={{ right: at.x, top: at.y, transformOrigin: "100% 0" }} onKeyDown={onMenuKey}>
              {panes.map((p) => (
                <button
                  key={p.id}
                  className={`mi ${pane?.id === p.id ? "open" : ""}`}
                  role="menuitem"
                  aria-haspopup="menu"
                  aria-expanded={pane?.id === p.id}
                  tabIndex={-1}
                  data-pane={p.id}
                  onMouseMove={(e) => document.activeElement !== e.currentTarget && (e.currentTarget.focus(), setPane({ id: p.id, key: false }))}
                  onClick={() => setPane({ id: p.id, key: false })}
                >
                  <span>{p.label}</span>
                  <span className="val">{p.value}</span>
                  <Icon name="chevR" className="sm" />
                </button>
              ))}
            </div>
          {pane && (
            <div className="vmenu" role="menu" aria-label={panes.find((p) => p.id === pane.id)!.label} tabIndex={-1} ref={sub} style={{ left: at.sx, top: at.sy, transformOrigin: "0 14px" }} onKeyDown={onSubKey}>
              {choices[pane.id].map((c, i) =>
                c ? (
                  <button key={c.label} className="mi" role={c.role} aria-checked={c.on} tabIndex={-1} onMouseMove={(e) => e.currentTarget.focus()} onClick={() => choose(c.patch)}>
                    <span className="ck">{c.on && <Icon name="check" className="sm" />}</span>
                    <span>{c.label}</span>
                  </button>
                ) : (
                  <div key={i} className="msep" role="separator" />
                ),
              )}
            </div>
          )}
          </>,
          document.body,
        )}
    </>
  );
}
