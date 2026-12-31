import { shortPath } from "./agentPath";
import { lines } from "./connectGuideLogic";
import { missingAction, missingAgents } from "./missingAgents";
import { needsUpdate } from "./skew";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { AgentSpeed, Workspace } from "@aide/proto/identity";
import { AgentAccountSignIn, AgentProblem, type ACPRegistryEntry, type AgentAccount, type AgentStatus } from "@aide/proto/machine";
import type { Machine, Project } from "@aide/proto/local";
import { withCatalogModels, agentEntry, agoText, checkFailureText, codingAgentIds, codingBotState, codingAgentTitle, dshAgent, modeLabel, modelChoices, modelTitle, projectIdFromFolder, projectTitle, sameFolder, type ConnRow, type MachineConnections } from "@aide/core";
import { AgentLogo, AgentTile, Mark } from "@aide/ui";
import type { TerminalCommand } from "../../shared/bridge";
import { freshModels, useRecheckAgents } from "./agents";
import { autoResumedAt, pauseOf, usageResetAt } from "./agentPause";
import { local } from "./api";
import { ClaudeLogin, claudeLoginWaiting, ConnPartsLine, ConnRowView, SignedInAccount } from "./Connections";
import { More, Unfold } from "./Fold";
import { presenceDot } from "./presence";
import { signsInFromAide } from "./relogin";
import { Icon } from "./icons";
import { ConfirmAsk, ConfirmInline } from "./ConfirmInline";
import { errorText, useNow, useStore, type Store } from "./store";
import { i18n } from "../../shared/i18n";
import { catalogScope, catalogSource } from "./plainWords";

// A machine's coding agents, as the first run's "Check and Manage Available
// Agents" shows them and settings' machine page too: every coding agent
// Aide supports, what the machine has of each (version, logged in), and
// each installed one opening its page (AgentPage): the model its sessions run
// with (Claude Code and Codex) and the projects it may work in. A project is
// one folder; it lists the agents it is for (none: all of them).

/** The projects agent may work in. */
export const projectsFor = (projects: Project[], agent: string) => projects.filter((p) => p.agents.length === 0 || p.agents.includes(agent));

/** What its check found of its sign-in; one that cannot tell (an ACP agent's shows only in a session) is not called signed out. */
const signIn = (a: AgentStatus) => (a.loggedIn ? "prepare.signedIn" : a.loginUnconfirmed ? "prepare.unconfirmed" : "prepare.notSignedIn");
/** Tasks can go to it: signed in, or its sign-in not confirmed (工单 #112: an ACP agent's shows only in a session). */
export const ready = (a: AgentStatus) => a.available && (a.loggedIn || a.loginUnconfirmed);

/** Found (or its app is), but it can't run: it says why rather than counting as not installed. */
export const broken = (a: AgentStatus) => !a.available && !a.checking && a.problem !== AgentProblem.UNSPECIFIED && a.problem !== AgentProblem.NOT_FOUND;

/**
 * Why a broken agent can't run, and what to do; with what that rests on (工单 #201, as a sign-in's 工单 #180-B): when
 * its last check failed, what it found, and how many checks in a row.
 */
export function whyBroken(a: AgentStatus, t: TFunction<"firstrun">, now = new Date()): string {
  const why = whyBrokenOnly(a, t);
  const f = a.lastFailure;
  if (!f) return why;
  // The failure's own words, when they say more than the reason above (a check with no answer: how long it waited).
  const own = f.reason && !why.includes(f.reason) ? f.reason : "";
  return `${why} ${checkFailureText({ ...a, lastFailure: { ...f, reason: own } }, now) ?? ""}`.trim();
}

function whyBrokenOnly(a: AgentStatus, t: TFunction<"firstrun">): string {
  const v = { agent: codingAgentTitle(a.name), binary: shortPath(a.binary), detail: a.detail };
  switch (a.problem) {
    case AgentProblem.APP_WITHOUT_CLI:
      return t("prepare.why.appWithoutCli", { ...v, app: a.detail.replace(/\.app$/, "") });
    case AgentProblem.NO_PROCESSES:
      return t("prepare.why.noProcesses", v);
    case AgentProblem.TIMED_OUT:
      return t("prepare.why.timedOut", v);
    case AgentProblem.MISSING_RUNTIME:
      return t("prepare.why.missingRuntime", { ...v, runtime: a.detail });
    default:
      return t("prepare.why.failed", v);
  }
}

/** A broken agent's state in a few words: its CLI is missing, or it can't run. */
function BrokenState({ a }: { a: AgentStatus }) {
  const { t } = useTranslation("firstrun");
  const cli = a.problem === AgentProblem.APP_WITHOUT_CLI;
  // A check with no answer is not a program that fails (工单 #175): said apart.
  const silent = a.problem === AgentProblem.TIMED_OUT;
  return (
    <span className={cli || silent ? "warn" : "bad"}>
      <i />
      {t(cli ? "prepare.needsCli" : silent ? "prepare.noAnswer" : "prepare.cannotRun")}
    </span>
  );
}

/** A connection row says more than its entry's state and when it was checked: a note, what it lacks, or a fix here. */
function adds(r: ConnRow, m: Machine): boolean {
  if (r.note || r.lacks) return true;
  switch (r.fix) {
    case "prepareBridge":
    case "installBridge":
    case "reinstallBridge":
    case "claudeCLI":
    case "claudeLogin":
    case "agentLogin":
      return true;
    case "signIn":
      return r.id === "claude-desktop" && m.local;
    default:
      return false;
  }
}

/** Claude Code and Codex first, then the order Aide lists them in. */
const order = (name: string) => codingAgentIds.indexOf(name);

/**
 * A machine's agents sorted out: installed (ready first), still being checked
 * (not known yet), not installed; searching while none is known yet, and
 * known once the machine has said which it has.
 */
export function sortAgents(agents: AgentStatus[] | undefined) {
  // The ones the owner hid (SetAgentHidden) are left out of every group, and listed apart to be shown again.
  const shown = (agents ?? []).filter((a) => !a.hidden);
  const hidden = (agents ?? []).filter((a) => a.hidden).sort((a, b) => order(a.name) - order(b.name));
  const installed = shown.filter((a) => a.available).sort((a, b) => Number(ready(b)) - Number(ready(a)) || order(a.name) - order(b.name));
  const troubled = shown.filter(broken).sort((a, b) => order(a.name) - order(b.name));
  const checking = shown.filter((a) => a.checking && !a.available).sort((a, b) => order(a.name) - order(b.name));
  const listed = (id: string) => [...installed, ...troubled, ...checking, ...hidden].some((a) => a.name === id);
  const missing = codingAgentIds.filter((id) => !listed(id));
  return { installed, troubled, checking, missing, hidden, searching: !agents || (installed.length === 0 && checking.length > 0), known: !!agents?.length };
}

