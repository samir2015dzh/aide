import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Workspace } from "@aide/proto/identity";
import type { Project } from "@aide/proto/local";
import { codingAgentIds, codingAgentTitle, defaultScope, projectTitle, scopeComplete, scopeOfClient, scopeSpec, ttlChoices, type ScopeChoice } from "@aide/core";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { Icon } from "../icons";
import { Segmented } from "../Picker";
import { machineName } from "../Sidebar";
import { useStore, type Store } from "../store";
import { ErrorLine, Working, useAction } from "./common";

const key = (p: Project) => `${p.machineId}/${p.projectId}`;

const knownAgentOrder = new Map<string, number>(codingAgentIds.map((id, i) => [id, i]));

function sortAgents(ids: Iterable<string>): string[] {
  return [...new Set(ids)].sort((a, b) => (knownAgentOrder.get(a) ?? 1e9) - (knownAgentOrder.get(b) ?? 1e9) || a.localeCompare(b));
}

/** The coding agents ready on some machine (including custom ACP agents). */
function readyAgents(st: Store): string[] {
  const ready = st.machines.flatMap((m) => (m.status?.agents ?? []).filter((a) => a.available).map((a) => a.name));
  return sortAgents(ready);
}

/** A new agent's scope: every project on this Mac, and every coding agent, including ones installed later. */
export function newScope(st: Store): ScopeChoice {
  const here = st.projects.filter((p) => p.machineId === st.status?.localMachineId).map(key);
  return { ...defaultScope(), allProjects: st.projects.length === 0, projects: new Set(here) };
}

function projectsText(st: Store, s: ScopeChoice): string {
  if (s.allProjects) return i18n.t("sheets:scope.allProjects");
  const picked = st.projects.filter((p) => s.projects.has(key(p)));
  if (!picked.length) {
    const unloaded = [...(s.unloadedProjects ?? [])];
    if (unloaded.length) {
      return unloaded.length <= 3 ? unloaded.join(i18n.t("sheets:scope.separator")) : i18n.t("sheets:scope.projectCount", { count: unloaded.length });
    }
    const unloadedM = [...(s.unloadedMachines ?? [])];
    if (unloadedM.length) {
      return unloadedM.map((id) => machineName(st, id)).join(i18n.t("sheets:scope.separator"));
    }
    return i18n.t("sheets:scope.none");
  }
  // 项目说它的名字，不说 id（工单 #291 #65）
  const names = picked.length <= 3 ? picked.map(projectTitle).join(i18n.t("sheets:scope.separator")) : i18n.t("sheets:scope.projectCount", { count: picked.length });
  const machines = new Set(picked.map((p) => p.machineId));
  return machines.size === 1 ? i18n.t("sheets:scope.onMachine", { machine: machineName(st, picked[0].machineId), names }) : names;
}

function Check({ on, disabled, onClick, children }: { on: boolean; disabled?: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button className={`cb ${on ? "on" : ""} ${disabled ? "dis" : ""}`} role="checkbox" aria-checked={on} aria-disabled={disabled} onClick={() => !disabled && onClick()}>
      <span className={`chk ${on ? "on" : ""}`} aria-hidden="true">{on && <Icon name="check" className="sm" />}</span>
      {children}
    </button>
  );
}

