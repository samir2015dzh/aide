import { useEffect, useState, type FormEvent } from "react";
import { useCloseSheet, useSheetDirty } from "./close";
import { modelOptions } from "../modelOptions";
import { Choice, Picker } from "../Picker";
import { useTranslation } from "react-i18next";
import { codingAgentTitle, modeLabel, projectTitle, withCatalogModels } from "@aide/core";
import type { Persona } from "@aide/proto/identity";
import { colorHex, personaLook, type BotLook } from "@aide/core/avatar";
import { projectsFor } from "../AgentList";
import { local } from "../api";
import { LookEditor } from "../components";
import { SRow, Switch } from "../settings/common";
import { useStore } from "../store";
import { ErrorLine, useAction } from "./common";
import { ConfirmInline } from "../ConfirmInline";
import { freshModels } from "../agents";

export type PersonaDraft = Pick<
  Persona,
  "personaId" | "name" | "icon" | "color" | "machineId" | "projectId" | "agent" | "model" | "effort" | "mode" | "description" | "rolePrompt" | "skills" | "mcpServers" | "pinned" | "defaultWorkspace"
>;
type Draft = PersonaDraft;
/** A new contact / Saved Agent recipe (#267): its look the seed's until one is picked (工单 #83). */
export const blankPersona: PersonaDraft = {
  personaId: "",
  name: "",
  icon: "",
  color: "",
  machineId: "",
  projectId: "",
  agent: "",
  model: "",
  effort: "",
  mode: "",
  description: "",
  rolePrompt: "",
  skills: [],
  mcpServers: [],
  pinned: false,
  defaultWorkspace: "",
};

/** A look as a contact keeps it (docs/personas.md §2): its shape as its icon, its colour's swatch as its colour. */
export function lookFields(l: BotLook): Pick<Persona, "icon" | "color"> {
  return { icon: l.shape, color: colorHex(l.color) };
}

/**
 * A contact / Saved Agent ("我的智能体", #267), opened from its bot's page (工单 #57): a name, avatar,
 * role prompt, skills/MCP bindings, and engine presets synced across devices via the relay.
 */
export const personasChanged = "aide-personas-changed";

export function PersonaSheet({ draft }: { draft: PersonaDraft }) {
  const st = useStore();
  // The bot pages read the contacts again once one is saved or deleted.
  return <ContactForm draft={draft} done={() => (st.set({ sheet: null }), window.dispatchEvent(new Event(personasChanged)))} />;
}

/** Whether anything the form edits is other in the one than in the other (a kept contact has more, its times among it). */
const differs = (x: Draft, y: Draft) =>
  (Object.keys(blankPersona) as (keyof Draft)[]).some((k) => (Array.isArray(x[k]) ? JSON.stringify(x[k]) !== JSON.stringify(y[k]) : x[k] !== y[k]));

