import type { Client, Machine } from "@aide/proto/local";
import { AgentLoginState, AgentProblem, DSHBridgeInstallState, DSHBridgeOffline, DSHBridgeState, type AgentStatus, type DSHBridge } from "@aide/proto/machine";
import { kindNamed } from "@aide/ui";
import { codingAgentTitle } from "./agents";
import { t } from "./i18n";
import { agoText, shortTime } from "./text";
import { modelGroups } from "./machines";

// Connections (工单 #49): one account of what a machine's coding agents are
// connected to, worked out from what the machine itself last reported
// (MachineStatus over end to end), so every screen that says "connected or
// not" — the overview's map, Connect Agent, the machine's page, the phone —
// says the same thing. No screen keeps its own idea of it.
//
// And the two kinds of agent (所有者 2026-11-22): a personal agent (Muse,
// Grok Bot) is the owner's and follows the account, shown wherever the
// account is; a coding agent on a machine (DSH, Claude Desktop, Claude Code,
// Codex, WorkBuddy) follows that machine and is listed under it only.

/** A finding older than this is not passed off as now: it shows as unknown, with when it was checked. */
export const STALE_AFTER_MS = 15 * 60_000;

/** ok: works; partial: works, with something missing; missing: does not work until fixed; unknown: not known now. */
export type ConnState = "ok" | "partial" | "missing" | "unknown" | "checking";

/**
 * What a state dot says (工单 #135 P25 / 审计 B): one colour per meaning, and the same label the same colour on every
 * page (the sidebar, a bot's page, the connections card, the machine page), read from this enum — never from the label's
 * words.
 * - online: a personal agent connected now ("在线" / "刚活跃"), a machine online;
 * - signedIn: a coding agent signed in or ready ("已登录" / "可以用"), a part that works (the bridge plugin installed);
 * - unconfirmed: there, but its sign-in not confirmed ("未确认" — DSH, Claude Code and ACP agents alike — or DSH's
 *   "已检测到"), or a part that works only partly (the bridge plugin not running);
 * - signedOut: does not work until fixed ("未登录" / "未安装" / "出错");
 * - checking: being checked, signing in, reconnecting;
 * - unknown: not known now (stale, its machine away, a personal agent away, paused).
 */
export type Presence = "online" | "signedIn" | "unconfirmed" | "signedOut" | "checking" | "unknown";

/** What a fix takes the owner to. */
export type ConnFix = "prepareBridge" | "installBridge" | "reinstallBridge" | "openDSH" | "claudeCLI" | "claudeLogin" | "agentLogin" | "signIn" | "install";

export type ConnRow = {
  /** "claude-desktop", "claude-cli", "deepseek", "deepseek-bridge", or the agent's name. */
  id: string;
  /** The agent whose logo it is drawn with. */
  agent: string;
  title: string;
  state: ConnState;
  /** What it is, in a few words: "Signed in", "Not installed". */
  text: string;
  /** What is missing and what that means for the owner, when anything is. */
  lacks?: string;
  /** Where to fix it. */
  fix?: ConnFix;
  /** When it was checked; unset: never. */
  checkedAt?: Date;
  /** What it works with, apart from its state: DSH's DeepSeek models (DSH is the agent, DeepSeek its account's models, 工单 #53). */
  note?: string;
  /** Its dot when that is not what its state alone says (rowPresence): set where the label is about the sign-in. */
  presence?: Presence;
  /**
   * What it says beyond being signed in (its version, or nothing), where its text is that: under an entry that already
   * says so, a part row says only this (工单 #196), not "已登录" a second time.
   */
  beyond?: string;
};

/**
 * A row's dot (Presence): its own presence where it has one, else what its state says. Claude Code's and an ACP
 * agent's "未确认" rows are "unknown" by state (tasks may go to them, unverified) but unconfirmed by presence, like DSH's.
 */
export function rowPresence(r: Pick<ConnRow, "state" | "presence">): Presence {
  if (r.presence) return r.presence;
  switch (r.state) {
    case "ok":
      return "signedIn";
    case "partial":
      return "unconfirmed";
    case "missing":
      return "signedOut";
    case "checking":
      return "checking";
    default:
      return "unknown";
  }
}

