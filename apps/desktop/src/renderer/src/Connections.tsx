import { useTranslation } from "react-i18next";
import { Picker } from "./Picker";
import { useState } from "react";
import type { Client, Machine } from "@aide/proto/local";
import { AgentLoginState, type AgentStatus } from "@aide/proto/machine";
import { agentName, AgentLogo } from "@aide/ui";
import { agentEntry, agoText, bridgeView, clientCategory, codingAgentTitle, dateOf, grantsByCategory, machineConnections, rowPresence, type BotState, type ConnRow } from "@aide/core";
import { Install } from "./dsh/Install";
import { More, Unfold } from "./Fold";
import { local } from "./api";
import { CopyButton, GrantAvatar } from "./components";
import { Icon } from "./icons";
import { presenceDot } from "./presence";
import { accountKey, goneModel, reloginShown, reloginWaiting, signsInFromAide } from "./relogin";
import { errorText, useNow, useStore } from "./store";

// This machine's connections (工单 #49): what its coding agents are
// connected to, in plain words, row by row, from @aide/core's one account
// of it (machineConnections), so this card, Connect Agent and the overview
// never say different things. Each row says what works, what doesn't and
// why, where to fix it, and when it was checked; a finding the machine has
// not confirmed lately says it is unknown rather than pass for now.

/**
 * What an agent's connection rows add under the Connect guide's status line (工单 #193), which says its main row's name,
 * state and when it was checked: of that row only what it adds (DSH's models, signing it in from Aide), then its other
 * rows (Claude Desktop, DSH's plugin) by their short names. Nothing to add, nothing shown.
 */
export function AgentConnection({ m, agent }: { m: Machine; agent: string }) {
  const now = useNow(30_000);
  const e = agentEntry(machineConnections(m, now), agent);
  if (!e) return null;
  const recheck = () => void local.checkAgents({ machineId: m.local ? "" : m.machineId, onPurpose: true }).catch(() => {});
  const others = e.rows.filter((r) => r !== e.main);
  // Its own fixes are the guide's list; signing it in from Aide is a button only this row has.
  const login = e.main.fix === "claudeLogin" || e.main.fix === "agentLogin";
  // What it lacks is the status line again, except how a sign-in from Aide goes or went, and a finding gone stale.
  const signing = m.status?.agents.find((a) => a.name === agent)?.login?.state;
  const lacks = (login && !!signing && signing !== AgentLoginState.SUCCEEDED) || (e.main.state === "unknown" && !e.main.presence) ? e.main.lacks : undefined;
  if (!e.main.note && !lacks && !login && others.length === 0) return null;
  return (
    <div className="cg-conn">
      {e.main.note && <p className="conn-note">{e.main.note}</p>}
      {lacks && <p className="conn-lacks">{lacks}</p>}
      {login && <Fix r={e.main} m={m} recheck={recheck} />}
      {others.length > 0 && (
        <div className="fgroup">
          {others.map((r) => (
            <ConnRowView key={r.id} r={r} m={m} recheck={recheck} logo={false} part when={false} />
          ))}
        </div>
      )}
    </div>
  );
}

const bridgeOf = (m: Machine) => m.status?.agents.find((a) => a.name === "deepseek")?.dshBridge;

/**
 * A plugin of DSH's not installed, too old or not coming up: the state and the install's button say it, and what is
 * wrong is behind the install's 为什么…. Not one that may only need DSH opened, nor how its install went: those are read.
 */
const whyFolds = (r: ConnRow, m: Machine) => r.id === "deepseek-bridge" && ["unprepared", "prepared", "outdated", "silent"].includes(bridgeView(bridgeOf(m)));

/**
 * One connection row: what it is, its state, what that means, its fix, and when it was checked (when: unless the page
 * says that once for all its rows, 工单 #193).
 */
