import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { type Bot, stateDetail } from "@aide/core";
import { botLook } from "@aide/core/avatar";
import type { Machine } from "@aide/proto/local";
import type { AgentStatus } from "@aide/proto/machine";
import { AgentPage, hideAgent, PauseSection, UsageLine, usageText } from "../AgentList";
import { AgentAccounts } from "./AgentAccounts";
import { local } from "../api";
import { ClaudeLogin, claudeLoginWaiting } from "../Connections";
import { More, Unfold } from "../Fold";
import { reloginWaiting, signsInFromAide } from "../relogin";
import { Icon } from "../icons";
import { BackButton } from "../SessionHead";
import { Check, Picker } from "../Picker";
import { GrantDetail } from "../settings/Grants";
import { Row, Switch } from "../settings/common";
import { blankPersona, lookFields } from "../sheets/Contacts";
import { errorText, useNow, useStore } from "../store";
import { shortUsageGroup } from "../composerTelemetry";
import { usageWindow, warmupWindow } from "../plainWords";
import { BotPill } from "./Bots";
import { BotFace, PersonaFace } from "./BotFace";

/**
 * A bot's settings, a page of their own (工单 #97): its page keeps its state, its conversations and what it is working
 * on; every setting it has is here, each once, with the way back to its page. A coding agent's: how it stands (its
 * plan's usage with it), what it may use, its kind, its name and face, its projects and how it runs, pausing it, its
 * grant when it has one, and taking it off Aide. A personal agent's: how it stands and its grant (what it may use, its
 * kind, running commands, its name and face, disconnecting it). Drawn as its page's column was (a grouped page); its
 * look waits on the Fluent design (工单 #107).
 */
export function BotSettings({ b, m }: { b: Bot; m?: Machine }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const coding = !!m && !!b.agent && !b.key.startsWith("c:");
  const back = () => st.set({ selection: { kind: "bot", key: b.key } });
  return (
    <div className="bot-page" role="region" aria-label={t("bots.settingsOf", { name: b.name })}>
      <header className="bot-head drag">
        <BackButton to={t("bots.settingsBack", { name: b.name })} onClick={back} />
        <BotFace b={b} size={44} dot still />
        <div className="bot-head-t">
          <div className="bot-head-l1">
            <h1>{t("bots.settings")}</h1>
            <BotPill b={b} />
          </div>
          {/* The machine it runs on can't be changed: said once, here, not as a setting of its own. */}
          {coding && <div className="bot-head-l2">{t("agentSettings.machineValue", { machine: m!.machineName })}</div>}
        </div>
      </header>
      <div className="bot-bench bset">
        <div className="bset-col">
          <Connection b={b} m={coding ? m : undefined} />
          {coding && <AgentSettings b={b} m={m!} />}
          {b.client && (
            <section aria-label={t("bots.grant")}>
              <div className="bot-sec-h">{t("bots.grant")}</div>
              {/* A coding agent's name and face are its contact's (above), so its grant's look isn't offered again here. */}
              <GrantDetail c={b.client} bare look={!coding} />
            </section>
          )}
          {coding && <Hide b={b} m={m!} />}
        </div>
      </div>
    </div>
  );
}

/**
 * How it stands beyond the word its head's pill says (工单 #193: said once): what the state adds (its version, when it
 * was last seen), signing Claude Code in, and its plan's usage. Nothing to add, no section.
 */
