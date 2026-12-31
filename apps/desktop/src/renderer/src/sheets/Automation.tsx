import { useState, type FormEvent } from "react";
import { useCloseSheet, useSheetDirty } from "./close";
import { useTranslation } from "react-i18next";
import type { AutomationEntry, AutomationZone } from "@aide/proto/local";
import { projectTitle } from "@aide/core";
import { AgentLogo, codingAgentTitle } from "@aide/ui";
import { Unfold } from "../Fold";
import { agentSettings, clock, kindName, kindNumber, kinds, zoneText, type Day, type KindName } from "../automations";
import { Icon } from "../icons";
import { local } from "../api";
import { Choice, ClockField, Picker, Segmented, Stepper, clockValid } from "../Picker";
import { useStore } from "../store";
import { ErrorLine, useAction } from "./common";

/**
 * Making an automation (工单 #189, docs/automations.md), or changing one: its name, where it works (a machine, one
 * of its projects, an agent that project allows), its schedule on the machine's own clock, and its prompt. A new one
 * is made turned off, and the sheet says so. The machine checks it all; what it refuses stays here as it said it.
 */
export function AutomationSheet({ entry, zones }: { entry?: AutomationEntry; zones: AutomationZone[] }) {
  const { t } = useTranslation("sheets");
  const ts = useTranslation("settings").t;
  const st = useStore();
  const was = entry?.automation;
  const online = st.machines.filter((m) => m.online || m.local);
  const [mid, setMid] = useState(entry?.machineId ?? online.find((m) => m.local)?.machineId ?? online[0]?.machineId ?? "");
  const machine = st.machines.find((m) => m.machineId === mid);
  // The machine chosen stays listed when it goes offline, said offline; nothing is saved to it then (工单 #291 #12).
  const away = !!machine && !machine.online && !machine.local;
  const listed = away && machine ? [...online, machine] : online;
  const projects = st.projects.filter((p) => p.machineId === mid);
  const [projectChosen, setProject] = useState(was?.projectId ?? "");
  const project = projects.find((p) => p.projectId === projectChosen) ?? (was ? undefined : projects[0]);
  const agents = (machine?.status?.agents ?? []).filter((a) => a.available && (!project || project.agents.length === 0 || project.agents.includes(a.name)));
  const [agentChosen, setAgent] = useState(was?.agent ?? "");
  const agent = agents.some((a) => a.name === agentChosen) || (was && agentChosen === was.agent) ? agentChosen : (agents[0]?.name ?? "");
  const [name, setName] = useState(was?.name ?? "");
  const [kind, setKind] = useState<KindName>(kindName(was?.schedule?.kind ?? 0) ?? "weekdays");
  const [time, setTime] = useState(clock(was?.schedule?.hour ?? 9, was?.schedule?.minute ?? 0));
  const [minute, setMinute] = useState(String(was?.schedule?.minute ?? 0));
  const [weekday, setWeekday] = useState(was?.schedule?.weekday ?? 1);
  const [prompt, setPrompt] = useState(was?.prompt ?? "");
  // Cancelled with the name or prompt changed, it asks first (工单 #291 #3).
  useSheetDirty(name !== (was?.name ?? "") || prompt !== (was?.prompt ?? ""));
  const close = useCloseSheet();
  const act = useAction();
  const z = zones.find((x) => x.machineId === mid);

  const [hh, mm] = time.split(":").map((x) => Number.parseInt(x, 10));
  const min = Number.parseInt(minute, 10);
  const timeOK = kind === "hourly" ? min >= 0 && min <= 59 : clockValid("time", time) && hh >= 0 && hh <= 23 && mm >= 0 && mm <= 59;
  const ready = !!mid && !away && !!project && !!agent && name.trim() !== "" && prompt.trim() !== "" && timeOK;
  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || act.busy) return;
    const schedule = kind === "hourly" ? { kind: kindNumber(kind), minute: min } : { kind: kindNumber(kind), hour: hh, minute: mm, weekday: kind === "weekly" ? weekday : 0 };
    const ok = await act.go(() =>
      local.saveAutomation({
        machineId: mid,
        // What the owner sets, and what this sheet does not show kept as it was (a plain object: no message's copy).
        automation: {
          automationId: was?.automationId ?? "",
          enabled: was?.enabled ?? false,
          ...agentSettings(was, agent),
          name: name.trim(),
          projectId: project!.projectId,
          agent,
          prompt,
          schedule,
        },
      }),
    );
    if (ok) {
      st.show(t(was ? "automation.saved" : "automation.created", { name: name.trim() }));
      st.set({ sheet: null });
    }
  };

  return (
    <form onSubmit={save}>
      <h3 id="sheet-title">{t(was ? "automation.editTitle" : "automation.newTitle")}</h3>
      <p className="sub">{t("automation.sub")}</p>
      <div className="fgroup">
        <div className="frow">
          <label className="fl" htmlFor="au-name">{t("automation.name")}</label>
          <span className="fv">
            <input id="au-name" className="field" style={{ width: "min(260px, 100%)" }} placeholder={t("automation.namePlaceholder")} value={name} autoFocus onChange={(e) => setName(e.target.value)} />
          </span>
        </div>
        <div className="frow">
          <span className="fl">{t("automation.machine")}</span>
          <span className="fv">
            {listed.length ? (
              <Choice
                label={t("automation.machine")}
                value={mid}
                onChange={(v) => (setMid(v), setProject(""), setAgent(""))}
                options={(was ? listed.filter((m) => m.machineId === mid) : listed).map((m) => ({
                  value: m.machineId,
                  label: m.machineName,
                  sub: !m.online && !m.local ? t("machineOffline.tag") : undefined,
                  icon: <Icon name={m.local ? "laptop" : "server"} />,
                }))}
              />
            ) : (
              t("automation.noMachines")
            )}
            {away && <span className="sub" role="note">{t("machineOffline.why", { machine: machine?.machineName ?? "" })}</span>}
          </span>
        </div>
        {machine && (
          <div className="frow">
            <span className="fl">{t("automation.project")}</span>
            <span className="fv">
              {projects.length ? (
                <Picker className="psel" label={t("automation.project")} value={project?.projectId ?? ""} onChange={(v) => (setProject(v), setAgent(""))} options={projects.map((p) => ({ value: p.projectId, label: projectTitle(p) }))} />
              ) : (
                t("automation.noProjects", { machine: machine.machineName })
              )}
            </span>
          </div>
        )}
        {project && (
          <div className="frow">
            <span className="fl">{t("automation.agent")}</span>
            <span className="fv">
              {agents.length ? (
                <Choice
                  label={t("automation.agent")}
                  value={agent}
                  onChange={setAgent}
                  options={agents.map((x) => ({
                    value: x.name,
                    label: codingAgentTitle(x.name),
                    icon: <AgentLogo agent={x.name} size={14} />,
                  }))}
                />
              ) : (
                t("automation.noAgents", { machine: machine?.machineName ?? "" })
              )}
            </span>
          </div>
        )}
        <div className="frow">
          <span className="fl">{t("automation.repeat")}</span>
          <span className="fv">
            <Segmented label={t("automation.repeat")} value={kind} onChange={setKind} options={kinds.map((k) => ({ value: k, label: t(`automation.kinds.${k}`) }))} />
          </span>
        </div>
        <Unfold show={kind === "weekly"}>
          <div className="frow">
            <span className="fl">{t("automation.day")}</span>
            <span className="fv">
              <Picker className="psel" label={t("automation.day")} value={weekday} onChange={setWeekday} options={([1, 2, 3, 4, 5, 6, 0] as Day[]).map((d) => ({ value: d, label: ts(`automations.days.${d}`) }))} />
            </span>
          </div>
        </Unfold>
        <div className="frow">
          <label className="fl" htmlFor="au-time">{kind === "hourly" ? t("automation.minute") : t("automation.time")}</label>
          <span className="fv">
            {kind === "hourly" ? (
              <Stepper id="au-time" min={0} max={59} value={minute} onChange={setMinute} />
            ) : (
              <ClockField id="au-time" kind="time" width={96} value={time} onChange={setTime} />
            )}
          </span>
        </div>
      </div>
      {machine && (
        <p className="sheet-note muted">
          {z ? t("automation.zone", { machine: machine.machineName, zone: zoneText(z) }) : t("automation.zoneUnknown", { machine: machine.machineName })}
        </p>
      )}
      <label className="wk-lab" htmlFor="au-prompt">{t("automation.prompt")}</label>
      <textarea id="au-prompt" className="field ns-prompt" rows={5} placeholder={t("automation.promptPlaceholder", { agent: codingAgentTitle(agent) })} value={prompt} onChange={(e) => setPrompt(e.target.value)} />
      {!was && <p className="sheet-note muted">{t("automation.offNote")}</p>}
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={close}>{t("cancel")}</button>
        <button type="submit" className="btn primary" disabled={act.busy || !ready} title={away ? t("machineOffline.why", { machine: machine?.machineName ?? "" }) : undefined}>
          {act.busy ? t("automation.saving") : t(was ? "automation.save" : "automation.create")}
        </button>
      </div>
    </form>
  );
}