/**
 * The list: one row per installed agent, opening its page (onOpen), the ones
 * being checked, then the ones not installed; until the machine says which
 * it has, unknown instead. Projects none of the installed agents may use
 * (theirs is gone, or not known yet) follow, so they can still be removed.
 */
export function AgentList({ m, agents, unknown, onOpen, connections }: { m: Machine; agents: ReturnType<typeof sortAgents>; unknown?: ReactNode; onOpen: (agent: string) => void; connections?: MachineConnections }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  const projects = st.projects.filter((p) => p.machineId === m.machineId);
  const { installed, troubled, checking, missing, hidden, known } = agents;
  const [missingOpen, setMissingOpen] = useState<string>();
  const others = projects.filter((p) => !installed.some((a) => projectsFor([p], a.name).length > 0));
  const othersTitle = known ? t("prepare.otherProjects") : t("prepare.allProjects");
  // With the machine's connections (工单 #53, the machine page), each agent is one entry: its one state is the
  // connections' (stale or out of reach: unknown), and its connection rows (Claude Desktop and the command line, DSH's
  // bridge plugin) are details under it, not a second list.
  const entry = (name: string) => (connections ? agentEntry(connections, name) : undefined);
  const recheck = () => void local.checkAgents({ machineId: m.local ? "" : m.machineId, onPurpose: true }).catch(() => {});
  const details = (name: string, why = false) => {
    const e = entry(name);
    // An agent that can't run says why in its own words above (whyBroken): its one row doesn't say it again. Claude's
    // command line alone is its one row too (工单 #193): the entry's state above is its state.
    const rows = why && e?.rows.length === 1 ? [{ ...e.rows[0], lacks: undefined }] : e?.rows;
    if (!e || !rows) return null;
    const bare = rows.length === 1;
    // A bare row with nothing but when it was checked adds nothing to the entry (工单 #193): not shown.
    if (bare && !adds(rows[0], m)) return null;
    // Its parts all signed in as the entry says, adding nothing but their versions (工单 #196): one quiet line.
    const signedIn = e.main.beyond !== undefined;
    if (!bare && signedIn && rows.every((r) => r.beyond !== undefined && !r.note && !r.lacks && !r.fix)) {
      return (
        <div className="ag-conn">
          <ConnPartsLine rows={rows} />
        </div>
      );
    }
    return (
      <div className="ag-conn">
        {/* When the machine checked them, once for the entry: on its last row. */}
        {rows.map((r, i) => (
          <ConnRowView key={r.id} r={r} m={m} recheck={recheck} logo={false} bare={bare} part when={i === rows.length - 1} signedIn={signedIn} />
        ))}
      </div>
    );
  };
  // Its one state in the words every page uses (工单 #56: the roster, Hand Work To, the counts, the map).
  const stateOf = (name: string) => {
    const b = connections ? codingBotState(m, name, new Date(), connections) : undefined;
    return b ? (
      <span className="conn-state ag-state" data-state={b.state} title={b.line}>
        <i className={`dotc ${presenceDot(b.presence)}`} />
        {b.word}
      </span>
    ) : null;
  };
  return (
    <>
      <DuplicateProjects projects={projects} />
      <div className="ag-list" role="list" aria-label={t("prepare.agents")}>
        {!known && unknown}
        {installed.map((a) => {
          const set = defaultsText(a, t);
          return (
            <div key={a.name} className="ag" role="listitem" aria-label={codingAgentTitle(a.name)} title={a.detail || undefined}>
              <button className="ag-head" onClick={() => onOpen(a.name)}>
                <AgentTile agent={a.name} size={32} />
                <span className="ag-text">
                  <b>{codingAgentTitle(a.name)}</b>
                  <span className="ag-sub">
                    {/* With the connections, the version is in its state's words ("已登录 · 2.1.330"): not said twice. */}
                    {a.version && !entry(a.name) && <span className="mono">{a.version}</span>}
                    {stateOf(a.name) ?? (
                      <span className={a.loggedIn ? "ok" : "warn"}>
                        <i />
                        {t(signIn(a))}
                      </span>
                    )}
                    <PausedTag a={a} />
                    {/* The account it is signed in to, or that it names none (工单 #238), and its usage: with several
                        accounts each is on its own line below (工单 #294), the one in use among them, so not here too. */}
                    {!several(a) && signsInFromAide(a) && (a.loggedIn || a.loginUnconfirmed) && <span className={a.signedInAs ? "mono" : "muted"}>{a.signedInAs || t("prepare.accountUnsaid")}</span>}
                    <span>{projectsFor(projects, a.name).length > 0 ? t("prepare.projects", { count: projectsFor(projects, a.name).length }) : t("prepare.noProjects")}</span>
                    {set && <span>{set}</span>}
                    {/* Claude Code's reading (#86), and Codex's once a check asked it (#143): whichever the machine sends. */}
                    {!several(a) && usageText(a, t) && <span className="mono ag-usage" title={usageWhy(a) || undefined}>{usageText(a, t)}</span>}
                  </span>
                  {/* Which program was found and answered: what tells an installed agent from one uninstalled elsewhere. */}
                  {a.binary && (
                    <span className="mono ag-path" title={a.binary}>
                      {shortPath(a.binary)}
                    </span>
                  )}
                </span>
                <Icon name="chevR" className="ag-chev" />
              </button>
              {/* Every account it has here, with its name and usage (工单 #294). */}
              <AccountUsageList a={a} />
              {details(a.name)}
            </div>
          );
        })}
        {troubled.map((a) => (
          <div key={a.name} className="ag" role="listitem" aria-label={codingAgentTitle(a.name)}>
            <button className="ag-head" onClick={() => onOpen(a.name)}>
              <AgentTile agent={a.name} size={32} />
              <span className="ag-text">
                <b>{codingAgentTitle(a.name)}</b>
                <span className="ag-sub">
                  {stateOf(a.name) ?? <BrokenState a={a} />}
                  <PausedTag a={a} />
                  {projectsFor(projects, a.name).length > 0 && <span>{t("prepare.projects", { count: projectsFor(projects, a.name).length })}</span>}
                </span>
                {(entry(a.name)?.rows.length ?? 0) <= 1 && <span className="ag-why">{whyBroken(a, t)}</span>}
              </span>
              <Icon name="chevR" className="ag-chev" />
            </button>
            {details(a.name, true)}
          </div>
        ))}
        {checking.map((a) => (
          <div key={a.name} className="ag" role="listitem" aria-label={codingAgentTitle(a.name)}>
            <div className="ag-head">
              <AgentTile agent={a.name} size={32} />
              <span className="ag-text">
                <b>{codingAgentTitle(a.name)}</b>
                <span className="ag-sub">
                  <span className="ag-checking">
                    <Mark size={11} variant="seq" />
                    {t("prepare.checking")}
                  </span>
                </span>
              </span>
            </div>
          </div>
        ))}
      </div>
      {others.length > 0 && (
        <>
          <div className="ag-group">{othersTitle}</div>
          <div className="ag-prjs" role="list" aria-label={othersTitle}>
            {others.map((x) => (
              <ProjectRow key={x.projectId} p={x} />
            ))}
          </div>
        </>
      )}
      {hidden.length > 0 && (
        <p className="ag-note" role="note">
          {t("prepare.hiddenList", { count: hidden.length })}{" "}
          {hidden.map((a, i) => (
            <span key={a.name}>
              {i > 0 && " · "}
              {codingAgentTitle(a.name)}{" "}
              <button className="link" onClick={() => void st.run(() => local.setAgentHidden({ machineId: m.machineId, agent: a.name, hidden: false }))}>
                {t("prepare.show")}
              </button>
            </span>
          ))}
        </p>
      )}
      {known && missing.length > 0 && (
        <>
          <div className="ag-group">{t("prepare.notInstalled")}</div>
          <div className="ag-missing" role="list" aria-label={t("prepare.missing")}>
            {/* Every row does something (工单 #180 A): a Connect guide line opens it, any other says in place what to do. */}
            {missing.map((name) => {
              const act = missingAction(name, lines);
              const guide = act && "guide" in act;
              return (
                <div key={name} role="listitem" aria-label={codingAgentTitle(name)}>
                  <button
                    type="button"
                    className="ag-miss"
                    aria-expanded={guide ? undefined : missingOpen === name}
                    title={guide ? t("prepare.howToConnect") : t("prepare.missingHow", { agent: codingAgentTitle(name) })}
                    onClick={() => (guide ? window.aide?.openSettings(`connect/${name}`) : setMissingOpen(missingOpen === name ? undefined : name))}
                  >
                    <AgentLogo agent={name} size={16} />
                    <span>{codingAgentTitle(name)}</span>
                    {guide && <em>{t("prepare.howToConnect")}</em>}
                  </button>
                </div>
              );
            })}
          </div>
          <Unfold show={!!missingOpen && missing.includes(missingOpen)}>
            {missingOpen && <MissingPanel key={missingOpen} m={m} name={missingOpen} recheck={recheck} onClose={() => setMissingOpen(undefined)} />}
          </Unfold>
        </>
      )}
    </>
  );
}