function Connection({ b, m }: { b: Bot; m?: Machine }) {
  const { t } = useTranslation("common");
  const tf = useTranslation("firstrun").t;
  const st = useStore();
  const now = useNow(30_000);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshErr, setRefreshErr] = useState("");
  const detail = stateDetail(b.state);
  const a = m?.status?.agents.find((x) => x.name === b.agent);
  // A relogin under way shows where it was asked (工单 #238: its account section below), not twice.
  const login = !!m && b.state.fix === "claudeLogin" && !(a && reloginWaiting(a));
  const usage = a ? usageText(a, tf, now) : "";
  if (!detail && !login && !usage) return null;
  const refreshUsage = async () => {
    if (!m || !b.agent || refreshing) return;
    setRefreshing(true);
    setRefreshErr("");
    try {
      await local.checkAgents({ machineId: m.machineId, onPurpose: true, agent: b.agent });
      await st.refresh();
    } catch (e) {
      setRefreshErr(errorText(e));
    } finally {
      setRefreshing(false);
    }
  };
  return (
    <section aria-label={t("bots.connection")}>
      <div className="bot-sec-h">{t("bots.connection")}</div>
      <div className="fgroup">
        {detail && <div className="frow bot-state-row muted">{detail}</div>}
        {login && (
          <div className="frow">
            <ClaudeLogin m={m!} waiting={claudeLoginWaiting(m!)} />
          </div>
        )}
        {usage && (
          <Row k={t("agentSettings.usage")}>
            <span className="agent-usage">
              <UsageLine a={a!} now={now} />
            </span>
            {m && b.agent && (
              <button type="button" className="btn sm" disabled={refreshing} onClick={() => void refreshUsage()}>
                {refreshing ? tf("prepare.usageRefreshing") : tf("prepare.usageRefresh")}
              </button>
            )}
            {refreshErr && <span className="err">{refreshErr}</span>}
          </Row>
        )}
      </div>
    </section>
  );
}

/**
 * A coding agent's own settings (工单 #93), laid out as a connected agent's grant page is (GrantDetail): its kind (told from what it is until the owner says otherwise, #52), its name and
 * face, its projects and how it runs, and pausing it. An agent its machine found has no grant: what a grant has and it
 * hasn't (expiry, the exec channel, a fingerprint) is not shown. One with a grant of its own (DSH) has its kind on that
 * grant's part, so not here.
 */
function AgentSettings({ b, m }: { b: Bot; m: Machine }) {
  const { t } = useTranslation("common");
  const a = m.status?.agents.find((x) => x.name === b.agent);
  return (
    <>
      {!b.client && a && (
        <section aria-label={t("category.label")}>
          <div className="fgroup">
            <div className="frow">
              <AgentCategoryControl m={m} agent={b.agent} category={a.category} />
            </div>
          </div>
        </section>
      )}
      {!b.client && a && b.agent === "antigravity" && <ClientNameControl m={m} agent={b.agent} name={a.clientName} />}
      {!b.client && a && b.agent === "antigravity" && <KickoffPackControl m={m} agent={b.agent} enabled={a.kickoffPack} guidance={a.kickoffGuidance} />}
      {!b.client && a && (signsInFromAide(a) || a.accounts.length > 0) && <AgentAccounts m={m} a={a} />}
      <Identity b={b} m={m} />
      {/* The home of its model, projects, pausing and hiding (工单 #193): the machine's page links here. */}
      <AgentPage m={m} agent={b.agent} bare />
      {/* Its automatic quota warm-up (工单 #222), beside its defaults (#220). */}
      {!b.client && a?.quotaWarmup && <QuotaWarmupControl m={m} a={a} />}
      {/* Stopping it (until resumed, or until its usage resets). */}
      {a && <PauseSection a={a} m={m} />}
    </>
  );
}

/**
 * A setting that is on or off: its name, one short line, and the rest behind 说明… (more); what it needs while on, or
 * asks before it goes on, in rows of its own under it.
 */
function SwitchCard({ title, line, more, on, set, busy, error, children }: { title: string; line: string; more: ReactNode; on: boolean; set: (on: boolean) => void; busy: boolean; error: string; children?: ReactNode }) {
  return (
    <section aria-label={title}>
      <div className="fgroup">
        <div className="frow sw-card">
          <div className="ft">
            <div>{title}</div>
            <More line={line}>{more}</More>
          </div>
          <Switch on={on} label={title} set={set} disabled={busy} />
        </div>
        {children}
        {error && (
          <div className="frow">
            <span className="err" role="alert">
              {error}
            </span>
          </div>
        )}
      </div>
    </section>
  );
}

/**
 * Its name and face, once (工单 #97: the settings' row and the names-and-faces block were the same thing twice): the
 * owner's contacts for it (docs/personas.md), the first its name and face in the roster, each with a pencil (工单 #65);
 * none yet is a short button, no sentence standing in for a name.
 */
