import { CategoryControl } from "../Connections";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { create } from "@bufbuild/protobuf";
import { GrantSpecSchema, type Client, type GrantSpec } from "@aide/proto/local";
import { agoText, dateOf, longLived, monthDay, sameDay, updatedDate } from "@aide/core";
import { agentName } from "@aide/ui";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { Icon } from "../icons";
import { AgentName, GrantAvatar } from "../components";
import { hostOf } from "../sheets/common";
import { machineName } from "../Sidebar";
import { useNow, useStore, type Store } from "../store";
import { GoRow, More, Row, SRow, Switch } from "./common";
import { LookSheet } from "./LookSheet";
import { Wakes } from "./Wakes";

/** Whole days until the grant ends (0 once it has). */
function daysLeft(c: Client, now: Date): number {
  const d = dateOf(c.expiresAt);
  return d ? Math.max(0, Math.ceil((d.getTime() - now.getTime()) / 86_400_000)) : 0;
}

/** "30 days left", or, in the last week, "Expires in 4 days" in orange; Her's grant is whole and has no end (docs/her-mesh.md §3.6), and a long-lived one none either. */
function Left({ c, now }: { c: Client; now: Date }) {
  const { t } = useTranslation("settings");
  if (c.herMachineId) return <span>{t("grants.her")}</span>;
  if (longLived(c)) return <span>{t("grants.longLived")}</span>;
  const days = daysLeft(c, now);
  return days <= 7 ? <span className="warn">{t("grants.expiresIn", { count: days })}</span> : <span>{t("grants.daysLeft", { count: days })}</span>;
}

/** Names as a list ("a, b"). */
function list(names: string[]): string {
  return names.join(i18n.t("settings:listSeparator"));
}

/**
 * Who used a grant last, and when, which tells grants apart: "aide 在用 ·
 * 2 分钟前", "3 天前用过". The names are those a hosted app's bots go by; an
 * agent on a computer names its conversations instead.
 */
function usedText(st: Store, c: Client, now: Date): string {
  const mine = st.sessions.filter((s) => s.createdBy === c.clientId).sort((a, b) => (dateOf(b.createdAt)?.getTime() ?? 0) - (dateOf(a.createdAt)?.getTime() ?? 0));
  const seen = dateOf(c.lastSeen);
  const started = dateOf(mine[0]?.createdAt);
  const last = !seen || (started && started > seen) ? started : seen;
  if (!last) return i18n.t("settings:grants.notUsed");
  const names = c.custodian ? [...new Set(mine.map((s) => s.createdAs).filter((n) => n))].slice(0, 2) : [];
  const ago = agoText(last, now);
  return names.length ? i18n.t("settings:grants.usedBy", { names: list(names), ago }) : i18n.t("settings:grants.usedAgo", { ago });
}

/**
 * A grant's name as the list shows them all, one way (工单 #137 P29: `client@<computer>`, `DSH on <machine>` and bare
 * agent names side by side, four styles): one that follows a machine as "name · machine" — the command line Aide logs in on a
 * computer as "Aide 命令行 · <computer>" (it is no agent: 工单 #64) — one that follows the account by its name.
 */
export function grantTitle(label: string): string {
  const cli = /^client@(.+)$/.exec(label);
  if (cli) return i18n.t("settings:grants.cliOn", { machine: cli[1] });
  const on = /^(.+) on (.+)$/.exec(label);
  return on ? `${on[1]} · ${on[2]}` : agentName(label);
}

/** Access: the grants, each opening what it may use and changing or ending it. */
export function Grants({ open, select }: { open: string; select: (id: string) => void }) {
  const { t } = useTranslation("settings");
  const st = useStore();
  const now = useNow(60_000);
  const clients = st.clients.filter((c) => !c.revoked);
  const c = clients.find((x) => x.grantId === open);
  if (c) return <GrantDetail c={c} />;
  return (
    <div className="form">
      {clients.length > 0 ? (
        <div className="fgroup" role="list" aria-label={t("pages.grants")}>
          {clients.map((x) => (
            <GoRow key={x.grantId} icon={<GrantAvatar c={x} size="md" />} title={grantTitle(x.label)} sub={usedText(st, x, now)} onClick={() => select(x.grantId)}>
              <span className="fv-side">
                <Left c={x} now={now} />
              </span>
            </GoRow>
          ))}
        </div>
      ) : (
        <div className="fgroup">
          <div className="frow muted">{t("grants.none")}</div>
        </div>
      )}
      {/* Connecting an agent is the Connect page's, once (工单 #137 P29): here a way there, not a second door. */}
      <p className="set-note">
        {t("grants.note")} <button className="link" onClick={() => window.aide?.openSettings("connect/assistants")}>{t("grants.toConnect")}</button>
      </p>
    </div>
  );
}

/**
 * bare: on its bot's settings page (工单 #97), whose head already says who it is: its expiry as a row of its own.
 * look: its name and face are offered here (a coding agent's are its contact's, on that page, so not again).
 */