export function ConnRowView({ r, m, recheck, logo = true, bare = false, part = false, when = true, signedIn = false }: { r: ConnRow; m: Machine; recheck: () => void; logo?: boolean; bare?: boolean; part?: boolean; when?: boolean; signedIn?: boolean }) {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  return (
    <div className="frow conn-row" data-state={r.state} role="group" aria-label={r.title}>
      {logo && <span className="conn-logo"><AgentLogo agent={r.agent} size={18} /></span>}
      <div className="conn-main">
        {/* bare: the entry it sits under already says its name and state (an agent with one row, 工单 #53). */}
        {/* part: one of its entry's rows, by its short name, in plain words: the entry above has the one state (工单 #53). */}
        {!bare && part && (
          <div className="conn-line conn-part">
            <span className="conn-part-name">{r.id === "claude-cli" ? t("conn.partCli") : r.id === "deepseek-bridge" ? t("conn.partBridge") : r.title}</span>
            {/* Signed in under an entry that already says so (工单 #196): only what it adds, its version, if anything. */}
            <span>{signedIn && r.beyond !== undefined ? r.beyond : r.text}</span>
          </div>
        )}
        {!bare && !part && (
          <div className="conn-line">
            <b>{r.title}</b>
            <span className="conn-state" data-state={r.state}>
              <i className={`dotc ${presenceDot(rowPresence(r))}`} />
              {r.text}
            </span>
          </div>
        )}
        {r.note && <p className="conn-note">{r.note}</p>}
        {r.lacks && !whyFolds(r, m) && <p className="conn-lacks">{r.lacks}</p>}
        <Fix r={r} m={m} recheck={recheck} />
        {when && <small className="conn-when">{r.checkedAt ? t("conn.checkedAt", { when: agoText(r.checkedAt, now) }) : r.state === "checking" ? "" : t("conn.neverChecked")}</small>}
      </div>
    </div>
  );
}

/**
 * An entry's parts on one quiet line, when each is signed in as the entry above says and adds nothing but its version
 * (工单 #196): "Claude Desktop · 命令行 2.1.330 · 刚刚检测", not a row for each saying little.
 */
export function ConnPartsLine({ rows }: { rows: ConnRow[] }) {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const checked = rows.map((r) => r.checkedAt).find(Boolean);
  const parts = rows.map((r) => {
    const name = r.id === "claude-cli" ? t("conn.partCli") : r.id === "deepseek-bridge" ? t("conn.partBridge") : r.title;
    return r.beyond ? `${name} ${r.beyond}` : name;
  });
  return (
    <p className="conn-parts" role="group" aria-label={rows.map((r) => r.title).join(" · ")}>
      {[...parts, checked ? t("conn.checkedAt", { when: agoText(checked, now) }) : ""].filter(Boolean).join(" · ")}
    </p>
  );
}

/**
 * A bot's status dot class, 1-to-1 with its label on every page (#135 P25, 审计 B): read from its presence, the same
 * enum its connection rows' dots are read from — never from the label's words.
 */
export function botDot(b: { state: Pick<BotState, "presence"> }): string {
  return presenceDot(b.state.presence);
}

/** A coding agent connected to Aide from a machine with a grant of its own (DSH on …): it follows the machine. */
function GrantRow({ g }: { g: Client }) {
  const { t } = useTranslation("common");
  return (
    <div className="frow conn-row" data-state="ok">
      <span className="conn-logo"><GrantAvatar c={g} size="sm" /></span>
      <div className="conn-main">
        <div className="conn-line">
          <b>{agentName(g.label)}</b>
          <span className="conn-state" data-state="ok">
            <i className={`dotc ${presenceDot(g.online ? "online" : "unknown")}`} />
            {g.online ? t("conn.grantOnline") : t("conn.grantIdle")}
          </span>
        </div>
        <p className="conn-lacks">{t("conn.localGrant")}</p>
        <CategoryControl c={g} />
      </div>
    </div>
  );
}

/**
 * The coding agents connected from machine m with grants of their own, on its one list (工单 #53); then Aide's own
 * client logged in there (client@<machine>): a connection of the account on this device, not an agent (工单 #64).
 */