function Identity({ b, m }: { b: Bot; m: Machine }) {
  const st = useStore();
  const { t } = useTranslation("common");
  return (
    <section aria-label={t("agentSettings.rename")}>
      <div className="bot-sec-h">{t("agentSettings.rename")}</div>
      <div className="fgroup">
        {b.personas.map((p) => (
          <div key={p.personaId} className="frow bot-persona">
            <PersonaFace b={b} p={p} size={28} />
            <span className="bot-persona-t">
              <b>{p.name}</b>
              <span className="muted">{[p.projectId, p.model, p.effort, p.mode].filter(Boolean).join(" · ")}</span>
            </span>
            <button className="tb" title={t("bots.identityEditTip", { name: p.name })} aria-label={t("bots.identityEditTip", { name: p.name })} onClick={() => st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...p } } })}>
              <Icon name="edit" />
            </button>
          </div>
        ))}
        <button className="frow act" title={t("bots.identityAddTip")} onClick={() => st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...(b.personas.length ? {} : lookFields(botLook(b))), machineId: m.machineId, agent: b.agent, name: b.personas.length ? "" : b.name } } })}>
          <Icon name="plus" className="sm" />
          {t(b.personas.length ? "bots.identityAdd" : "bots.identityFirst")}
        </button>
      </div>
    </section>
  );
}

/** Taking it off Aide's lists (SetAgentHidden); deleting its entry for good goes with this too (工单 #82). */
function Hide({ b, m }: { b: Bot; m: Machine }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const a = m.status?.agents.find((x) => x.name === b.agent);
  if (!a || a.hidden) return null;
  // At once, with an undo, as on the machine's agent page (工单 #291 #46).
  const hide = () => hideAgent(st, m, b.agent, b.name);
  return (
    <section aria-label={t("agentSettings.hide")}>
      <div className="fgroup">
        <button className="frow act danger" onClick={hide}>{t("agentSettings.hide")}</button>
      </div>
      <div className="ag-note">
        <More line={t("agentSettings.hideShort", { machine: m.machineName })}>
          <p>{t("agentSettings.hideMessage", { machine: m.machineName })}</p>
        </More>
      </div>
    </section>
  );
}

/**
 * Its kind (工单 #52, #93): told from what it is (a coding agent of its machine) until the owner files it otherwise;
 * kept with the agent on its machine, so every screen says the same; "told from what it is" again clears the say.
 */
function AgentCategoryControl({ m, agent, category }: { m: Machine; agent: string; category: string }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [error, setError] = useState("");
  const set = (v: string) => {
    setError("");
    local.setAgentCategory({ machineId: m.machineId, agent, category: v }).then(
      () => st.show(t(v === "" ? "category.cleared" : v === "personal" ? "category.setPersonal" : "category.setLocal")),
      (e) => setError(errorText(e)),
    );
  };
  const personal = category === "personal";
  return (
    <div className="conn-cat">
      <label>
        <span className="muted">{t("category.label")}</span>
        <Picker size="sm" value={category} label={t("category.label")} onChange={set}
          options={[
            { value: "", label: t("category.auto", { kind: category ? "" : ` · ${t("category.local")}` }) },
            { value: "personal", label: t("category.personal") },
            { value: "local", label: t("category.localOn", { machine: m.machineName }) },
          ]} />
      </label>
      <span className="muted">{t(personal ? "agentSettings.personalMeans" : "category.localMeans")}</span>
      {error && <span className="err" role="alert">{error}</span>}
    </div>
  );
}

/**
 * Connecting to Antigravity as T3 Code (工单 #187): its server offers its models other than Gemini only to the clients
 * it knows by name, T3 Code's among them. Off unless the owner turns it on, told what it costs there and then; kept
 * with the agent on its machine, which asks for its models again at once.
 */