/**
 * The machine's projects that are one folder (工单 #297), from before it made one folder one project: each such
 * folder said once, and merged into the one kept on the owner's word, after a question naming them all.
 */
function DuplicateProjects({ projects }: { projects: Project[] }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  const groups = new Map<string, Project[]>();
  for (const p of projects) if (p.duplicateOf) groups.set(p.duplicateOf, [...(groups.get(p.duplicateOf) ?? []), p]);
  return [...groups].map(([keepId, drops]) => {
    const keep = projects.find((p) => p.projectId === keepId);
    if (!keep) return null;
    const all = [keep, ...drops];
    const names = all.map((p) => t("prepare.duplicateItem", { name: projectTitle(p), path: p.path })).join(t("prepare.duplicateSep"));
    return (
      <p key={keepId} className="ag-note ag-dup" role="note">
        <span>{t("prepare.duplicates", { count: all.length, path: keep.path })}</span>
        <ConfirmInline
          label={t("prepare.merge")}
          className="btn sm"
          testId="merge-projects"
          ask={t("prepare.mergeAsk", { names, keep: projectTitle(keep) })}
          confirm={t("prepare.mergeConfirm")}
          run={() => st.run(() => local.mergeProjects({ machineId: keep.machineId, keepProjectId: keep.projectId, dropProjectIds: drops.map((p) => p.projectId) }), t("prepare.merged", { name: projectTitle(keep) }))}
        />
      </p>
    );
  });
}

/**
 * A not-installed agent opened in place (工单 #180 A): what it is, where to install it for the machine to find it, its
 * official page, and its entry in the official ACP registry, installed from here as one of the machine's own agents
 * (or why it can't be on this machine). Never a row that does nothing.
 */
function MissingPanel({ m, name, recheck, onClose }: { m: Machine; name: string; recheck: () => void; onClose: () => void }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  const info = missingAgents[name];
  const [entry, setEntry] = useState<ACPRegistryEntry | null>();
  const [error, setError] = useState("");
  const [installing, setInstalling] = useState(false);
  const title = codingAgentTitle(name);
  const load = useCallback(() => {
    if (!info) return;
    local.listMachineACPRegistry({ machineId: m.machineId, refresh: false }).then(
      (res) => setEntry(res.entries.find((e) => e.id === info.registryId) ?? null),
      (e) => {
        setEntry(null);
        setError(needsUpdate(e) ? t("prepare.missingUpdate", { machine: m.machineName }) : errorText(e));
      },
    );
  }, [info, m.machineId, m.machineName, t]);
  useEffect(load, [load]);
  if (!info) return null;
  const install = async () => {
    setInstalling(true);
    setError("");
    try {
      const res = await local.installMachineACPRegistryAgent({ machineId: m.machineId, registryId: info.registryId });
      st.show(t("prepare.missingInstalled", { agent: title, name: res.agent?.name || info.registryId, machine: m.machineName }));
      load();
      recheck();
    } catch (e) {
      setError(needsUpdate(e) ? t("prepare.missingUpdate", { machine: m.machineName }) : errorText(e));
    } finally {
      setInstalling(false);
    }
  };
  return (
    <section className="ag-miss-panel" aria-label={title}>
      <div className="ag-miss-h">
        <AgentLogo agent={name} size={18} />
        <b>{title}</b>
        <button className="tb" aria-label={t("prepare.missingClose")} title={t("prepare.missingClose")} onClick={onClose}>
          <Icon name="x" />
        </button>
      </div>
      <p>{t(`prepare.missingWhat.${name}` as never)}</p>
      <p>
        {t("prepare.missingWhere", { machine: m.machineName, command: info.command })}
        {info.app && ` ${t("prepare.missingApp", { app: info.app, command: info.command })}`}
      </p>
      {entry === undefined && !error && <p className="ag-note">{t("prepare.missingRegistryLoading")}</p>}
      {entry && entry.installed && <p className="ag-note">{t("prepare.missingRegistryHas", { name: entry.installedAs || entry.id })}</p>}
      {entry && !entry.installed && entry.supported && (
        <p className="ag-note">{t("prepare.missingRegistryCan", { machine: m.machineName, how: entry.distribution + (entry.sha256Verified ? " · SHA-256" : "") })}</p>
      )}
      {entry && !entry.installed && !entry.supported && <p className="ag-note">{t("prepare.missingRegistryCant", { reason: entry.unsupportedReason || "—" })}</p>}
      {entry === null && !error && <p className="ag-note">{t("prepare.missingRegistryNone")}</p>}
      {error && (
        <p className="sheet-err" role="alert">
          {error}
        </p>
      )}
      <div className="ag-miss-acts">
        {entry && !entry.installed && entry.supported && (
          <button className="btn sm primary" disabled={installing} onClick={() => void install()}>
            {installing ? t("prepare.missingInstalling") : t("prepare.missingInstall")}
          </button>
        )}
        <button className="btn sm" onClick={() => window.aide?.openExternal(info.site)}>
          {t("prepare.missingSite")} <Icon name="ext" />
        </button>
        <button className="btn sm" onClick={recheck}>
          {t("prepare.missingCheck")}
        </button>
      </div>
    </section>
  );
}