/** Adding or changing a contact / Saved Agent recipe. done gets the id saved, or undefined. */
function ContactForm({ draft, done }: { draft: Draft; done: (saved?: string) => void }) {
  const { t } = useTranslation("sheets");
  const tf = useTranslation("firstrun").t;
  const tc = useTranslation("common").t;
  const st = useStore();
  const [d, setD] = useState<Draft>({ ...blankPersona, ...draft });
  // Cancelled with something changed, it asks first (工单 #291 #3).
  const [start] = useState(d);
  useSheetDirty(differs(start, d));
  const close = useCloseSheet();
  const put = (patch: Partial<Draft>) => setD((x) => ({ ...x, ...patch }));
  const act = useAction();
  const machine = st.machines.find((m) => m.machineId === d.machineId) ?? st.machines.find((m) => m.local) ?? st.machines[0];
  const mid = machine?.machineId ?? "";
  const [availableSkills, setAvailableSkills] = useState<string[]>([]);
  const [availableMcps, setAvailableMcps] = useState<string[]>([]);
  useEffect(() => {
    if (!mid) return;
    let alive = true;
    local.listMachineResources({ machineId: mid }).then(
      (res) => {
        if (!alive) return;
        setAvailableSkills(res.skills.map((s) => s.name));
        setAvailableMcps(res.mcpServers.map((m) => m.name));
      },
      () => {
        if (alive) (setAvailableSkills([]), setAvailableMcps([]));
      },
    );
    return () => {
      alive = false;
    };
  }, [mid]);

  const agents = (machine?.status?.agents ?? []).filter((a) => a.available || a.name === d.agent);
  const a = withCatalogModels(agents.find((x) => x.name === d.agent) ?? agents[0]); // Antigravity's: its sessions' models (工单 #187 返修)
  const projects = projectsFor(st.projects.filter((x) => x.machineId === mid), a?.name ?? "");
  // A contact being changed keeps its agent and project while its machine does not list them now (工单 #78): what
  // isn't listed never stops a new name from being saved.
  const editing = draft.personaId !== "";
  const agent = a?.name ?? (editing ? d.agent : "");
  const project = (projects.find((x) => x.projectId === d.projectId) ?? projects[0])?.projectId ?? (editing ? d.projectId : "");
  const efforts = a ? (a.models.find((x) => x.id === (d.model || a.defaults?.model || a.own?.model))?.efforts ?? [...new Set(a.models.flatMap((x) => x.efforts))]) : [];
  const next: Draft = { ...d, machineId: mid, agent, projectId: project };
  // Saving is for a change, any one (only its name too); a new contact is one.
  const changed = !editing || differs(start, next);
  const ready = changed && d.name.trim() !== "" && !!mid && agent !== "" && project !== "";
  // Its look (工单 #83): the seed is its bot's, the look kept is the one shown (the seed's until another is picked).
  const seed = `m:${mid}/${agent}`;
  const look = personaLook(d, seed);

  const missingSkills = d.skills.filter((s) => availableSkills.length > 0 && !availableSkills.includes(s));
  const missingMcps = d.mcpServers.filter((m) => availableMcps.length > 0 && !availableMcps.includes(m));
  const toggleItem = (list: string[], item: string) => (list.includes(item) ? list.filter((x) => x !== item) : [...list, item]);

  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || act.busy) return;
    await act.go(async () => {
      const res = await local.savePersona({ persona: { ...next, ...lookFields(look) } });
      done(res.persona!.personaId);
    });
  };
  const remove = () => act.go(async () => (await local.deletePersona({ personaId: d.personaId }), done("")));

  return (
    <form onSubmit={save}>
      <h3 id="sheet-title">{d.personaId ? t("contacts.editTitle") : t("contacts.addTitle")}</h3>
      <div className="fgroup">
        <div className="frow">
          <label className="fl" htmlFor="ct-name">{t("contacts.name")}</label>
          <span className="fv">
            <input id="ct-name" className="field" style={{ width: "min(260px, 100%)" }} maxLength={64} value={d.name} onChange={(e) => put({ name: e.target.value })} />
          </span>
        </div>
        <div className="frow">
          <label className="fl" htmlFor="ct-desc">{t("contacts.description")}</label>
          <span className="fv">
            <input id="ct-desc" className="field" style={{ width: "min(260px, 100%)" }} maxLength={160} value={d.description} onChange={(e) => put({ description: e.target.value })} placeholder={t("contacts.descriptionPlaceholder")} />
          </span>
        </div>
        <div className="frow">
          <span className="fl">{t("contacts.avatar")}</span>
          <span className="fv">
            <LookEditor seed={seed} look={look} onChange={(l) => put(lookFields(l))} />
          </span>
        </div>
        <div className="frow">
          <span className="fl">{t("newSession.machine")}</span>
          <span className="fv">
            <Choice
              label={t("newSession.machine")}
              value={mid}
              onChange={(v) => put({ machineId: v, agent: "", projectId: "", model: "", effort: "", mode: "" })}
              options={st.machines.map((m) => ({ value: m.machineId, label: m.machineName }))}
            />
          </span>
        </div>
        {agents.length > 0 && (
          <div className="frow">
            <span className="fl">{t("newSession.agent")}</span>
            <span className="fv">
              <Choice
                label={t("newSession.agent")}
                value={a?.name ?? ""}
                onChange={(v) => put({ agent: v, projectId: "", model: "", effort: "", mode: "" })}
                options={agents.map((x) => ({ value: x.name, label: codingAgentTitle(x.name) }))}
              />
            </span>
          </div>
        )}
        {a && (
          <div className="frow">
            <label className="fl" htmlFor="ct-project">{t("newSession.project")}</label>
            <span className="fv">
              {projects.length ? (
                <Picker id="ct-project" className="psel" label={t("newSession.project")} value={project} onChange={(v) => put({ projectId: v })} options={projects.map((x) => ({ value: x.projectId, label: projectTitle(x) }))} />
              ) : (
                t("newSession.noProjects", { machine: machine!.machineName, agent: codingAgentTitle(a.name) })
              )}
            </span>
          </div>
        )}
        {a && a.models.length > 0 && (
          <div className="frow">
            <label className="fl" htmlFor="ct-model">{t("newSession.model")}</label>
            <span className="fv">
              <Picker id="ct-model" className="psel" label={t("newSession.model")} value={d.model} onChange={(v) => put({ model: v, effort: "" })} options={modelOptions(tc, a)} onOpen={() => freshModels(machine)} />
            </span>
          </div>
        )}
        {efforts.length > 0 && (
          <div className="frow">
            <label className="fl" htmlFor="ct-effort">{t("newSession.effort")}</label>
            <span className="fv">
              <Picker id="ct-effort" className="psel" label={t("newSession.effort")} value={d.effort} onChange={(v) => put({ effort: v })} options={[{ value: "", label: t("newSession.default") }, ...efforts.map((x) => ({ value: x, label: tf(`prepare.efforts.${x}`, { defaultValue: x }) }))]} />
            </span>
          </div>
        )}
        {a && a.modes.length > 0 && (
          <div className="frow">
            <label className="fl" htmlFor="ct-mode">{t("newSession.mode")}</label>
            <span className="fv">
              <Picker id="ct-mode" className="psel" label={t("newSession.mode")} value={d.mode} onChange={(v) => put({ mode: v })} options={[{ value: "", label: t("newSession.default") }, ...a.modes.map((x) => ({ value: x.id, label: modeLabel(a.name, x) }))]} />
            </span>
          </div>
        )}
        <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 4 }}>
          <label className="fl" htmlFor="ct-role">{t("contacts.rolePrompt")}</label>
          <textarea
            id="ct-role"
            className="field"
            rows={3}
            value={d.rolePrompt}
            onChange={(e) => put({ rolePrompt: e.target.value })}
            placeholder={t("contacts.rolePromptPlaceholder")}
          />
        </div>
        <div className="frow">
          <label className="fl" htmlFor="ct-ws">{t("contacts.defaultWorkspace")}</label>
          <span className="fv">
            <input id="ct-ws" className="field mono" style={{ width: "min(260px, 100%)" }} value={d.defaultWorkspace} onChange={(e) => put({ defaultWorkspace: e.target.value })} placeholder={t("contacts.defaultWorkspacePlaceholder")} />
          </span>
        </div>
        <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 4 }}>
          <span className="fl">{t("contacts.skills")}</span>
          {availableSkills.length > 0 && (
            <div className="chip-row">
              {availableSkills.map((sk) => (
                <button key={sk} type="button" className={`chip sm ${d.skills.includes(sk) ? "on" : ""}`} onClick={() => put({ skills: toggleItem(d.skills, sk) })}>
                  {sk}
                </button>
              ))}
            </div>
          )}
          <ListInput list={d.skills} set={(skills) => put({ skills })} placeholder="code-review, test-writer" />
          {missingSkills.length > 0 && (
            <span className="warn" style={{ fontSize: 12 }}>{t("contacts.missingSkills", { items: missingSkills.join(", ") })}</span>
          )}
        </div>
        <div className="frow" style={{ flexDirection: "column", alignItems: "stretch", gap: 4 }}>
          <span className="fl">{t("contacts.mcpServers")}</span>
          {availableMcps.length > 0 && (
            <div className="chip-row">
              {availableMcps.map((mc) => (
                <button key={mc} type="button" className={`chip sm ${d.mcpServers.includes(mc) ? "on" : ""}`} onClick={() => put({ mcpServers: toggleItem(d.mcpServers, mc) })}>
                  {mc}
                </button>
              ))}
            </div>
          )}
          <ListInput list={d.mcpServers} set={(mcpServers) => put({ mcpServers })} placeholder="filesystem, github" />
          {missingMcps.length > 0 && (
            <span className="warn" style={{ fontSize: 12 }}>{t("contacts.missingMcps", { items: missingMcps.join(", ") })}</span>
          )}
        </div>
        <SRow title={t("contacts.pinned")}>
          <Switch label={t("contacts.pinned")} on={d.pinned} set={(on) => put({ pinned: on })} />
        </SRow>
      </div>
      <p className="sheet-note muted">{t("contacts.presetsNote")}</p>
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        {/* Deleting asks first, in place: another sheet would replace this one (工单 #291 #13). */}
        {d.personaId && <ConfirmInline label={t("contacts.delete")} ask={t("contacts.deleteAsk", { name: draft.name || d.name })} confirm={t("contacts.deleteConfirm")} disabled={act.busy} run={remove} />}
        <button type="button" className="btn" onClick={close}>{t("cancel")}</button>
        <button type="submit" className="btn primary" disabled={!ready || act.busy}>{t("contacts.save")}</button>
      </div>
    </form>
  );
}

const splitList = (raw: string) => raw.split(",").map((s) => s.trim()).filter(Boolean);

/**
 * A comma-separated list typed as is (工单 #291 #14): what is typed stays, comma and all, while the list it
 * names is kept; it reads back tidy when the field is left, or when a chip changes the list.
 */
function ListInput({ list, set, placeholder }: { list: string[]; set: (list: string[]) => void; placeholder: string }) {
  const [raw, setRaw] = useState(() => list.join(", "));
  const same = (a: string[], b: string[]) => a.length === b.length && a.every((x, i) => x === b[i]);
  // A chip pressed changes the list from outside: show it.
  useEffect(() => {
    setRaw((r) => (same(splitList(r), list) ? r : list.join(", ")));
  }, [list]);
  return (
    <input
      className="field mono"
      value={raw}
      onChange={(e) => {
        setRaw(e.target.value);
        const next = splitList(e.target.value);
        if (!same(next, list)) set(next);
      }}
      onBlur={() => setRaw(list.join(", "))}
      placeholder={placeholder}
    />
  );
}
