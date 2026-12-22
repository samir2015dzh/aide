import { useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { Client } from "@aide/proto/local";
import {
  agoText, bridgeReminders, bridgesSilent, codingAgentTitle, dateOf, displayTitle, failureLine, isArchivable, pendingQuestion, retryableFailure, silentBurnsOf, teamState,
} from "@aide/core";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { useBurns } from "./burns";
import { opensActivityMonitor, problemBody, problemsOf, problemTitle, severe } from "../health";
import { Icon } from "../icons";
import { archive, senderLine } from "../Sidebar";
import { useStore, type Store } from "../store";
import { QuickAnswer } from "../team";
import { problemText, unwell } from "../doorbells";
import { hostOf, wakeReason } from "../sheets/Wake";
import { agentName } from "@aide/ui";

const day = 86_400_000;

/** Grants that run out within a week. */
export function expiringClients(st: Store, now: Date): Client[] {
  return st.clients.filter((c) => {
    const d = !c.revoked && dateOf(c.expiresAt);
    return d && d.getTime() - now.getTime() < 7 * day;
  });
}

/**
 * What waits on the owner, as "Needs You" lists it: silent quota burns, machines kept from working, sessions that ask
 * or whose turn failed, grants about to expire (a machine only, its own health and sessions). Its count is the
 * overview's tile and the sidebar's mark (工单 #193): one number for one list.
 */
export function needsYou(st: Store, now: Date) {
  const burns = silentBurnsOf(st.machines);
  const team = teamState(st.sessions);
  const expiring = st.status?.machineOnly ? [] : expiringClients(st, now);
  const sick = st.machines.flatMap((m) => problemsOf(m).map((p) => ({ m, p })));
  // Doorbells (工单 #228, #229): one an agent asked for, waiting for the owner to approve it, and one that doesn't get
  // through, never left to break in silence.
  const wakeRequests = st.status?.machineOnly ? [] : st.doorbells.requests;
  const unwellBells = st.status?.machineOnly ? [] : st.doorbells.wakes.filter(unwell);
  // DSH's Aide plugin out of date on a machine (工单 #283): the owner's reminder, until the new one is installed.
  const bridges = bridgeReminders(st.machines);
  // The plugin that does not come up there (工单 #307): nothing goes to DSH until it is installed again.
  const silentBridges = bridgesSilent(st.machines);
  return {
    burns,
    sick,
    bridges,
    silentBridges,
    waiting: team.waiting,
    failed: team.failed,
    expiring,
    wakeRequests,
    unwellBells,
    count: burns.length + sick.length + bridges.length + silentBridges.length + wakeRequests.length + unwellBells.length + team.waiting.length + team.failed.length + expiring.length,
  };
}

/**
 * "Needs You": what waits on the owner. Silent quota burns and machines kept
 * from working first; then the sessions that ask a question, answered here
 * when one click can (docs/her-team.md §14.4), and those whose turn failed;
 * then grants about to expire.
 * A machine only has only its own health here.
 */
export function Attention({ now }: { now: Date }) {
  const { t } = useTranslation("overview");
  const st = useStore();
  const { sick, bridges, silentBridges, waiting, failed, expiring, wakeRequests, unwellBells, count } = needsYou(st, now);
  // The same rows, in the same state, as Usage shows (one shared hold: 工单 #291 #20).
  const { rows: burnRows, stop: stopBurn } = useBurns(now);
  const agentOf = (clientId: string) => {
    const c = st.clients.find((x) => x.clientId === clientId);
    return c ? agentName(c.label) : clientId;
  };
  const who = (clientId: string, name: string) => (name ? `${agentOf(clientId)} · ${name}` : agentOf(clientId));
  // A failed session being retried or archived: its buttons wait for the answer, so a second click sends nothing.
  // inflight is checked at the click, before React shows busy.
  const inflight = useRef(new Set<string>());
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const once = (id: string, action: () => Promise<unknown>) => {
    if (inflight.current.has(id)) return;
    inflight.current.add(id);
    setBusy(new Set(inflight.current));
    void action().finally(() => {
      inflight.current.delete(id);
      setBusy(new Set(inflight.current));
    });
  };
  if (count === 0 && burnRows.length === 0) return null;
  return (
    <section id="ov-attention" aria-label={t("attention.title")}>
      <div className="sec-h">{t("attention.title")}<span className="n">{count}</span></div>
      <div className="card attn" role="list">
        {burnRows.map((row) => {
          const { key, alert, text } = row;
          const sessionTitle = alert.title || st.sessions.find((s) => s.sessionId === alert.sessionId)?.title || alert.sessionId.slice(0, 8);
          const agent = codingAgentTitle(alert.agent || "antigravity");
          const detail =
            row.state === "stopped"
              ? row.note
              : [`${agent} · ${text.what}`, text.evidence, text.turnUse, text.process].filter(Boolean).join(" · ");
          return (
            <Row
              key={key}
              icon={row.state === "stopped" ? "check" : "warn"}
              tint={row.state === "stopped" ? "g" : "r"}
              title={t(alert.kind === "safety_monitor" ? "silentBurn.safetyTitle" : "silentBurn.title", { title: sessionTitle })}
              detail={detail}
              wrap
            >
              {alert.sessionId !== "" && row.state !== "stopped" && (
                <button className="btn soft-accent" data-testid="silent-burn-stop" disabled={row.state === "stopping"} onClick={() => stopBurn(row)}>
                  <Icon name="stop" className="sm" />
                  {row.state === "stopping" ? i18n.t("common:tasks.stopping") : t("silentBurn.stopNow")}
                </button>
              )}
              {alert.sessionId !== "" && (
                <button className="btn" onClick={() => st.select(alert.sessionId)}>
                  {t("attention.open")}
                </button>
              )}
            </Row>
          );
        })}
        {sick.map(({ m, p }) => (
          <Row key={`${m.machineId}:${p.kind}`} icon="warn" tint={severe(p) ? "r" : "y"} title={problemTitle(m, p)} detail={problemBody(p)} wrap>
            {opensActivityMonitor(m, p) ? (
              <button className="btn" onClick={() => window.aide?.openActivityMonitor()}>{i18n.t("common:health.openActivityMonitor")}</button>
            ) : (
              <button className="btn" onClick={() => window.aide?.openSettings(`machines/${m.machineId}`)}>{i18n.t("common:health.view")}</button>
            )}
          </Row>
        ))}
        {silentBridges.map(({ machine, text }) => (
          <Row key={`${machine.machineId}:silent`} icon="warn" tint="y" title={t("attention.bridgeSilent", { machine: machine.machineName })} detail={text} wrap>
            <button className="btn soft-accent" data-testid="bridge-silent-install" onClick={() => st.set({ selection: { kind: "bot", key: `m:${machine.machineId}/deepseek` } })}>
              {t("attention.bridgeSilentInstall")}
            </button>
          </Row>
        ))}
        {bridges.map((r) => (
          <Row
            key={r.key}
            icon="warn"
            tint="y"
            title={t("attention.bridgeOutdated", { machine: r.machine.machineName })}
            detail={[
              r.version && r.latest ? t("attention.bridgeOutdatedVersions", { version: r.version, latest: r.latest }) : "",
              t("attention.bridgeOutdatedDetail"),
              r.since ? t("attention.bridgeOutdatedSince", { when: agoText(r.since, now) }) : "",
            ].filter(Boolean).join(" · ")}
            wrap
          >
            <button className="btn soft-accent" data-testid="bridge-outdated-install" onClick={() => st.set({ selection: { kind: "bot", key: `m:${r.machine.machineId}/deepseek` } })}>
              {t("attention.bridgeOutdatedInstall")}
            </button>
          </Row>
        ))}
        {wakeRequests.map((r) => (
          <Row
            key={r.requestId}
            icon="bell"
            tint="y"
            title={t("attention.wakeRequest", { agent: who(r.clientId, r.name) })}
            detail={
              r.problems.length ? problemText(r.problems[0])
              : r.url ? [r.url, r.authorizationHint].filter(Boolean).join(" · ")
              : t("attention.wakeRequestPaste")
            }
            wrap
          >
            <button
              className="btn soft-accent"
              onClick={() => st.set({ sheet: { kind: "wake", clientId: r.clientId, agent: agentOf(r.clientId), requestId: r.requestId, name: r.name } })}
            >
              {t(r.url ? "attention.wakeApprove" : "attention.wakeSetUp")}
            </button>
          </Row>
        ))}
        {unwellBells.map((w) => (
          <Row
            key={`${w.clientId}:${w.name}`}
            icon="bell"
            tint={w.state === "broken" ? "r" : "y"}
            title={t(w.state === "broken" ? "attention.wakeBroken" : "attention.wakeFailing", { agent: who(w.clientId, w.name), n: w.failures })}
            detail={wakeReason(w.lastStatus, w.reason, w.step, hostOf(w.url))}
            wrap
          >
            <button className="btn" onClick={() => st.set({ sheet: { kind: "wake", clientId: w.clientId, agent: agentOf(w.clientId), wake: w } })}>
              {t("attention.open")}
            </button>
          </Row>
        ))}
        {waiting.map((s) => {
          const q = pendingQuestion(s);
          const words = q?.items.map((i) => i.text || i.header).filter(Boolean).join(" ");
          return (
            <Row key={s.sessionId} icon="q" tint="y" title={displayTitle(s)} detail={words ? `${senderLine(st, s)} · ${words}` : senderLine(st, s)} wrap>
              <QuickAnswer s={s} />
              <button className="btn" onClick={() => st.select(s.sessionId)}>{t("attention.open")}</button>
            </Row>
          );
        })}
        {failed.map((s) => {
          const canRetry = s.createdBy === "owner" && (!s.progress?.lastFailure || retryableFailure(s.progress.lastFailure.kind));
          const pending = busy.has(s.sessionId);
          return (
            <Row key={s.sessionId} icon="alert" tint="r" title={displayTitle(s)} detail={`${senderLine(st, s)} · ${failureLine(s) || i18n.t("common:team.lastTurnFailed")}`}>
              {canRetry && (
                <button
                  className="btn soft-accent"
                  disabled={pending}
                  onClick={() =>
                    once(s.sessionId, () =>
                      st.run(
                        () => local.sendMessage({ sessionId: s.sessionId, text: t("attention.retryPrompt"), attachments: [] }),
                        t("attention.retried", { title: displayTitle(s) }),
                      ),
                    )
                  }
                >
                  <Icon name="retry" className="sm" />
                  {t("attention.retry")}
                </button>
              )}
              {isArchivable(s) && (
                <button className="btn" disabled={pending} onClick={() => once(s.sessionId, () => archive(st, s))}>
                  {t("attention.archive")}
                </button>
              )}
              <button className="btn" onClick={() => st.select(s.sessionId)}>{t("attention.open")}</button>
            </Row>
          );
        })}
        {expiring.map((c) => {
          const days = Math.max(0, Math.ceil(((dateOf(c.expiresAt)?.getTime() ?? 0) - now.getTime()) / day));
          return (
            <Row key={c.clientId} icon="clock" tint="y" title={t("attention.expires", { label: c.label, count: days })} detail={t("attention.expiresDetail")}>
              <button className="btn" onClick={() => st.set({ sheet: { kind: "scope", clientId: c.clientId, renew: true } })}>{t("attention.renew")}</button>
            </Row>
          );
        })}
      </div>
    </section>
  );
}

function Row({ icon, tint, title, detail, wrap, children }: { icon: string; tint: string; title: string; detail: ReactNode; wrap?: boolean; children: ReactNode }) {
  return (
    <div className="arow" role="listitem">
      <span className={`ai ${tint}`}><Icon name={icon} /></span>
      <div className="at">
        <b>{title}</b>
        <span className={wrap ? "wrap" : undefined}>{detail}</span>
      </div>
      <div className="arow-acts">{children}</div>
    </div>
  );
}