export type MachineConnections = {
  /** The machine answers now (its findings are current, unless stale). */
  reachable: boolean;
  rows: ConnRow[];
  /** The worst of the rows: what the machine's card shows in one word. */
  state: ConnState;
  /** One line for a card: "DSH connected · Claude Desktop signed in · Claude Code not signed in". */
  summary: string;
};

const order: ConnState[] = ["missing", "unknown", "partial", "checking", "ok"];

/**
 * The DSH bridge plugin's state as the owner tells it apart (工单 #46). silent: installed, DSH Desktop open, and it does
 * not come up; noAnswer: installed and not answering, whether DSH Desktop is open not known (工单 #307).
 */
export type BridgeView = "unprepared" | "prepared" | "installed" | "notRunning" | "starting" | "silent" | "noAnswer" | "outdated" | "unknown" | "installing" | "installFailed" | "installRestart";

/**
 * The bridge as the owner tells it apart (工单 #46), and the install handed to DSH while it is not answering yet
 * (工单 #59): DSH at it, it failed (and why), or installed and waiting for DSH Desktop to restart.
 */
export function bridgeView(b: DSHBridge | undefined): BridgeView {
  if (!b) return "unknown";
  // Installed and not answering: the machine works out why (工单 #307); one before that says only the rest.
  switch (b.offline) {
    case DSHBridgeOffline.DSH_BRIDGE_OFFLINE_DSH_CLOSED:
      return "notRunning";
    case DSHBridgeOffline.DSH_BRIDGE_OFFLINE_RESTART:
      return "installRestart";
    case DSHBridgeOffline.DSH_BRIDGE_OFFLINE_STARTING:
      return "starting";
    case DSHBridgeOffline.DSH_BRIDGE_OFFLINE_SILENT:
      return "silent";
    case DSHBridgeOffline.DSH_BRIDGE_OFFLINE_UNKNOWN:
      return "noAnswer";
  }
  if (b.state !== DSHBridgeState.DSH_BRIDGE_STATE_RUNNING) {
    switch (b.install?.state) {
      case DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RUNNING:
        return "installing";
      case DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED:
        return "installFailed";
      case DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RESTART:
        return "installRestart";
    }
  }
  switch (b.state) {
    case DSHBridgeState.DSH_BRIDGE_STATE_RUNNING:
      // The machine works it out (工单 #283, DSHBridge.outdated); an older machine's, compared here as it compares.
      return b.outdated || (b.latestVersion && b.version && newer(b.latestVersion, b.version)) ? "outdated" : "installed";
    case DSHBridgeState.DSH_BRIDGE_STATE_INCOMPATIBLE:
      return "outdated";
    case DSHBridgeState.DSH_BRIDGE_STATE_NOT_RUNNING:
      return "notRunning";
    case DSHBridgeState.DSH_BRIDGE_STATE_NOT_INSTALLED:
      return b.packagePath ? "prepared" : "unprepared";
    default:
      return "unknown";
  }
}

/**
 * What a plugin that does not come up (bridgeView "silent", 工单 #307) means and what to do, the same on every page: an
 * older version than the machine's Aide brings may be too old for that DSH; the very one it brings may be broken or off.
 */
export function bridgeSilentText(b: DSHBridge | undefined): string {
  const version = b?.installedVersion ?? "";
  const latest = b?.latestVersion ?? "";
  if (!version || !latest) return t("conn.bridgeSilent");
  return t(newer(latest, version) ? "conn.bridgeSilentOld" : "conn.bridgeSilentCurrent", { version, latest });
}

/**
 * The DSH plugin out of date on a machine (工单 #283), as a reminder for the owner: from when the machine found it so
 * (DSHBridge.outdated_since, the reminder's identity: one reminder for that moment, never a second), with the
 * versions. None while the machine can't be reached, DSH is hidden there, or its plugin is not out of date.
 */
export type BridgeReminder = { machine: Machine; key: string; since?: Date; version: string; latest: string };