type T = TFunction<"firstrun">;

const modelName = (a: AgentStatus, id: string) => modelTitle(id, a.models);
const modeName = (a: AgentStatus, id: string) => modeLabel(a.name, a.modes.find((x) => x.id === id) ?? { id });
const effortName = (t: T, e: string) => t(`prepare.efforts.${e}`, { defaultValue: e });
const speedName = (t: T, v: AgentSpeed) => (v === AgentSpeed.FAST ? t("prepare.fast") : t("prepare.standard"));

/** What is set for the agent's sessions here, for its row: "" while it follows its own configuration. */
function defaultsText(a: AgentStatus, t: T): string {
  const d = a.defaults;
  if (!d) return "";
  return [d.model && modelName(a, d.model), d.effort && effortName(t, d.effort), d.speed ? speedName(t, d.speed) : "", d.mode && modeName(a, d.mode)].filter(Boolean).join(" · ");
}

/** The agent's plan usage in one line (工单 #86; Codex's too, #143): "Plan 5h 20% · Week 59% · read 3 min ago"; kept after a refresh that
 * failed, "last reading, 20 min ago" in its place, never blank, never the failure's own words; "not read yet" before
 * any reading. "" when the machine reads none at all (switched off). */
/** An agent's name for a group of models, short: "Gemini Models" → "Gemini", "Claude and GPT models" → "Claude/GPT". */
export function usageGroup(label: string): string {
  return label
    .replace(/\s+models?$/i, "")
    .replace(/\s+and\s+/gi, "/")
    .trim();
}

/** Why its usage could not be read, or read again, as its source said it (often its own English); "" when it was, or nothing was said. */
export function usageWhy(a: Pick<AgentStatus, "usage">): string {
  const u = a.usage;
  if (!u) return "";
  return (u.windows.length === 0 ? !!u.unavailable : u.stale || u.unavailable === "failed") ? u.detail : "";
}

/** The usage in one line (usageText), the raw reason of one not read behind 原因…. */
export function UsageLine({ a, now }: { a: Pick<AgentStatus, "usage">; now?: Date }) {
  const { t } = useTranslation("firstrun");
  const text = <span className="mono">{usageText(a, t, now)}</span>;
  const why = usageWhy(a);
  if (!why) return text;
  return (
    <More line={text} label={t("prepare.usageWhy")}>
      <p className="mono sel-text">{why}</p>
    </More>
  );
}

/** Its usage in one short line; what kept it from being read is usageWhy's. */
export function usageText(a: Pick<AgentStatus, "usage">, t: T, now = new Date()): string {
  const u = a.usage;
  if (!u) return "";
  if (u.windows.length === 0) {
    return u.unavailable ? t("prepare.usageNone") : "";
  }
  const label = (k: string) =>
    k === "five_hour" ? t("prepare.usage5h") : k === "seven_day" ? t("prepare.usageWeek") : k === "window_1440m" ? t("prepare.usageDay") : k.replace("seven_day_", "7d ");
  // Antigravity's limits are by group of models (工单 #185): "Gemini 周 9% · Claude/GPT 周 0%".
  const parts = u.windows.map((w) => [usageGroup(w.label), label(w.key), `${Math.round(w.utilization)}%`].filter(Boolean).join(" "));
  const at = u.fetchedAt ? new Date(Number(u.fetchedAt.seconds) * 1000) : undefined;
  const when = at ? agoText(at, now) : "";
  const read = !when ? "" : u.stale ? t("prepare.usageLastRead", { when }) : t("prepare.usageReadAt", { when });
  const fail = usageWhy(a) ? t("prepare.usageRefreshFailed") : "";
  return [`${t("prepare.usageLabel")} ${parts.join(" · ")}`, read, fail].filter(Boolean).join(" · ");
}

/**
 * The account as the agent itself names it (工单 #294), once signed in: Claude Code's and Codex's address; Antigravity's
 * server never names one, said so; another that names none (an API key) said so too. Never anything else in its place.
 */
export function accountName(agent: string, x: AgentAccount, t: TFunction<"common">): string {
  if (x.signIn !== AgentAccountSignIn.SIGNED_IN) return "";
  if (x.signedInAs) return x.signedInAs;
  return agent === "antigravity" ? t("accounts.unnamed") : t("accounts.unsaid");
}

/** The account's own plan usage in one line (工单 #294), as the agent's is (usageText); "" none read. */
export function accountUsage(x: AgentAccount, t: TFunction<"common">, tf: T, now: Date): string {
  return x.noUsage ? t("accounts.noUsage") : usageText({ usage: x.usage }, tf, now);
}

/** The owner added an account beside its system default: each is listed with its own name and usage (AccountUsageList). */
const several = (a: Pick<AgentStatus, "accounts">) => a.accounts.length > 1;

/**
 * Every account of an agent on its machine with its name and its own usage (工单 #294), read only, for its entry on the
 * machine's page: shown once the owner added one beside the system default.
 */
export function AccountUsageList({ a }: { a: AgentStatus }) {
  const { t } = useTranslation("common");
  const tf = useTranslation("firstrun").t;
  const now = useNow(30_000);
  if (!several(a)) return null;
  return (
    <ul className="acct-usage" aria-label={t("accounts.usageList")}>
      {a.accounts.map((x) => {
        const label = x.id ? x.label : t("accounts.default");
        const parts = [accountName(a.name, x, t), accountUsage(x, t, tf, now)].filter(Boolean);
        return (
          <li key={x.id || "default"} aria-label={t("accounts.rowLabel", { label })}>
            <b>{label}</b>
            {a.activeAccount === x.id && <span className="muted"> · {t("accounts.inUse")}</span>}
            {parts.length > 0 && <span className="mono" title={(!x.noUsage && usageWhy(x)) || undefined}> · {parts.join(" · ")}</span>}
          </li>
        );
      })}
    </ul>
  );
}

const logins: Record<string, { key: TerminalCommand; text: string }> = {
  codex: { key: "codexLogin", text: "codex login" },
  antigravity: { key: "antigravityLogin", text: "aide agent login antigravity" },
};