/** A grant's scope as three lines (projects, coding agents, lifetime), each opened to change it. */
export function ScopeRows({ scope, onChange, open: initialOpen = "" }: { scope: ScopeChoice; onChange: (s: ScopeChoice) => void; open?: "" | "p" | "a" }) {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const [open, setOpen] = useState(initialOpen);
  const toggle = (set: ReadonlySet<string>, k: string) => {
    const n = new Set(set);
    if (!n.delete(k)) n.add(k);
    return n;
  };
  const agents = sortAgents([...readyAgents(st), ...scope.agents]);
  const picked = sortAgents(scope.agents);
  const row = (id: "p" | "a", k: string, v: string, opts: ReactNode) => (
    <div className="srow2" role="group" aria-label={k}>
      <div className="top">
        <span className="k">{k}</span>
        <span className="v">{v}</span>
        <button className="link" onClick={() => setOpen(open === id ? "" : id)}>{open === id ? t("scope.ok") : t("scope.change")}</button>
      </div>
      {open === id && <div className="opts">{opts}</div>}
    </div>
  );
  return (
    <>
      <div className="scope">
        {row(
          "p",
          t("scope.projects"),
          projectsText(st, scope),
          <>
            <Check on={scope.allProjects} onClick={() => onChange({ ...scope, allProjects: !scope.allProjects })}>{t("scope.allProjects")}</Check>
            {(() => {
              const groups = new Map<string, Project[]>();
              for (const p of st.projects) {
                const list = groups.get(p.machineId);
                if (list) list.push(p);
                else groups.set(p.machineId, [p]);
              }
              const multi = groups.size > 1;
              return [...groups.entries()].map(([mid, list]) => (
                <div key={mid} className="scope-grp">
                  {multi && <div className="scope-mh">{machineName(st, mid)}</div>}
                  {list.map((p) => (
                    <Check key={key(p)} on={scope.allProjects || scope.projects.has(key(p))} disabled={scope.allProjects} onClick={() => onChange({ ...scope, projects: toggle(scope.projects, key(p)) })}>
                      {machineName(st, p.machineId)} / {projectTitle(p)} <span className="faint">{p.workspace === Workspace.IN_PLACE ? t("scope.inPlace") : t("scope.worktree")}</span>
                    </Check>
                  ))}
                </div>
              ));
            })()}
          </>,
        )}
        {row(
          "a",
          t("scope.codingAgents"),
          scope.allAgents ? t("scope.allAgents") : picked.map(codingAgentTitle).join(t("scope.separator")) || t("scope.none"),
          <>
            <Check on={scope.allAgents} onClick={() => onChange({ ...scope, allAgents: !scope.allAgents })}>{t("scope.allAgents")}</Check>
            {agents.map((a) => (
              // The last one stays: a grant needs at least one coding agent.
              <Check key={a} on={scope.allAgents || scope.agents.has(a)} disabled={scope.allAgents} onClick={() => (scope.agents.size > 1 || !scope.agents.has(a)) && onChange({ ...scope, agents: toggle(scope.agents, a) })}>
                {codingAgentTitle(a)}
              </Check>
            ))}
          </>,
        )}
        <div className="srow2" role="group" aria-label={t("scope.ttl")}>
          <div className="top">
            <span className="k">{t("scope.ttl")}</span>
            <span className="v">{scope.ttlDays ? t("scope.ttlValue", { count: scope.ttlDays }) : t("scope.ttlLongLived")}</span>
            <Segmented
              label={t("scope.ttl")}
              value={scope.ttlDays}
              onChange={(n) => onChange({ ...scope, ttlDays: n })}
              options={ttlChoices.map((n) => ({ value: n, label: n ? t("scope.days", { count: n }) : t("scope.longLived") }))}
            />
          </div>
        </div>
      </div>
      {!scope.allProjects && !scope.projects.size && !(scope.unloadedMachines?.size || scope.unloadedProjects?.size) && <p className="sheet-note warn">{t("scope.needProject")}</p>}
      {!scope.allAgents && !scope.agents.size && <p className="sheet-note warn">{t("scope.needAgent")}</p>}
    </>
  );
}