export function bridgeReminders(machines: readonly Machine[]): BridgeReminder[] {
  return dshAgents(machines).flatMap(({ machine, dsh: { dshBridge: b } }) => {
    if (bridgeView(b) !== "outdated") return [];
    const s = b?.outdatedSince?.seconds;
    const since = s ? new Date(Number(s) * 1000) : undefined;
    return [{ machine, key: `${machine.machineId}:${s ?? "now"}`, since, version: b?.version ?? "", latest: b?.latestVersion ?? "" }];
  });
}

/**
 * The machines whose DSH plugin does not come up in an open DSH Desktop (bridgeView "silent", 工单 #307), and what that
 * means: tasks for DSH run outside it, by a DSH of Aide's own, until it is installed again, so 需要你处理 lists it (所有者 2026-12-22), without a
 * notification. Not where the owner paused DSH, nor what mends without the owner (starting) or is not known.
 */
export function bridgesSilent(machines: readonly Machine[]): { machine: Machine; text: string }[] {
  return dshAgents(machines)
    .filter(({ dsh }) => !dsh.pause && bridgeView(dsh.dshBridge) === "silent")
    .map(({ machine, dsh }) => ({ machine, text: bridgeSilentText(dsh.dshBridge) }));
}

/** DSH on the machines that can be reached and have it, not hidden there. */
function dshAgents(machines: readonly Machine[]): { machine: Machine; dsh: AgentStatus }[] {
  return machines.flatMap((machine) => {
    if (!((machine.online || machine.local) && !machine.unreachable)) return [];
    const dsh = machine.status?.agents.find((x) => x.name === "deepseek");
    return dsh?.available && !dsh.hidden ? [{ machine, dsh }] : [];
  });
}

/** a is a later version than b ("0.3.0" > "0.2.9"); newer_version in aide-machine/src/dshoutdated.rs compares the same way. */
function newer(a: string, b: string): boolean {
  const pa = a.split(".").map((x) => parseInt(x, 10) || 0);
  const pb = b.split(".").map((x) => parseInt(x, 10) || 0);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    if ((pa[i] ?? 0) !== (pb[i] ?? 0)) return (pa[i] ?? 0) > (pb[i] ?? 0);
  }
  return false;
}

function checkedDate(a: AgentStatus): Date | undefined {
  const s = a.checkedAt?.seconds;
  return s ? new Date(Number(s) * 1000) : undefined;
}

/**
 * What a machine's coding agents are connected to, row by row: Claude
 * Desktop and the Claude Code command line apart (工单 #44), DSH and its
 * bridge plugin apart (工单 #46), then each other agent found. Hidden
 * agents are left out, as everywhere.
 */
export function machineConnections(m: Machine, now: Date): MachineConnections {
  // This computer's own machine is read in process, whatever its link to the relay (工单 #87): its agents' state is
  // its own, never "away" because the relay is; another machine is known only through the relay.
  const reachable = (m.online || m.local) && !m.unreachable;
  const rows: ConnRow[] = [];
  for (const a of m.status?.agents ?? []) {
    if (a.hidden) continue;
    if (a.name === "claude") rows.push(...claudeRows(a, now));
    else if (a.name === "deepseek") rows.push(...dshRows(a, now));
    else if (a.available || a.problem !== AgentProblem.NOT_FOUND || a.checking) rows.push(agentRow(a, now));
  }
  for (const r of rows) {
    // Not heard from now, or checked too long ago: what it last said is not what is.
    if (r.state === "checking") continue;
    const old = !r.checkedAt || now.getTime() - r.checkedAt.getTime() > STALE_AFTER_MS;
    if (!reachable || old) {
      // Never checked: no "last checked" to tell, only that what it shows was never confirmed.
      const when = r.checkedAt ? agoText(r.checkedAt, now) : undefined;
      r.lacks = !reachable
        ? when ? t("conn.machineAway", { text: r.text, when }) : t("conn.machineAwayNever", { text: r.text })
        : when ? t("conn.stale", { text: r.text, when }) : t("conn.staleNever", { text: r.text });
      r.state = "unknown";
      r.text = t("conn.unknown");
      r.fix = undefined;
      r.presence = undefined;
    }
  }
  const state = rows.length ? order.find((s) => rows.some((r) => r.state === s))! : reachable ? "ok" : "unknown";
  const summary = rows.map((r) => `${r.title} ${r.text}`).join(" · ");
  return { reachable, rows, state, summary };
}