export function GrantDetail({ c, bare = false, look = true }: { c: Client; bare?: boolean; look?: boolean }) {
  const { t } = useTranslation("settings");
  const st = useStore();
  const now = useNow(30_000);
  const all = st.sessions.filter((s) => s.createdBy === c.clientId);
  const today = all.filter((s) => sameDay(updatedDate(s), now)).length;
  const expires = dateOf(c.expiresAt);
  const seen = dateOf(c.lastSeen);
  const agents = (c.spec?.agents ?? []).filter((a) => a !== "*");
  const projects = (c.spec?.projectIds ?? []).filter((p) => p !== "*");
  const machines = (c.spec?.machineIds ?? []).filter((m) => m !== "*");
  const name = grantTitle(c.label);
  const [editing, setEditing] = useState(false);
  const scope = (renew: boolean) => st.set({ sheet: { kind: "scope", clientId: c.clientId, renew } });
  const long = longLived(c);
  // The grant signed again with one thing changed (Touch ID / Windows Hello); what else it may use stays.
  const respec = (change: Partial<Pick<GrantSpec, "ttlDays" | "machineExec">>): GrantSpec => ({ ...(c.spec ?? create(GrantSpecSchema)), ...change });
  const makeLongLived = () => st.run(() => local.updateClient({ grantId: c.grantId, spec: respec({ ttlDays: 0 }) }), t("grants.madeLongLived", { name }));
  const allowExec = (on: boolean) =>
    st.run(() => local.updateClient({ grantId: c.grantId, spec: respec({ machineExec: on }) }), t(on ? "grants.execOn" : "grants.execOff", { name }));
  const rename = () => setEditing(true);
  const revoke = () =>
    st.set({
      sheet: {
        kind: "confirm",
        title: t("grants.disconnectTitle", { name }),
        message: t("grants.disconnectMessage"),
        button: t("grants.disconnectButton"),
        run: async () => {
          const r = await local.revokeClient({ grantId: c.grantId });
          const offline = r.acks.filter((a) => !a.ok).map((a) => a.machineName);
          st.show(offline.length ? t("grants.disconnectedOffline", { name, machines: list(offline) }) : t("grants.disconnected", { name }));
        },
      },
    });
  return (
    <div className="form">
      {!bare && <div className="dhero">
        <button className="dhero-av" aria-label={t("grants.renameTitle")} onClick={rename}>
          <GrantAvatar c={c} size="xl" />
        </button>
        <div>
          <b>{name}</b>
          <span>
            {!c.herMachineId && !long && <>{t("grants.validUntil", { date: expires ? monthDay(expires) : "—" })} · </>}
            <Left c={c} now={now} />
          </span>
        </div>
      </div>}
      <div>
        {/* bare: under its bot's 接入凭据 heading, which heads these rows (工单 #193: no heading right under a heading). */}
        {!bare && <div className="fhead">{t("grants.canUse")}</div>}
        <div className="fgroup">
          {bare && (
            <Row k={t("grants.validity")}>
              {!c.herMachineId && !long && <>{t("grants.validUntil", { date: expires ? monthDay(expires) : "—" })} · </>}
              <Left c={c} now={now} />
            </Row>
          )}
          <Row k={t("grants.projects")}>{projects.length ? list(projects) : t("grants.allProjectsLater")}</Row>
          <Row k={t("grants.machines")}>{machines.length ? list(machines.map((id) => machineName(st, id))) : t("grants.allMachinesLater")}</Row>
          <Row k={t("grants.codingAgents")}>{agents.length ? agents.map((a) => <AgentName key={a} agent={a} full />) : t("grants.allCodingAgents")}</Row>
          {c.custodian && <Row k={t("grants.through")}>{t("grants.throughValue", { server: hostOf(c.custodian) })}</Row>}
        </div>
      </div>
      {/* Its kind (工单 #52): told from its name until the owner says otherwise here. */}
      {!c.herMachineId && (
        <div className="fgroup">
          <div className="frow">
            <CategoryControl c={c} />
          </div>
        </div>
      )}
      {/* The ops channel (docs/machine-ops.md): a scope of its own, off until the owner turns it on here. */}
      {!c.herMachineId && (
        <div className="fgroup">
          <SRow title={t("grants.exec")} desc={t("grants.execDesc")}>
            <Switch on={c.spec?.machineExec ?? false} label={t("grants.exec")} set={allowExec} />
          </SRow>
        </div>
      )}
      {/* What can be done to it, as rows of one group, the destructive one apart (工单 #68: Apple's settings, no loose buttons). */}
      <div className="fgroup">
        {look && <button className="frow act" onClick={rename}>{t("grants.rename")}<Icon name="chevR" className="sm chev" /></button>}
        {/* Her's grant has no scope or expiry to change (UpdateClient refuses it). */}
        {!c.herMachineId && <button className="frow act" onClick={() => scope(false)}>{t("grants.changeScope")}<Icon name="chevR" className="sm chev" /></button>}
        {!c.herMachineId && !long && <button className="frow act" onClick={() => scope(true)}>{t("grants.renew")}<Icon name="chevR" className="sm chev" /></button>}
        {!c.herMachineId && !long && <button className="frow act" onClick={makeLongLived}>{t("grants.makeLongLived")}</button>}
      </div>
      <div className="fgroup">
        <button className="frow act danger" onClick={revoke}>{t("grants.disconnect")}</button>
      </div>
      <Wakes c={c} />
      {editing && <LookSheet c={c} st={st} close={() => setEditing(false)} />}
      <More>
        <div className="fgroup">
          <div className="frow">
            <span className="fl">{t("grants.sessions")}</span>
            <span className="fv">
              {t("grants.sessionCount", { today, total: all.length })}
              <button className="btn sm" disabled={all.length === 0} onClick={() => (window.aide?.showInMain({ grant: c.clientId }), window.close())}>
                {t("showInMain")}
              </button>
            </span>
          </div>
          {(c.online || seen) && <Row k={t("grants.lastOnline")}>{c.online ? t("grants.now") : agoText(seen!, now)}</Row>}
          <Row k={t("grants.fingerprint")}>
            <span className="mono sel-text">{c.fingerprint}</span>
          </Row>
        </div>
      </More>
    </div>
  );
}