/** Change / Renew: a new grant, signed in the signer's window, replaces the old one at once. */
export function ScopeSheet({ clientId, renew }: { clientId: string; renew: boolean }) {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const c = st.clients.find((x) => x.clientId === clientId);
  const [scope, setScope] = useState(() => (c ? scopeOfClient(c, st.projects) : defaultScope()));
  const act = useAction();
  const close = () => st.set({ sheet: null });
  if (!c) {
    return (
      <>
        <h3 id="sheet-title">{t("scopeSheet.goneTitle")}</h3>
        <div className="sheet-foot"><button className="btn" onClick={close}>{t("close")}</button></div>
      </>
    );
  }
  const save = async () => {
    const spec = scopeSpec(scope);
    spec.label = c.label;
    spec.taskVisibility = c.spec?.taskVisibility ?? spec.taskVisibility;
    spec.maxConcurrentSessions = c.spec?.maxConcurrentSessions ?? 0;
    if (await act.go(() => local.updateClient({ grantId: c.grantId, spec }))) {
      close();
      st.show(t("scopeSheet.saved", { name: c.label }));
      st.refresh();
    }
  };
  return (
    <>
      <h3 id="sheet-title">{renew ? t("scopeSheet.titleRenew", { name: c.label }) : t("scopeSheet.titleChange", { name: c.label })}</h3>
      <p className="sub">{t("scopeSheet.sub", { name: c.label })}</p>
      <ScopeRows scope={scope} onChange={setScope} open={renew ? "" : "p"} />
      {act.busy && <Working />}
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button className="btn" onClick={close}>{t("cancel")}</button>
        <button className="btn primary" disabled={act.busy || !scopeComplete(scope)} onClick={save}>
          <Icon name="lock" />
          {t("scopeSheet.save")}
        </button>
      </div>
    </>
  );
}

/**
 * A coding agent's scope (工单 #93): the projects of its machine it may work in, one by one; its machine is its own and
 * not chosen. A project that is this agent's alone stays (taking it from its last agent would remove the project).
 */
export function AgentScopeSheet({ machineId, agent }: { machineId: string; agent: string }) {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const projects = st.projects.filter((p) => p.machineId === machineId);
  const mayUse = (p: Project) => p.agents.length === 0 || p.agents.includes(agent);
  const [on, setOn] = useState(() => new Set(projects.filter(mayUse).map(key)));
  const act = useAction();
  const close = () => st.set({ sheet: null });
  const name = codingAgentTitle(agent);
  const only = (p: Project) => p.agents.length === 1 && p.agents[0] === agent;
  const machineAgents = st.machines.find((m) => m.machineId === machineId)?.status?.agents.map((a) => a.name) ?? [];
  const allMachineAgents = sortAgents([...codingAgentIds, ...machineAgents]);
  const save = async () => {
    const changed = projects.filter((p) => on.has(key(p)) !== mayUse(p));
    const done = await act.go(async () => {
      for (const p of changed) {
        const agents = on.has(key(p)) ? [...p.agents, agent] : (p.agents.length > 0 ? p.agents : allMachineAgents).filter((x) => x !== agent);
        await local.addProject({ machineId, projectId: p.projectId, path: p.path, workspace: p.workspace, defaultBaseRef: p.workspace === Workspace.IN_PLACE ? "" : p.defaultBaseRef, description: p.description, agents });
      }
    });
    if (done) {
      close();
      st.show(t("agentScope.saved", { name }));
    }
  };
  return (
    <>
      <h3 id="sheet-title">{t("agentScope.title", { name })}</h3>
      <p className="sub">{t("agentScope.sub", { name, machine: machineName(st, machineId) })}</p>
      <div className="scope">
        <div className="srow2" role="group" aria-label={t("scope.projects")}>
          <div className="opts flat">
            {projects.length === 0 && <p className="sheet-note">{t("agentScope.none")}</p>}
            {projects.map((p) => (
              <Check key={key(p)} on={on.has(key(p))} disabled={only(p)} onClick={() => setOn((s) => { const n = new Set(s); if (!n.delete(key(p))) n.add(key(p)); return n; })}>
                {p.name || p.projectId} <span className="faint">{p.workspace === Workspace.IN_PLACE ? t("scope.inPlace") : t("scope.worktree")}</span>
              </Check>
            ))}
          </div>
        </div>
      </div>
      {act.busy && <Working />}
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button className="btn" onClick={close}>{t("cancel")}</button>
        <button className="btn primary" disabled={act.busy} onClick={save}>{t("agentScope.save")}</button>
      </div>
    </>
  );
}