/**
 * An agent's page on a machine, opened from its row: signing in when it
 * isn't, the model, reasoning effort, (Codex) speed and (ACP agents) mode its
 * sessions run with when the agent starting one names no model, and the
 * projects it may work in. home: those are set on its bot's settings (工单 #193:
 * one home for each control), so the machine's page says how it stands there and
 * links to them instead.
 */
export function AgentPage({ m, agent, bare = false, home }: { m: Machine; agent: string; bare?: boolean; home?: { name: string; open: () => void } }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  const a = m.status?.agents.find((x) => x.name === agent);
  const [busy, setBusy] = useState(false);
  const [ran, setRan] = useState(false);
  useRecheckAgents(ran && !a?.loggedIn && !a?.loginUnconfirmed);
  const title = codingAgentTitle(agent);
  const projects = st.projects.filter((p) => p.machineId === m.machineId);
  const mine = projectsFor(projects, agent);
  // Its state in the same words as its entry on the machine's list (工单 #53): one account, never two.
  const now = useNow(30_000);
  const e = codingBotState(m, agent, now);
  // Logging in runs in this Mac's Terminal: another machine's agent is logged in there.
  const login = m.local ? logins[agent] : undefined;

  // On this Mac the folder is picked: one already a project gets this agent
  // too; a new one is for this agent only. Another machine's is typed in.
  const add = async () => {
    if (!m.local) return st.set({ sheet: { kind: "addProject", machineId: m.machineId, agent } });
    const path = await window.aide?.pickDirectory();
    if (!path) return;
    const same = projects.find((x) => !x.duplicateOf && sameFolder(x.path, path));
    setBusy(true);
    if (same) {
      if (same.agents.length > 0 && !same.agents.includes(agent)) await st.run(() => save(same, [...same.agents, agent]), t("prepare.alsoFor", { project: projectTitle(same), agent: title }));
    } else {
      const projectId = projectIdFromFolder(path.split(/[\\/]/).filter(Boolean).pop() ?? "", new Set(projects.map((x) => x.projectId)));
      await st.run(() => local.addProject({ machineId: m.machineId, projectId, path, agents: [agent] }));
    }
    setBusy(false);
  };

  return (
    <div className="ag-page" role={bare ? undefined : "region"} aria-label={bare ? undefined : title}>
      {/* bare: on its bot's page (工单 #57), whose head already says who it is and how it stands. */}
      {!bare && <div className="ag-hero">
        <AgentTile agent={agent} size={44} />
        <span className="ag-text">
          <b>{title}</b>
          <span className="ag-sub">
            <span>{m.machineName}</span>
            {a?.version && <span className="mono">{a.version}</span>}
            {a && e ? (
              <span className="conn-state ag-state" data-state={e.state} title={e.line}>
                <i className={`dotc ${presenceDot(e.presence)}`} />
                {e.word}
              </span>
            ) : a && (broken(a) ? <BrokenState a={a} /> : (
              <span className={a.loggedIn ? "ok" : "warn"}>
                <i />
                {t(signIn(a))}
              </span>
            ))}
          </span>
          {/* Which program the machine runs: what this page is for once its settings live on its bot's (工单 #193). */}
          {home && a?.binary && (
            <span className="mono ag-path" title={a.binary}>
              {shortPath(a.binary)}
            </span>
          )}
        </span>
      </div>}
      {a && broken(a) && <p className="ag-why">{whyBroken(a, t, now)}</p>}
      {/* A check with no answer it still shows as it was for (工单 #201): said, with when. */}
      {a && a.available && a.lastFailure?.held && <p className="ag-why">{checkFailureText(a, now)}</p>}
      {/* Claude Code is signed in from Aide (工单 #51, #108), never sent to a terminal; on its bot's settings, under 连接. */}
      {a && a.available && !a.loggedIn && agent === "claude" && !bare && (
        <div className="ag-login">
          <span>{e?.line}</span>
          <ClaudeLogin m={m} waiting={claudeLoginWaiting(m)} />
        </div>
      )}
      {a && a.available && !a.loggedIn && !a.loginUnconfirmed && agent !== "claude" && (
        <div className="ag-login">
          {ran ? (
            <>
              <Mark size={12} variant="seq" />
              {t("prepare.waitingLogin")}
            </>
          ) : (
            <>
              <span>{t("prepare.loginFirst", { agent: title })}</span>
              {login && (
                <>
                  <span className="chip mono">{login.text}</span>
                  <button className="btn sm" onClick={() => (window.aide?.runInTerminal(login.key), setRan(true))}>
                    <Icon name="terminal" />
                    {t("prepare.runInTerminal")}
                  </button>
                </>
              )}
            </>
          )}
        </div>
      )}
      {/* The account it is signed in to, and switching it (工单 #238); on its bot's settings, beside its accounts. */}
      {a && !bare && <SignedInAccount m={m} a={a} />}
      {home && (
        <div className="fgroup">
          <button className="frow act" onClick={home.open}>
            {t("prepare.changeIn", { bot: home.name })}
            <Icon name="chevR" className="sm chev" />
          </button>
        </div>
      )}
      {home && <p className="ag-note">{t("prepare.changeInNote")}</p>}
      {a && !home && <Defaults a={withCatalogModels(a)} m={m} />}
      {a && !home && a.modelCatalogs.length > 0 && <ModelCatalogs a={a} />}
      {!home && <section aria-label={t("prepare.projectsHead")}>
        <div className="ag-group">{t("prepare.projectsHead")}</div>
        {mine.length > 0 && (
          <div className="ag-prjs">
            {mine.map((x) => (
              <ProjectRow key={x.projectId} p={x} agent={agent} />
            ))}
          </div>
        )}
        <div className="ag-adds">
          <button className="ag-add" onClick={add} disabled={busy || (!m.online && !m.local)}>
            <Icon name="plus" />
            {busy ? t("prepare.adding") : t("prepare.addProject")}
          </button>
          {/* On its bot's settings, which of the machine's projects it may use is changed here too, with its list. */}
          {bare && (
            <button className="ag-add" onClick={() => st.set({ sheet: { kind: "agentScope", machineId: m.machineId, agent } })}>
              <Icon name="edit" />
              {t("prepare.changeScope")}
            </button>
          )}
        </div>
      </section>}
      {a && !bare && !home && <PauseSection a={a} m={m} />}
      {/* The owner's say over a listing they don't trust (SetAgentHidden): hiding only, as nothing here can be edited. */}
      {/* The Claude app's own sessions, and DSH's (those opened in DSH Desktop), are on their bot's page (工单 #76). */}
      {!bare && (agent === "claude" || agent === "deepseek") && (
        <section className="ag-dsh" aria-label={t(agent === "claude" ? "prepare.claudeSessions" : "prepare.dshSessions")}>
          <div className="ag-group">{t(agent === "claude" ? "prepare.claudeSessions" : "prepare.dshSessions")}</div>
          <div className="fgroup">
            <button className="frow act" onClick={() => window.aide?.showInMain(agent === "claude" ? { claude: true } : { dsh: true })}>
              {t("prepare.dshSessionsOpen")}
              <Icon name="chevR" className="sm chev" />
            </button>
          </div>
        </section>
      )}
      {/* The owner's say over a listing they don't trust (SetAgentHidden): hiding only, as nothing here can be edited. */}
      {a && !a.hidden && !bare && !home && (
        <section className="ag-hide" aria-label={t("prepare.hide")}>
          <div className="fgroup">
            <button className="frow act danger" onClick={() => hideAgent(st, m, agent, title)}>
              {t("prepare.hide")}
            </button>
          </div>
          <p className="ag-note">{t("prepare.hideNote")}</p>
        </section>
      )}
    </div>
  );
}