/**
 * One agent's entry on a machine's single list (工单 #53): its rows (Claude: Desktop and the command line; DSH: itself
 * and its bridge plugin; any other: its one row) under one name and one state. The state is its main row's — the
 * command line for Claude (what Aide runs), DSH itself for DSH (partial while its plugin is not there) — as the phone
 * has it, so the desktop and the phone never say two things of one agent (工单 #56).
 */
export function agentEntry(c: MachineConnections, agent: string): { rows: ConnRow[]; main: ConnRow; state: ConnState; text: string } | undefined {
  const rows = c.rows.filter((r) => r.agent === agent);
  if (!rows.length) return undefined;
  const main = rows.find((r) => r.id === agent || r.id === `${agent}-cli`) ?? rows[0];
  return { rows, main, state: main.state, text: main.text };
}

/**
 * Why a found agent is not available, in a word or two: a check with no answer is not a program that fails (工单 #175,
 * as the phone and the machine's list say it).
 */
function brokenText(a: AgentStatus): string {
  if (a.problem === AgentProblem.NOT_FOUND) return t("conn.notInstalled");
  return a.problem === AgentProblem.TIMED_OUT ? t("conn.noAnswer") : t("conn.broken");
}

/**
 * What its state rests on when its last check failed (工单 #201, as a sign-in's 工单 #180-B): what it found, when, and
 * how many checks in a row; for one held (a check with no answer while it worked), that one alone does not count.
 */
export function checkFailureText(a: AgentStatus, now: Date): string | undefined {
  const f = a.lastFailure;
  if (!f) return undefined;
  const at = f.at?.seconds ? new Date(Number(f.at.seconds) * 1000) : undefined;
  const v = { why: f.reason || "—", when: at ? shortTime(at, now) : "—", count: f.inARow };
  // No words of its own (said already, as whyBroken does): when, and how many in a row.
  if (!f.reason && !f.held) return t("conn.checkFailedAt", v);
  return t(f.held ? "conn.checkHeld" : "conn.checkFailed", v);
}

/** Why a found agent can't run: its last failed check, else what the machine said. */
function brokenWhy(a: AgentStatus, now: Date): string | undefined {
  return checkFailureText(a, now) ?? (a.detail || undefined);
}

function claudeRows(a: AgentStatus, now: Date): ConnRow[] {
  const checkedAt = checkedDate(a);
  if (a.checking && !checkedAt) return [{ id: "claude-cli", agent: "claude", title: t("conn.claudeCLI"), state: "checking", text: t("conn.checking") }];
  const rows: ConnRow[] = [];
  const d = a.desktop;
  if (d?.installed || a.problem === AgentProblem.APP_WITHOUT_CLI) {
    rows.push({
      id: "claude-desktop",
      agent: "claude",
      title: "Claude Desktop",
      state: d?.signedIn ? "ok" : "missing",
      text: d?.signedIn ? t("conn.signedIn") : t("conn.signedOut"),
      beyond: d?.signedIn ? "" : undefined,
      lacks: d?.signedIn ? undefined : t("conn.desktopSignedOut"),
      fix: d?.signedIn ? undefined : "signIn",
      checkedAt,
    });
  }
  const cli: ConnRow = { id: "claude-cli", agent: "claude", title: t("conn.claudeCLI"), state: "ok", text: "", checkedAt };
  if (a.available && a.loggedIn) {
    cli.text = a.version ? t("conn.signedInVersion", { version: a.version }) : t("conn.signedIn");
    cli.beyond = a.version ?? "";
  } else if (a.available && a.login?.state === AgentLoginState.WAITING) {
    // Signing in from Aide (工单 #51, #118): no browser is claimed; its address, once printed, is opened on any
    // device, and the code the page shows comes back here.
    cli.state = "checking";
    cli.text = t("conn.loginWaiting");
    cli.lacks = t(a.login.codeSent ? "conn.loginCodeHint" : a.login.url ? "conn.loginUrlHint" : "conn.loginWaitingHint");
    cli.fix = "claudeLogin";
  } else if (a.available && a.loginUnconfirmed) {
    // Its own `auth status` said nothing clear (工单 #108): unconfirmed, never the desktop app's sign-in in its place.
    cli.state = "unknown";
    cli.presence = "unconfirmed";
    cli.text = t("conn.unconfirmed");
    cli.lacks = t("conn.cliUnconfirmed");
    cli.fix = "claudeLogin";
  } else if (a.available) {
    cli.state = "missing";
    cli.text = t("conn.signedOut");
    cli.lacks = loginEnded(a) ?? (d?.signedIn ? t("conn.cliSignedOutDesktopIn") : t("conn.cliSignedOut"));
    cli.fix = "claudeLogin";
  } else if (a.problem === AgentProblem.APP_WITHOUT_CLI) {
    cli.state = "missing";
    cli.text = t("conn.notInstalled");
    cli.lacks = t("conn.appWithoutCLI");
    cli.fix = "claudeCLI";
  } else {
    cli.state = "missing";
    cli.text = brokenText(a);
    cli.lacks = a.problem === AgentProblem.NOT_FOUND ? t("conn.cliNotFound") : brokenWhy(a, now);
    cli.fix = "install";
  }
  rows.push(cli);
  return rows;
}