function ClientNameControl({ m, agent, name }: { m: Machine; agent: string; name: string }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const on = name === "t3-code";
  const set = (v: boolean) => {
    setAsking(false);
    setError("");
    setBusy(true);
    local
      .setAgentClientName({ machineId: m.machineId, agent, clientName: v ? "t3-code" : "" })
      .then(
        () => st.show(t(v ? "clientName.on" : "clientName.off")),
        (e) => setError(errorText(e)),
      )
      .finally(() => setBusy(false));
  };
  return (
    <SwitchCard
      title={t("clientName.title")}
      line={t("clientName.short")}
      more={
        <>
          <p>{t("clientName.means")}</p>
          <p>{t("clientName.cost")}</p>
        </>
      }
      on={on}
      set={(v) => (v ? setAsking(!asking) : set(false))}
      busy={busy}
      error={error}
    >
      {/* What it costs, where it is agreed to (工单 #187). */}
      <Unfold show={asking && !on}>
        <div className="frow col" role="group" aria-label={t("clientName.ask")} onKeyDown={(e) => e.key === "Escape" && (e.preventDefault(), setAsking(false))}>
          <span>{t("clientName.cost")}</span>
          <div className="conn-acts">
            <button className="btn sm primary" autoFocus onClick={() => set(true)}>{t("clientName.go")}</button>
            <button className="btn sm" onClick={() => setAsking(false)}>{t("clientName.back")}</button>
          </div>
        </div>
      </Unfold>
    </SwitchCard>
  );
}

/**
 * Its automatic quota warm-up (工单 #222): on, the machine starts each usage window the moment it may start — when its
 * 5-hour or weekly window resets (as its usage reading says), and/or at daily times — with one "hi" on its cheapest
 * model. Here: whether it is on and when it warms, how it stands (waiting for a reading, the next reset it waits for,
 * stopped and why), and what it sent, with what it cost. Waiting for a reading, it says why in words, that its daily
 * times still go and when it reads again, with what the reading or the agent said folded under it (工单 #278).
 */