export function LocalGrants({ m }: { m: Machine }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const by = grantsByCategory(st.clients, st.machines);
  const grants = by.local.get(m.machineId) ?? [];
  const clients = by.aideClients.get(m.machineId) ?? [];
  if (!grants.length && !clients.length) return null;
  return (
    <>
      {grants.length > 0 && (
        <div className="fgroup">
          {grants.map((g) => (
            <GrantRow key={g.clientId} g={g} />
          ))}
        </div>
      )}
      {clients.length > 0 && (
        <div className="fgroup" role="list" aria-label={t("conn.aideClients")}>
          {clients.map((c) => {
            const seen = dateOf(c.lastSeen);
            return (
              <div key={c.clientId} className="frow conn-row" role="listitem" data-state={c.online ? "ok" : "unknown"}>
                <span className="conn-logo"><Icon name="terminal" /></span>
                <div className="conn-main">
                  <div className="conn-line">
                    <b>{t("conn.aideClient")}</b>
                    <span className="conn-state" data-state={c.online ? "ok" : "unknown"}>
                      <i className={`dotc ${presenceDot(c.online ? "online" : "unknown")}`} />
                      {c.online ? t("conn.aideClientOnline") : seen ? t("conn.aideClientSeen", { when: agoText(seen, now) }) : t("conn.aideClientNever")}
                    </span>
                  </div>
                  <p className="conn-lacks">{t("conn.aideClientNote", { label: c.label })}</p>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </>
  );
}

/** What fixes a row, where Aide can do or show it; otherwise only what to do, said in lacks. */
function Fix({ r, m, recheck }: { r: ConnRow; m: Machine; recheck: () => void }) {
  const { t } = useTranslation("common");
  const bridge = bridgeOf(m);
  switch (r.fix) {
    case "prepareBridge":
    case "installBridge":
    case "reinstallBridge":
      return <Install machineId={m.machineId} why={whyFolds(r, m) ? r.lacks : ""} packagePath={bridge?.packagePath} install={bridge?.install} reinstall={r.fix === "reinstallBridge"} onPrepared={recheck} />;
    case "claudeCLI":
      return <p className="conn-fix">{t("conn.fixClaudeCLI")}</p>;
    case "claudeLogin":
      return <ClaudeLogin m={m} waiting={r.state === "checking"} />;
    case "agentLogin":
      return <AgentLogin m={m} agent={r.agent} waiting={r.state === "checking"} />;
    case "signIn":
      // Claude Desktop signs in only in its own window (工单 #118): on this computer Aide can open it, no more.
      return r.id === "claude-desktop" && m.local ? (
        <div className="conn-fix conn-acts">
          <button className="btn sm" onClick={() => window.aide?.openExternal("claude://")}>{t("conn.desktopOpen")}</button>
        </div>
      ) : null;
    default:
      return null;
  }
}

/** Claude Code's sign-in from Aide is under way on m. */
export const claudeLoginWaiting = (m: Machine) => m.status?.agents.find((a) => a.name === "claude")?.login?.state === AgentLoginState.WAITING;

/**
 * Signing Claude Code's command line in on m (工单 #51, the owner's choice A; 工单 #118): Aide starts its own sign-in
 * there, which gives an address; no browser on that computer is counted on. The owner opens the address on any device,
 * signs in, and enters the code the page shows here, which goes to the sign-in. Aide never sees the account or the
 * token. The row above says how it goes (starting, the address, checking the code, done, failed, cancelled), from the
 * machine's own report.
 */
export function ClaudeLogin({ m, waiting }: { m: Machine; waiting: boolean }) {
  return <AgentLogin m={m} agent="claude" waiting={waiting} />;
}

/**
 * Signing an agent in from Aide on m: Claude Code's command line (above), or Antigravity's ACP server (工单 #183), whose
 * sign-in finishes in the browser on that computer and takes no code back (AgentLogin.noCode): the button is all the
 * owner does before signing in there; Aide never sees the account or the token. account: one of the agent's accounts
 * there (工单 #191), whose folder the agent writes its sign-in to; none, the one in use.
 */
export function AgentLogin({ m, agent, waiting, account }: { m: Machine; agent: string; waiting: boolean; account?: string }) {
  const { t } = useTranslation("common");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [code, setCode] = useState("");
  const login = m.status?.agents.find((a) => a.name === agent)?.login;
  const url = waiting ? login?.url ?? "" : "";
  const browser = agent !== "claude"; // finishes in the browser on that computer: no code to give back
  const go = (cancel: boolean, given = "") => {
    setBusy(true);
    setError("");
    local.startMachineAgentLogin({ machineId: m.machineId, agent, cancel, code: given, account: account ?? "" }).then(
      () => (setBusy(false), given && setCode("")),
      (e) => (setError(errorText(e)), setBusy(false)),
    );
  };
  const where = m.local ? t("conn.thisComputer") : m.machineName;
  return (
    <div className="conn-fix conn-acts">
      {url && (
        <div className="conn-login" role="group" aria-label={t("conn.loginOpen")}>
          <code className="am-chip sel-text conn-login-url">{url}</code>
          <button className="btn sm primary" onClick={() => window.aide?.openExternal(url)}>{t("conn.loginOpen")}</button>
          <CopyButton icon={false} text={url} label={t("conn.loginCopy")} />
          {!login?.codeSent && !browser && !login?.noCode && (
            <form className="conn-login-code" onSubmit={(e) => (e.preventDefault(), code.trim() && go(false, code.trim()))}>
              <input className="field" aria-label={t("conn.loginCode")} placeholder={t("conn.loginCodePlaceholder")} value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" spellCheck={false} />
              <button className="btn sm primary" type="submit" disabled={busy || !code.trim()}>{t("conn.loginSend")}</button>
            </form>
          )}
        </div>
      )}
      {waiting ? (
        <button className="btn sm" disabled={busy} onClick={() => go(true)}>{t("conn.loginCancel")}</button>
      ) : (
        <button className="btn sm primary" disabled={busy || !(m.online || m.local)} onClick={() => go(false)}>
          {browser ? t("conn.loginAgentOn", { agent: codingAgentTitle(agent), where }) : t("conn.loginOn", { where })}
        </button>
      )}
      {!waiting && <span className="muted">{browser ? t("conn.loginBrowserNote", { where, agent: codingAgentTitle(agent) }) : t("conn.loginNote", { where })}</span>}
      {error && <span className="err" role="alert">{error}</span>}
    </div>
  );
}

/**
 * The account an agent Aide signs in (Claude Code, Antigravity) is signed in to, and switching it, on its entry (工单
 * #238): the account the agent names, or that it names none. "Switch account…" first says what it does, then signs the
 * agent out on its machine and in afresh; its progress (the address to sign in at, cancelling) and what came of it
 * show here, where it was asked, with the default model the new account no longer offers said at once. An agent whose
 * sign-out Aide can't drive says why and what to do by hand, never a button that does nothing.
 */
export function SignedInAccount({ m, a }: { m: Machine; a: AgentStatus }) {
  const { t } = useTranslation("common");
  if (!signsInFromAide(a)) return null;
  return (
    <section aria-label={t("relogin.title")}>
      <div className="bot-sec-h">{t("relogin.title")}</div>
      <div className="fgroup">
        <SignedInRows m={m} a={a} />
      </div>
    </section>
  );
}

/** Its rows alone: the head of the 账号 section on its settings page (bots/AgentAccounts.tsx). */
export function SignedInRows({ m, a }: { m: Machine; a: AgentStatus }) {
  const { t } = useTranslation("common");
  const now = useNow(30_000);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  if (!signsInFromAide(a)) return null;
  const agent = codingAgentTitle(a.name);
  const where = m.local ? t("conn.thisComputer") : m.machineName;
  const l = reloginShown(a, now);
  const account = accountKey(a);
  const waiting = reloginWaiting(a);
  const gone = goneModel(a);
  const reachable = m.online || m.local;
  const run = (p: Promise<unknown>) => {
    setBusy(true);
    setError("");
    p.then(() => setAsking(false), (e) => setError(errorText(e))).finally(() => setBusy(false));
  };
  const relogin = () => run(local.startMachineAgentLogin({ machineId: m.machineId, agent: a.name, relogin: true }));
  // Its sessions then run with the model the new account itself starts with.
  const clearModel = () => run(local.setAgentDefaults({ machineId: m.machineId, defaults: { agent: a.name, speed: a.defaults?.speed, mode: a.defaults?.mode, project: a.defaults?.project } }));
  const action = waiting ? (
    <AgentLogin m={m} agent={a.name} waiting account={l?.account} />
  ) : !a.capabilities?.relogin ? (
    <More line={t("relogin.manualShort", { agent })} label={t("relogin.manualHow")}>
      <p>{t(a.name === "antigravity" ? "relogin.manualAntigravity" : "relogin.manual", { agent, where })}</p>
    </More>
  ) : a.loggedIn || a.loginUnconfirmed ? (
    <>
      <div className="conn-acts">
        <button className="btn sm" disabled={!reachable} aria-expanded={asking} onClick={() => setAsking(!asking)}>{t("relogin.switch")}</button>
        <span className="muted">{t("relogin.switchNote", { agent })}</span>
      </div>
      <Unfold show={asking}>
        <div className="conn-acts">
          <span>{t("relogin.confirm", { agent, where })}</span>
          <button className="btn sm primary" disabled={busy || !reachable} onClick={relogin}>{t("relogin.go")}</button>
          <button className="btn sm" disabled={busy} onClick={() => setAsking(false)}>{t("relogin.back")}</button>
        </div>
      </Unfold>
    </>
  ) : a.name !== "claude" ? (
    // Signed out (a relogin that did not finish leaves it so): signed in again here. Claude Code's sign-in is offered
    // where its state is said, already.
    <AgentLogin m={m} agent={a.name} waiting={false} />
  ) : null;
  const outcome =
    l?.state === AgentLoginState.SUCCEEDED ? t("relogin.done", { agent })
    : l?.state === AgentLoginState.FAILED ? t("relogin.failed", { why: l.detail || t("relogin.noReason") })
    : l?.state === AgentLoginState.TIMED_OUT ? t("relogin.timedOut")
    : l?.state === AgentLoginState.CANCELLED ? t("relogin.cancelled")
    : "";
  return (
    <>
      <div className="frow col" role="status">
        {account === "relogin.unsaidAntigravity" ? (
          <More className="signed-in" line={t("relogin.unsaidShort", { agent })}>
            <p>{t(account)}</p>
          </More>
        ) : (
          <span>{t(account, { agent, as: a.signedInAs })}</span>
        )}
        {waiting && <span className="muted">{t(l?.noCode ? "relogin.waitingBrowser" : "relogin.waiting", { agent, where })}</span>}
        {outcome && <span className={l?.state === AgentLoginState.SUCCEEDED ? "ok" : "err"}>{outcome}</span>}
        {l?.modelsStale && <span className="err">{t("relogin.modelsStale")}</span>}
        {gone && (
          <span className="err">
            {t("relogin.modelGone", { model: gone })}{" "}
            <button className="btn sm" disabled={busy || !reachable} onClick={clearModel}>{t("relogin.clearModel")}</button>
          </span>
        )}
      </div>
      {(action || error) && (
        <div className="frow col">
          {action}
          {error && <span className="err" role="alert">{error}</span>}
        </div>
      )}
    </>
  );
}

/**
 * An agent's kind, as the owner sets it (工单 #52): told from its name until they say otherwise, which then wins
 * everywhere (kept with its grant); "Tell from its name" gives it back. Changing it says what that changes.
 */
export function CategoryControl({ c }: { c: Client }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const k = clientCategory(c, st.machines);
  const [error, setError] = useState("");
  const value = !k.set ? "" : k.category === "personal" ? "personal" : `local:${c.categoryMachineId}`;
  const set = (v: string) => {
    setError("");
    const [category, machineId = ""] = v.split(":");
    local.setClientCategory({ grantId: c.grantId, category, machineId }).then(
      () => st.show(t(category === "" ? "category.cleared" : category === "personal" ? "category.setPersonal" : "category.setLocal")),
      (e) => setError(errorText(e)),
    );
  };
  return (
    <div className="conn-cat">
      <label>
        <span className="muted">{t("category.label")}</span>
        <Picker size="sm" value={value} label={t("category.label")} onChange={set}
          options={[
            { value: "", label: t("category.auto", { kind: k.set ? "" : ` · ${t(k.category === "personal" ? "category.personal" : "category.local")}` }) },
            { value: "personal", label: t("category.personal") },
            ...st.machines.map((m) => ({ value: `local:${m.machineId}`, label: t("category.localOn", { machine: m.machineName }) })),
          ]} />
      </label>
      <span className="muted">{t(k.category === "personal" ? "category.personalMeans" : "category.localMeans")}</span>
      {error && <span className="err" role="alert">{error}</span>}
    </div>
  );
}