function dshRows(a: AgentStatus, now: Date): ConnRow[] {
  const checkedAt = checkedDate(a);
  const title = "DSH";
  if (a.checking && !checkedAt) return [{ id: "deepseek", agent: "deepseek", title, state: "checking", text: t("conn.checking") }];
  if (!a.available) {
    return [{ id: "deepseek", agent: "deepseek", title, state: "missing", checkedAt, fix: "install",
      text: brokenText(a),
      lacks: a.problem === AgentProblem.NOT_FOUND ? undefined : brokenWhy(a, now) }];
  }
  // A line a provider, its models listed by their IDs (工单 #136 P18), a long list cut with how many more.
  const models = modelGroups(a.models).map((g) => {
    const shown = g.models.slice(0, 4).join(t("conn.listSeparator"));
    const more = g.models.length > 4 ? t("conn.andMore", { count: g.models.length - 4 }) : "";
    return g.provider ? t("conn.dshModelGroup", { provider: g.provider, models: shown + more }) : shown + more;
  });
  // 工单 #135 P17：DSH 的登录确认口径与连接页同源——未确认登录时不标成绿点「已检测到」，已登录标「已登录」
  const dshUnconfirmed = !a.loggedIn && a.loginUnconfirmed;
  const dshText = a.loggedIn
    ? (a.version ? t("conn.signedInVersion", { version: a.version }) : t("conn.signedIn"))
    : dshUnconfirmed
      ? (a.version ? t("conn.unconfirmedVersion", { version: a.version }) : t("conn.unconfirmed"))
      : (a.version ? t("conn.detectedVersion", { version: a.version }) : t("conn.detected"));
  const rows: ConnRow[] = [{
    id: "deepseek",
    agent: "deepseek",
    title,
    state: dshUnconfirmed ? "partial" : "ok",
    checkedAt,
    text: dshText,
    beyond: a.loggedIn ? (a.version ?? "") : undefined,
    lacks: dshUnconfirmed ? t("conn.agentUnconfirmed", { agent: title }) : undefined,
    note: models.length ? `${t("conn.dshModels")}\n${models.join("\n")}` : undefined,
    // Its dot follows its own label, whatever the plugin's state makes the row's: "已登录" is signed in here as
    // everywhere, "未确认" / "已检测到" unconfirmed (审计 B / P25).
    presence: a.loggedIn ? "signedIn" : "unconfirmed",
  }];
  const b = a.dshBridge;
  const v = bridgeView(b);
  const bridge: ConnRow = { id: "deepseek-bridge", agent: "deepseek", title: t("conn.bridge"), state: "partial", text: t(`conn.bridgeState.${v}`, { version: b?.version ?? "", latest: b?.latestVersion ?? "" }), checkedAt };
  switch (v) {
    case "installed":
      bridge.state = "ok";
      break;
    case "notRunning":
      bridge.lacks = t(b?.offline ? "conn.bridgeClosed" : "conn.bridgeNotRunning");
      bridge.fix = "openDSH";
      break;
    case "starting":
      bridge.state = "checking";
      bridge.lacks = t("conn.bridgeStarting");
      break;
    case "silent":
      bridge.lacks = bridgeSilentText(b);
      bridge.fix = "reinstallBridge";
      break;
    case "noAnswer":
      bridge.lacks = t("conn.bridgeNoAnswer");
      bridge.fix = "reinstallBridge";
      break;
    case "unprepared":
      bridge.lacks = t("conn.bridgeGap");
      bridge.fix = "prepareBridge";
      break;
    case "prepared":
      bridge.lacks = t("conn.bridgeGap");
      bridge.fix = "installBridge";
      break;
    case "outdated":
      bridge.lacks = t("conn.bridgeOutdated");
      bridge.fix = "prepareBridge";
      break;
    case "installing":
      bridge.state = "checking";
      bridge.lacks = t("conn.bridgeInstalling");
      bridge.fix = "installBridge";
      break;
    case "installFailed":
      bridge.lacks = b?.install?.reason || t("conn.bridgeInstallFailed");
      bridge.fix = "installBridge";
      break;
    case "installRestart":
      bridge.lacks = [t("conn.bridgeInstallRestart"), b?.install?.reason].filter(Boolean).join(" ");
      bridge.fix = "openDSH";
      break;
    default:
      bridge.state = "unknown";
  }
  rows.push(bridge);
  // DSH works only partly while its plugin is not there: say so on DSH's own line too.
  if (bridge.state !== "ok") rows[0].state = "partial";
  return rows;
}