/**
 * 从列表中隐藏, the same wherever it is (工单 #291 #46): at once, nothing asked, said with an undo; nothing on the machine
 * is touched and it comes back with a recheck, so there is nothing to ask about.
 */
export function hideAgent(st: Store, m: Machine, agent: string, name: string) {
  const set = (hidden: boolean) => st.run(() => local.setAgentHidden({ machineId: m.machineId, agent, hidden }));
  void set(true).then((ok) => ok && st.show(i18n.t("common:agentSettings.hidden", { name }), () => void set(false)));
}

/** "Paused" on an agent's row, with when it resumes by itself if it does (SetAgentPaused). */
function PausedTag({ a }: { a: AgentStatus }) {
  const { t } = useTranslation("firstrun");
  const p = pauseOf(a);
  if (!p) return null;
  return <span className="warn ag-paused">{p.until ? t("prepare.pausedUntil", { when: p.until.toLocaleString() }) : t("prepare.paused")}</span>;
}

/**
 * Pause or resume the agent on this machine (SetAgentPaused), beside hiding it and not in its place: paused, no new
 * session starts with it there, those under way run on, and nothing is removed. Where the machine read when its plan's
 * usage resets (Claude Code), it can be paused until then, to resume by itself.
 */
export function PauseSection({ a, m }: { a: AgentStatus; m: Machine }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  const now = useNow(60_000);
  const p = pauseOf(a);
  const reset = usageResetAt(a, now);
  const resumed = autoResumedAt(a);
  const set = (paused: boolean, until?: Date) =>
    void st.run(() =>
      local.setAgentPaused({
        machineId: m.machineId,
        agent: a.name,
        paused,
        resumeAt: until ? { seconds: BigInt(Math.floor(until.getTime() / 1000)), nanos: 0 } : undefined,
      }),
    );
  return (
    <section className="ag-hide" aria-label={t("prepare.pauseHead")}>
      <div className="ag-group">{t("prepare.pauseHead")}</div>
      {p ? (
        <>
          <div className="fgroup">
            <button className="frow act" onClick={() => set(false)}>{t("prepare.resume")}</button>
          </div>
          <p className="ag-note">{p.until ? t("prepare.pausedUntilNote", { when: p.until.toLocaleString() }) : t("prepare.pausedNote")}</p>
        </>
      ) : (
        <>
          <div className="fgroup">
            <button className="frow act" onClick={() => set(true)}>{t("prepare.pause")}</button>
            {reset && <button className="frow act" onClick={() => set(true, reset)}>{t("prepare.pauseUntilReset", { when: reset.toLocaleString() })}</button>}
          </div>
          <p className="ag-note">{t("prepare.pauseNote")}</p>
          {resumed && <p className="ag-note">{t("prepare.autoResumed", { when: resumed.toLocaleString() })}</p>}
        </>
      )}
    </section>
  );
}

/** Whose a model list is, in words: a probe, a folder, or a task by its project and title (工单 #291 #65). */
function scopeWords(st: Store, t: T, scope: string): string {
  const s = catalogScope(scope);
  if (s.kind !== "session") return t(`prepare.catalogScope.${s.kind}`);
  const p = st.projects.find((x) => x.projectId === s.projectId);
  const project = p ? projectTitle(p) : s.projectId;
  const title = st.lastKnown(s.sessionId)?.title ?? "";
  return title ? t("prepare.catalogScope.session", { project, title }) : t("prepare.catalogScope.sessionUntitled", { project });
}

/** Read-only contextual observations, separate from machine-wide defaults. */
function ModelCatalogs({ a }: { a: AgentStatus }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  const now = useNow(1000);
  return (
    <section aria-label={t("prepare.catalogsTitle")}>
      <div className="ag-group">{t("prepare.catalogsTitle")}</div>
      <p className="ag-note">{t("prepare.catalogsNote")}</p>
      {a.modelCatalogs.map((c) => (
        <div className="ag-prjs ag-catalog" role="group" aria-label={scopeWords(st, t, c.scope)} key={c.scope}>
          {/* 作用域、来源说成话，不露 scope/source 原文（工单 #291 #65） */}
          <p className="ag-note">{scopeWords(st, t, c.scope)} · {t(`prepare.catalogState.${c.state}`, { defaultValue: t("prepare.catalogState.unknown") })}</p>
          <p className="ag-note">{t("prepare.catalogSource", { source: t(`prepare.catalogFrom.${catalogSource(c.source)}`) })} · {c.observedAtUnixMs ? new Date(Number(c.observedAtUnixMs)).toLocaleString() : t("prepare.catalogNever")}</p>
          {c.expiresAtUnixMs > 0n && Number(c.expiresAtUnixMs) <= now.getTime() && <p className="ag-note">{t("prepare.catalogExpired")}</p>}
          {c.models.map((m) => <p className="ag-note mono" key={m.id}>{m.id}</p>)}
          {c.state === "known" && c.models.length === 0 && <p className="ag-note">{t("prepare.catalogEmpty")}</p>}
          {c.defaultModel && <p className="ag-note">{t("prepare.catalogInitial", { model: c.defaultModel })}</p>}
          {c.currentModel && <p className="ag-note">{t("prepare.catalogCurrent", { model: c.currentModel })}</p>}
        </div>
      ))}
    </section>
  );
}

/**
 * The model, reasoning effort, (Codex) speed and (ACP agents, once a session
 * of theirs said what they offer) mode an agent's sessions run with when
 * the agent starting one names no model, one row each: the agent's own
 * configuration unless set here; set here, only Aide's sessions use them.
 * Each row's button shows the value and opens a menu of the choices.
 */