function QuotaWarmupControl({ m, a }: { m: Machine; a: AgentStatus }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const w = a.quotaWarmup!;
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [times, setTimes] = useState(w.dailyTimes.join(", "));
  const [allRecords, setAllRecords] = useState(false);
  const save = (next: { enabled?: boolean; onReset?: boolean; dailyTimes?: string[] }, said: string) => {
    setError("");
    setBusy(true);
    // Turned on with nothing chosen yet: at each reset.
    const firstOn = next.enabled === true && !w.onReset && w.dailyTimes.length === 0;
    local
      .setAgentQuotaWarmup({
        machineId: m.machineId,
        agent: a.name,
        enabled: next.enabled ?? w.enabled,
        onReset: next.onReset ?? (firstOn ? true : w.onReset),
        dailyTimes: next.dailyTimes ?? w.dailyTimes,
      })
      .then(
        async () => {
          st.show(said);
          await st.refresh();
        },
        (e) => setError(errorText(e)),
      )
      .finally(() => setBusy(false));
  };
  const parsed = times.split(/[,，\s]+/).map((x) => x.trim()).filter(Boolean);
  // Kept sorted, once each, as the machine keeps them.
  const timesChanged = [...new Set(parsed)].sort().join(",") !== w.dailyTimes.join(",");
  const when = (ts?: { seconds: bigint }) => (ts ? new Date(Number(ts.seconds) * 1000).toLocaleString() : "");
  const state = !w.enabled
    ? ""
    : w.state === "stopped"
      ? t("quotaWarmup.stopped", { detail: w.detail })
      : w.state === "waiting_reading"
        ? [
            t("quotaWarmup.waitingReading", { why: t(`quotaWarmup.reason.${w.reason || "other"}`, { defaultValue: t("quotaWarmup.reason.other") }) }),
            w.dailyTimes.length > 0 ? t("quotaWarmup.dailyGoes") : "",
            w.rereadAt ? t("quotaWarmup.rereadAt", { at: when(w.rereadAt) }) : "",
          ]
            .filter(Boolean)
            .join(t("quotaWarmup.sep"))
        : w.state === "running"
          ? t("quotaWarmup.running")
          : w.nextResetAt
            ? t("quotaWarmup.watching", { at: when(w.nextResetAt) })
            : t("quotaWarmup.watchingNone");
  const records = allRecords ? w.records : w.records.slice(0, 5);
  const cost = w.records.reduce((sum, r) => sum + r.costUsd, 0);
  return (
    <SwitchCard
      title={t("quotaWarmup.title")}
      line={t("quotaWarmup.short")}
      more={<p>{t("quotaWarmup.means")}</p>}
      on={w.enabled}
      set={(on) => save({ enabled: on }, t(on ? "quotaWarmup.on" : "quotaWarmup.off"))}
      busy={busy}
      error={error}
    >
      <Unfold show={w.enabled}>
        <div className="frow col">
          <div className="qw-opt">
            <Check on={w.onReset} label={t("quotaWarmup.onReset")} disabled={busy} set={(on) => save({ onReset: on }, t("quotaWarmup.saved"))} />
            <span>{t("quotaWarmup.onReset")}</span>
          </div>
          <div className="qw-opt">
            <span>{t("quotaWarmup.daily")}</span>
            <input
              className="qw-times"
              aria-label={t("quotaWarmup.daily")}
              placeholder={t("quotaWarmup.timesHint")}
              value={times}
              disabled={busy}
              onChange={(e) => setTimes(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && timesChanged && save({ dailyTimes: parsed }, t("quotaWarmup.saved"))}
            />
            {timesChanged && (
              <button className="btn sm" disabled={busy} onClick={() => save({ dailyTimes: parsed }, t("quotaWarmup.saved"))}>
                {t("quotaWarmup.saveTimes")}
              </button>
            )}
          </div>
          <span className={`qw-state ${w.state}`} role="status">
            {state}
          </span>
          {w.state === "waiting_reading" && w.detail && (
            <details className="fold qw-raw">
              <summary>{t("quotaWarmup.raw")}</summary>
              <pre className="kickoff-pre">{w.detail}</pre>
            </details>
          )}
        </div>
      </Unfold>
      {w.records.length > 0 && (
        <div className="frow col" role="list" aria-label={t("quotaWarmup.records")}>
          <span className="muted">{t("quotaWarmup.recordsHead", { count: w.records.length, cost: cost.toFixed(4) })}</span>
          {records.map((r, i) => (
            <span key={i} role="listitem" className={`qw-rec ${r.ok ? "" : "err"}`}>
              {[
                when(r.at),
                t(`quotaWarmup.trigger.${r.trigger}`, { defaultValue: r.trigger }),
                // 窗口说成话，不露原始窗口名（工单 #291 #65）
                r.windows
                  .map((id) => {
                    const { group, key } = warmupWindow(id);
                    const w = usageWindow(key);
                    return [shortUsageGroup(group), t(`usageWindow.${w.key}`, { count: w.count, model: w.model })].filter(Boolean).join(" ");
                  })
                  .join(t("listSeparator")),
                r.model,
                t("quotaWarmup.tokens", { in: r.inputTokens, out: r.outputTokens }),
                r.costUsd > 0 ? `$${r.costUsd.toFixed(4)}` : "",
                r.ok ? t("quotaWarmup.ok") : t("quotaWarmup.failed", { error: r.error }),
              ]
                .filter(Boolean)
                .join(" · ")}
            </span>
          ))}
          {w.records.length > 5 && (
            <button className="link" onClick={() => setAllRecords(!allRecords)}>
              {t(allRecords ? "quotaWarmup.fewer" : "quotaWarmup.all", { count: w.records.length })}
            </button>
          )}
        </div>
      )}
    </SwitchCard>
  );
}

/**
 * Startup workspace snapshot & stage-checklist guidance pack for Antigravity (工单 #209).
 */
function KickoffPackControl({ m, agent, enabled, guidance }: { m: Machine; agent: string; enabled: boolean; guidance: string }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const set = (next: boolean) => {
    setError("");
    setBusy(true);
    local
      .setAgentKickoffPack({ machineId: m.machineId, agent, enabled: next })
      .then(
        async () => {
          st.show(t(next ? "kickoffPack.on" : "kickoffPack.off"));
          await st.refresh();
        },
        (e) => setError(errorText(e)),
      )
      .finally(() => setBusy(false));
  };
  return (
    <SwitchCard
      title={t("kickoffPack.title")}
      line={t("kickoffPack.short")}
      more={
        <>
          <p>{t("kickoffPack.means")}</p>
          {guidance !== "" && (
            <details className="fold kickoff-details">
              <summary className="link">{t("kickoffPack.viewGuidance")}</summary>
              <pre className="mono sel-text kickoff-pre">{guidance}</pre>
            </details>
          )}
        </>
      }
      on={enabled}
      set={set}
      busy={busy}
      error={error}
    />
  );
}