/** How its last sign-in from Aide ended, when it ended without it signed in; undefined otherwise. */
function loginEnded(a: AgentStatus): string | undefined {
  switch (a.login?.state) {
    case AgentLoginState.FAILED:
      return t("conn.loginFailed", { why: a.login?.detail || t("conn.loginNoReason") });
    case AgentLoginState.TIMED_OUT:
      return t("conn.loginTimedOut");
    case AgentLoginState.CANCELLED:
      return t("conn.loginCancelled");
    default:
      return undefined;
  }
}

function agentRow(a: AgentStatus, now: Date): ConnRow {
  const r = agentRowOf(a, now);
  // Found, with a check that got no answer held (工单 #201): it shows as it was, and says so.
  const held = a.available && a.lastFailure?.held ? checkFailureText(a, now) : undefined;
  return held ? { ...r, lacks: [r.lacks, held].filter(Boolean).join(" ") } : r;
}

function agentRowOf(a: AgentStatus, now: Date): ConnRow {
  const checkedAt = checkedDate(a);
  const r: ConnRow = { id: a.name, agent: a.name, title: codingAgentTitle(a.name), state: "ok", text: "", checkedAt };
  if (a.checking && !checkedAt) return { ...r, state: "checking", text: t("conn.checking") };
  if (!a.available) {
    return { ...r, state: "missing", text: brokenText(a), lacks: brokenWhy(a, now), fix: "install" };
  }
  // Signing in from Aide (工单 #183: Antigravity's ACP server): under way, it says so; not signed in, the row offers it.
  const inAide = !!a.capabilities?.loginInAide && a.name !== "claude";
  if (inAide && !a.loggedIn && a.login?.state === AgentLoginState.WAITING) return { ...r, state: "checking", text: t("conn.loginWaiting"), lacks: t("conn.loginBrowserHint"), fix: "agentLogin" };
  const loginFix: ConnFix | undefined = inAide ? "agentLogin" : undefined;
  const ended = inAide ? loginEnded(a) : undefined; // its sign-in from Aide just ended without it: said first
  // Its check cannot tell (工单 #112: an ACP agent's sign-in shows only in a session): unconfirmed, never signed in on a guess.
  if (!a.loggedIn && a.loginUnconfirmed) return { ...r, state: "unknown", presence: "unconfirmed", text: t("conn.unconfirmed"), lacks: ended ?? t("conn.agentUnconfirmed", { agent: r.title }), fix: loginFix };
  // Signed out by what its last run said (工单 #180): said so, with its words, and that a test run checks again.
  const seen = !a.loggedIn && a.signInSeen && !a.signInSeen.signedIn ? a.signInSeen : undefined;
  if (seen) return { ...r, state: "missing", text: t("conn.signedOut"), lacks: ended ?? t("conn.agentSignedOutSeen", { agent: r.title, why: seen.why || "—" }), fix: loginFix ?? "signIn" };
  if (!a.loggedIn) return { ...r, state: "missing", text: t("conn.signedOut"), lacks: ended ?? t("conn.agentSignedOut", { agent: r.title }), fix: loginFix ?? "signIn" };
  return { ...r, text: a.version ? t("conn.readyVersion", { version: a.version }) : t("conn.ready"), beyond: a.version ?? "" };
}