function Defaults({ a, m }: { a: AgentStatus; m: Machine }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  const title = codingAgentTitle(a.name);
  // Each save sends them all (SetAgentDefaults replaces them): the default workspace (工单 #230) too.
  const rawProject = a.defaults?.project ?? "";
  const mine = projectsFor(st.projects.filter((p) => p.machineId === m.machineId), a.name);
  const defaultProject = mine.find((p) => p.projectId === rawProject);
  const d = { model: a.defaults?.model ?? "", effort: a.defaults?.effort ?? "", speed: a.defaults?.speed ?? AgentSpeed.UNSPECIFIED, mode: a.defaults?.mode ?? "", project: defaultProject ? rawProject : "" };
  const own = a.own;
  const same = (v: string) => (v ? t("prepare.sameAsValue", { agent: title, value: v }) : t("prepare.sameAs", { agent: title }));
  const effortsOf = (id: string) => a.models.find((x) => x.id === id)?.efforts;
  const model = d.model || own?.model || "";

  const save = (next: typeof d) => st.run(() => local.setAgentDefaults({ machineId: m.machineId, defaults: { agent: a.name, ...next } }));
  const pick = async (items: { id: string; label: string; checked: boolean }[], set: (v: string) => void) => {
    const id = await window.aide?.popupMenu(items);
    if (id == null) return;
    set(id);
  };
  const rows = [
    // Where its sessions start when none is named (工单 #230): one of its projects, never a list's first.
    {
      key: "project",
      label: t("prepare.defaultProject"),
      value: defaultProject ? projectTitle(defaultProject) : mine.length ? t("prepare.noDefaultProject") : t("prepare.noProjectsYet"),
      open: () =>
        mine.length
          ? pick(
              [{ id: "", label: t("prepare.noDefaultProject"), checked: !d.project }, ...mine.map((p) => ({ id: p.projectId, label: projectTitle(p), checked: d.project === p.projectId }))],
              (v) => save({ ...d, project: v }),
            )
          : undefined,
    },
    {
      key: "model",
      label: t("prepare.model"),
      value: d.model ? modelName(a, d.model) : same(own?.model ? modelName(a, own.model) : ""),
      open: () => (
        freshModels(m),
        pick(
          [{ id: "", label: same(own?.model ? modelName(a, own.model) : ""), checked: !d.model }, ...modelChoices(a.name, a.models).map((x) => ({ id: x.value, label: x.detail ? `${x.title} · ${x.detail}` : x.title, checked: d.model === x.value }))],
          (v) => {
            // An effort the newly picked model lacks goes back to the agent's own.
            const ok = effortsOf(v || own?.model || "");
            save({ ...d, model: v, effort: d.effort && ok && !ok.includes(d.effort) ? "" : d.effort });
          },
        )
      ),
    },
    {
      key: "effort",
      label: t("prepare.effort"),
      value: d.effort ? effortName(t, d.effort) : same(own?.effort ? effortName(t, own.effort) : ""),
      open: () =>
        pick(
          [
            { id: "", label: same(own?.effort ? effortName(t, own.effort) : ""), checked: !d.effort },
            ...(effortsOf(model) ?? a.models[0].efforts).map((e) => ({ id: e, label: effortName(t, e), checked: d.effort === e })),
          ],
          (v) => save({ ...d, effort: v }),
        ),
    },
    ...(a.name === "codex"
      ? [
          {
            key: "speed",
            label: t("prepare.speed"),
            value: d.speed ? speedName(t, d.speed) : same(own?.speed ? speedName(t, own.speed) : ""),
            open: () =>
              pick(
                [
                  { id: "0", label: same(own?.speed ? speedName(t, own.speed) : ""), checked: !d.speed },
                  { id: "1", label: t("prepare.standard"), checked: d.speed === AgentSpeed.STANDARD },
                  { id: "2", label: t("prepare.fast"), checked: d.speed === AgentSpeed.FAST },
                ],
                (v) => save({ ...d, speed: Number(v) }),
              ),
          },
        ]
      : []),
    ...(a.modes.length > 0
      ? [
          {
            key: "mode",
            label: t("prepare.mode"),
            value: d.mode ? modeName(a, d.mode) : same(own?.mode ? modeName(a, own.mode) : ""),
            open: () =>
              pick(
                [{ id: "", label: same(own?.mode ? modeName(a, own.mode) : ""), checked: !d.mode }, ...a.modes.map((x) => ({ id: x.id, label: modeLabel(a.name, x), checked: d.mode === x.id }))],
                (v) => save({ ...d, mode: v }),
              ),
          },
        ]
      : []),
  ];
  // An ACP agent may offer modes and no model, and tells the efforts of the
  // models its sessions ran only.
  const shown = rows.filter((r) => (r.key !== "model" || a.models.length > 0) && (r.key !== "effort" || a.models.some((x) => x.efforts.length > 0)));
  return (
    <section aria-label={t("prepare.defaultsHead")}>
      <div className="ag-group">{t("prepare.defaultsHead")}</div>
      <div className="ag-prjs">
        {shown.map((r) => (
          <div key={r.key} className="ag-set" role="group" aria-label={r.label}>
            <span>{r.label}</span>
            <button className="ag-pop" onClick={r.open} disabled={!m.online && !m.local}>
              {r.value}
              <Icon name="chevD" />
            </button>
          </div>
        ))}
      </div>
      <p className="ag-note">{t("prepare.defaultsNote", { agent: title })}</p>
    </section>
  );
}

/** Adds the project again, as it is, for agents (adding again changes it). */
const save = (p: Project, agents: string[], workspace = p.workspace) =>
  local.addProject({ machineId: p.machineId, projectId: p.projectId, path: p.path, workspace, defaultBaseRef: workspace === Workspace.IN_PLACE ? "" : p.defaultBaseRef, description: p.description, agents });

/**
 * A project: its name and way of working, its folder, and a ⋯ menu (工单 #77 追加二, in words someone who never used
 * git reads): the way of working, its DSH permission (工单 #89, when DSH may work in it), which agents may use it —
 * the same for every agent — and removing it from Aide, its folder untouched. Under an agent (agent set) its row
 * names no agents; of no installed agent, the agents it is for.
 */