// The two kinds of agent.

export type AgentCategory = "personal" | "local";

/** Words that name a coding agent that runs on a machine, as a grant's label may (DSH on X, Codex, …). */
const localWords = /\b(dsh|deepseek|claude code|codex|workbuddy|codebuddy|gemini cli|copilot cli|opencode|qwen code|kimi cli|aide cli)\b/i;

/**
 * Which kind of agent a grant is, by its label (the owner's or the agent's
 * own name for it), with the machine it runs on when the label says:
 * "DSH on work-pc" or "client@work-pc" is a coding agent on the machine
 * work-pc; "Muse", "Grok Bot (cursor.com)" are personal. A coding agent's
 * name (DSH, Codex, …) is local even without its machine; anything else
 * is personal.
 */
export function grantCategory(label: string, machineNames: readonly string[]): { category: AgentCategory; machine?: string } {
  const tail = /^(.+?)\s+on\s+(.+)$/i.exec(label)?.[2] ?? /^[^@\s]+@(\S+)$/.exec(label)?.[1];
  const machine = tail ? machineNames.find((n) => n.toLowerCase() === tail.trim().toLowerCase()) : undefined;
  if (machine) return { category: "local", machine };
  if (kindNamed(label)) return { category: "personal" };
  if (localWords.test(label) || /^client@/i.test(label)) return { category: "local", machine: tail?.trim() };
  return { category: "personal" };
}

/**
 * Which kind of agent a client is (工单 #52): what the owner set, kept with
 * its grant, else what its name tells (grantCategory). Every screen asks
 * this, so the map, the machine page and Hand Work To never disagree.
 */
export function clientCategory(c: Pick<Client, "label" | "category" | "categoryMachineId">, machines: readonly Machine[]): { category: AgentCategory; machine?: string; set: boolean } {
  if (c.category === "personal" || c.category === "local") {
    return { category: c.category, machine: machines.find((m) => m.machineId === c.categoryMachineId)?.machineName, set: true };
  }
  return { ...grantCategory(c.label, machines.map((m) => m.machineName)), set: false };
}

/**
 * Aide's own client logged in on a machine under the name it makes up ("client@<machine>",
 * aide-cli/src/cmd_login.rs): a connection of the account, not an agent (工单 #64), whatever kind it was filed as. The CLI's roster
 * (`aide roster`, and the MCP gateway's) admits by the same rule (is_aide_client in aide-identity, on_roster in aide-cli; 工单 #79).
 */
export function isAideClient(c: Pick<Client, "label">): boolean {
  return /^client@/i.test(c.label.trim());
}

/**
 * The grants split by kind: personal ones (the account's), and coding agents by the machine id they run on ("" when it
 * is not known). Aide's own clients are neither (工单 #64): aideClients lists them by machine id, as connections.
 */
export function grantsByCategory(clients: readonly Client[], machines: readonly Machine[]): { personal: Client[]; local: Map<string, Client[]>; aideClients: Map<string, Client[]> } {
  const personal: Client[] = [];
  const local = new Map<string, Client[]>();
  const aideClients = new Map<string, Client[]>();
  for (const c of clients) {
    if (c.revoked) continue;
    if (isAideClient(c)) {
      const id = machines.find((m) => m.machineName === grantCategory(c.label, machines.map((x) => x.machineName)).machine)?.machineId ?? "";
      aideClients.set(id, [...(aideClients.get(id) ?? []), c]);
      continue;
    }
    const k = clientCategory(c, machines);
    if (k.category === "personal") {
      personal.push(c);
      continue;
    }
    const id = machines.find((m) => m.machineName === k.machine)?.machineId ?? "";
    local.set(id, [...(local.get(id) ?? []), c]);
  }
  return { personal, local, aideClients };
}