function ProjectRow({ p, agent }: { p: Project; agent?: string }) {
  const { t } = useTranslation("firstrun");
  const st = useStore();
  // Its name as the owner knows it (工单 #50): changed in place; empty goes back to its id.
  const [naming, setNaming] = useState<string>();
  // Removing it asks in its row first (工单 #291 #13).
  const [removing, setRemoving] = useState(false);
  const moreBtn = useRef<HTMLButtonElement>(null);
  const rename = async (name: string) => {
    setNaming(undefined);
    if (name.trim() === (p.name ?? "")) return;
    await st.run(() => local.renameProject({ machineId: p.machineId, projectId: p.projectId, name: name.trim() }), t("prepare.renamed"));
  };
  const worktree = p.workspace !== Workspace.IN_PLACE;
  const how = worktree ? t("prepare.worktree") : t("prepare.inPlace");
  // The agents to say yes or no to: its machine's (those it lists, hidden ones aside), and any it is for already.
  const m = st.machines.find((x) => x.machineId === p.machineId);
  const listed = (m?.status?.agents ?? []).filter((a) => !a.hidden && (a.available || p.agents.includes(a.name))).map((a) => a.name);
  const agents = [...new Set([...listed, ...p.agents])];
  const allows = (a: string) => p.agents.length === 0 || p.agents.includes(a);
  const dsh = m?.status?.agents.find((a) => a.name === dshAgent);
  const presets = dsh && allows(dshAgent) ? dsh.modes : [];
  const preset = presets.find((x) => x.id === p.dshPreset);
  const autoAllowVal = p.acpAutoAllow === "once" || p.acpAutoAllow === "session" ? p.acpAutoAllow : "";
  // The agent's default workspace (工单 #230), marked in its list and set from it.
  const status = agent ? m?.status?.agents.find((a) => a.name === agent) : undefined;
  const isDefault = !!status && status.defaults?.project === p.projectId;
  const setDefault = (project: string) =>
    st.run(() =>
      local.setAgentDefaults({
        machineId: p.machineId,
        defaults: { agent: agent!, model: status?.defaults?.model ?? "", effort: status?.defaults?.effort ?? "", speed: status?.defaults?.speed ?? AgentSpeed.UNSPECIFIED, mode: status?.defaults?.mode ?? "", project },
      }),
    );
  const more = async () => {
    const id = await window.aide?.popupMenu([
      ...(status ? [{ id: "default", label: isDefault ? t("prepare.unsetDefaultItem") : t("prepare.setDefaultItem"), checked: isDefault }, { separator: true as const }] : []),
      { id: "rename", label: t("prepare.renameItem") },
      { id: "ignore", label: t("prepare.ignoreItem") },
      { separator: true },
      { id: "worktree", label: t("prepare.worktreeItem"), checked: worktree },
      { id: "inPlace", label: t("prepare.inPlaceItem"), checked: !worktree },
      ...(presets.length > 0
        ? [
            { separator: true as const },
            { id: "presetHead", label: t("prepare.permissionHead"), enabled: false },
            ...presets.map((x) => ({ id: `preset:${x.id}`, label: modeLabel(dshAgent, x), checked: p.dshPreset === x.id })),
            { id: "preset:", label: t("prepare.permissionOwn"), checked: !p.dshPreset },
          ]
        : []),
      { separator: true },
      { id: "autoAllowHead", label: t("prepare.autoAllowHead"), enabled: false },
      { id: "autoAllow:", label: t("prepare.autoAllowOff"), checked: autoAllowVal === "" },
      { id: "autoAllow:once", label: t("prepare.autoAllowOnce"), checked: autoAllowVal === "once" },
      { id: "autoAllow:session", label: t("prepare.autoAllowSession"), checked: autoAllowVal === "session" },
      { separator: true },
      { id: "agentsHead", label: t("prepare.agentsHead"), enabled: false },
      // The last one it is for can't be taken off here: that is removing it, below.
      ...agents.map((a) => ({ id: `agent:${a}`, label: codingAgentTitle(a), checked: allows(a), enabled: !(allows(a) && agents.filter(allows).length === 1) })),
      { separator: true },
      { id: "remove", label: t("prepare.removeProject") },
    ]);
    if (id === "rename") return setNaming(projectTitle(p));
    if (id === "ignore") return st.set({ sheet: { kind: "projectIgnore", machineId: p.machineId, projectId: p.projectId, projectName: projectTitle(p) } });
    if (id === "worktree" && !worktree) await st.run(() => save(p, p.agents, Workspace.WORKTREE));
    if (id === "inPlace" && worktree) await st.run(() => save(p, p.agents, Workspace.IN_PLACE));
    if (id?.startsWith("preset:") && id.slice(7) !== p.dshPreset) {
      await st.run(() => local.setProjectPermission({ machineId: p.machineId, projectId: p.projectId, dshPreset: id.slice(7) }));
    }
    if (id?.startsWith("autoAllow:")) {
      const next = id.slice("autoAllow:".length);
      if (next !== autoAllowVal) {
        await st.run(() => local.setProjectAutoAllow({ machineId: p.machineId, projectId: p.projectId, acpAutoAllow: next }));
      }
    }
    if (id?.startsWith("agent:")) {
      // For all of them: every one but this, by name.
      const a = id.slice(6);
      const now = p.agents.length > 0 ? p.agents : agents;
      const next = allows(a) ? now.filter((x) => x !== a) : [...now, a];
      if (next.length > 0) await st.run(() => save(p, next));
    }
    if (id === "default") await setDefault(isDefault ? "" : p.projectId);
    if (id === "remove") setRemoving(true);
  };
  return (
    <div className="ag-prj" role="group" aria-label={projectTitle(p)}>
      <Icon name="folder" />
      <div className="ag-prj-t">
        <span>
          {naming !== undefined ? (
            <input
              className="field sm"
              autoFocus
              maxLength={64}
              aria-label={t("prepare.renameItem")}
              value={naming}
              onChange={(e) => setNaming(e.target.value)}
              onBlur={() => void rename(naming)}
              onKeyDown={(e) => (e.key === "Enter" ? void rename(naming) : e.key === "Escape" && setNaming(undefined))}
            />
          ) : (
            <>
              <b title={p.name ? p.projectId : undefined}>{projectTitle(p)}</b>
              {/* Renaming is a pencil (工单 #65): what it does is its tip, never a sentence standing in the name's place. */}
              <button className="tb ag-prj-edit" title={t("prepare.renameTip", { name: projectTitle(p) })} aria-label={t("prepare.renameTip", { name: projectTitle(p) })} onClick={() => setNaming(projectTitle(p))}>
                <Icon name="edit" />
              </button>
            </>
          )}
          <em>
            {[
              ...(isDefault ? [t("prepare.defaultTag")] : []),
              how,
              ...(agent ? [] : p.agents.map(codingAgentTitle)),
              ...(preset ? [t("prepare.permissionTag", { preset: modeLabel(dshAgent, preset) })] : []),
              ...(autoAllowVal ? [t(`prepare.autoAllowTag.${autoAllowVal}`)] : []),
            ].join(" · ")}
          </em>
        </span>
        <span className="mono" title={p.path}>
          {p.path}
        </span>
      </div>
      {removing ? (
        <ConfirmAsk
          ask={t("prepare.removeAsk", { name: projectTitle(p) })}
          confirm={t("prepare.removeConfirm")}
          cancel={() => (setRemoving(false), requestAnimationFrame(() => moreBtn.current?.focus()))}
          run={() => (setRemoving(false), st.run(() => local.removeProject({ machineId: p.machineId, projectId: p.projectId })))}
        />
      ) : (
        <button ref={moreBtn} className="tb" aria-label={t("prepare.more")} onClick={more}>
          <Icon name="more" />
        </button>
      )}
    </div>
  );
}
