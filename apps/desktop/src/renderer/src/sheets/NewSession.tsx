import { ConnectLink } from "../components";
import { modelOptions } from "../modelOptions";
import { Choice, Picker, Segmented } from "../Picker";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { Icon } from "../icons";
import { useTranslation } from "react-i18next";
import { attachmentNotes, codingAgentTitle, displayTitle, hasPermissionPresets, maxAttachments, maxAttachmentBytes, modeChoice, modeLabel, modelEfforts, pasteAttaches, projectTitle, sizeText, withCatalogModels } from "@aide/core";
import { AgentLogo } from "@aide/ui";
import { projectsFor } from "../AgentList";
import { local } from "../api";
import { useStore, type NewSessionDraft } from "../store";
import { useSendKey } from "../sendKey";
import { useCloseSheet, useSheetDirty } from "./close";
import { ErrorLine, useAction } from "./common";
import { freshModels } from "../agents";
import { AttachedFiles, attachmentsOf, useAttachments } from "../bots/Composer";
import { rememberSent } from "../session/sentFiles";

/**
 * New Session (docs/technical-design.md §3.4): the owner starts a coding agent on one of the owner's machines, in
 * one of its projects for that agent or in a GitHub repository, with the model, effort and mode the agent offers
 * there (unset: the machine's defaults, else the agent's own), and the first message, with any images and files
 * (工单 #240: what does not fit, and how an agent that takes no images gets them, said here before it starts). The
 * machine checks it all; what it refuses stays here as it said it. Started, the session opens once the list has it.
 */
export function NewSessionSheet({ machineId, agent: agentAsked, draft }: { machineId?: string; agent?: string; draft?: NewSessionDraft }) {
  const { t } = useTranslation("sheets");
  const tf = useTranslation("firstrun").t;
  const tc = useTranslation("common").t;
  const st = useStore();
  const [chosen, setMid] = useState(machineId);
  // The machine chosen stays chosen when it goes offline: listed, said offline, nothing starts on it (工单 #291 #12).
  const online = st.machines.filter((m) => m.online || m.local || m.machineId === chosen);
  const machine = online.find((m) => m.machineId === chosen) ?? online.find((m) => m.local) ?? online[0];
  const mid = machine?.machineId ?? "";
  const away = !!machine && !machine.online && !machine.local;
  // The one shown first counts as chosen, so it is kept too.
  useEffect(() => {
    if (chosen === undefined && mid) setMid(mid);
  }, [chosen, mid]);
  const agents = (machine?.status?.agents ?? []).filter((a) => a.available);
  const [agentChosen, setAgent] = useState(agentAsked);
  // A paused agent is listed, but no new session starts with it (SetAgentPaused).
  const usable = agents.filter((x) => !x.pause);
  const a = withCatalogModels(usable.find((x) => x.name === agentChosen) ?? usable[0]); // Antigravity's: its sessions' models (工单 #187 返修)
  const agent = a?.name ?? "";
  const projects = projectsFor(st.projects.filter((p) => p.machineId === mid), agent);
  const [fromRepo, setFromRepo] = useState(false);
  const [projectChosen, setProject] = useState(draft?.project ?? "");
  // Not picked: the agent's default workspace (工单 #230), shown as picked; without one, none until picked, never the
  // list's first.
  const project = (projects.find((p) => p.projectId === projectChosen) ?? projects.find((p) => p.projectId === a?.defaults?.project))?.projectId ?? "";
  const [repo, setRepo] = useState("");
  const [branch, setBranch] = useState("");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState("");
  const [mode, setMode] = useState("");
  const [prompt, setPrompt] = useState(draft?.prompt ?? "");
  const attach = useAttachments();
  // Back from adding a project: what was attached before is attached again (工单 #291 #4).
  const { add: attachAgain } = attach;
  useEffect(() => {
    if (draft?.files.length) attachAgain(draft.files);
  }, [draft, attachAgain]);
  // Cancelled with something typed or attached, it asks first (工单 #291 #3).
  useSheetDirty(prompt.trim() !== "" || attach.files.length > 0);
  const close = useCloseSheet();
  const pick = useRef<HTMLInputElement>(null);
  const images = a?.capabilities?.images ?? true;
  const notes = attachmentNotes(attach.files.map((d) => ({ name: d.file.name, type: d.file.type, size: d.file.size })), images);
  // A second click, or a retry after the answer was lost, starts no second session.
  const sendKey = useSendKey();
  const [started, setStarted] = useState<string>();
  const act = useAction();
  const title = codingAgentTitle(agent);

  // Options are the agent's on this machine: picking another one leaves none set.
  const pickMachine = (id: string) => (setMid(id), setAgent(undefined), setOptions());
  const pickAgent = (name: string) => (setAgent(name), setOptions());
  const setOptions = (m = "", e = "", md = "") => (setModel(m), setEffort(e), setMode(md));
  const efforts = modelEfforts(a, model);

  // The new session opens once the list has it (the watch brings it a moment after the start returns).
  const { set } = st;
  const has = started !== undefined && st.sessions.some((s) => s.sessionId === started);
  useEffect(() => {
    if (!started) return;
    const open = () => set({ sheet: null, selection: { kind: "session", id: started } });
    if (has) return open();
    const late = setTimeout(open, 10_000);
    return () => clearTimeout(late);
  }, [started, has, set]);

  const ready = !!mid && !away && !!agent && (prompt.trim() !== "" || attach.files.length > 0) && (fromRepo ? repo.trim() !== "" : project !== "");
  // DSH's permission next to the project's (工单 #89): its default named, a choice above it said.
  const permission = modeChoice(agent, mode, fromRepo ? undefined : projects.find((p) => p.projectId === project), a?.modes ?? []);
  const start = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || act.busy) return;
    await act.go(async () => {
      const attachments = await attachmentsOf(attach.files);
      await rememberSent(attachments);
      const from = fromRepo ? { repo: repo.trim(), baseRef: branch.trim() } : { projectId: project };
      const res = await local.startSession({
        machineId: mid,
        session: {
          idempotencyKey: sendKey.of(mid, agent, prompt, from, model, effort, mode, attach.files.map((d) => d.id)),
          agent,
          prompt,
          ...from,
          model,
          effort,
          mode,
          attachments,
        },
      });
      const s = res.session!;
      st.show(t("newSession.started", { title: displayTitle(s) }));
      setStarted(s.sessionId);
    });
  };
  const busy = act.busy || !!started;

  return (
    <form onSubmit={start}>
      <h3 id="sheet-title">{t("newSession.title")}</h3>
      <p className="sub">{t("newSession.sub")}</p>
      <div className="fgroup">
        <div className="frow">
          <span className="fl">{t("newSession.machine")}</span>
          <span className="fv">
            {online.length ? (
              <Choice
                label={t("newSession.machine")}
                value={mid}
                onChange={pickMachine}
                options={online.map((m) => ({
                  value: m.machineId,
                  label: m.machineName,
                  sub: !m.online && !m.local ? t("machineOffline.tag") : undefined,
                  icon: <Icon name={m.local ? "laptop" : (m.status?.platform ?? "").startsWith("darwin") ? "mini" : "server"} />,
                }))}
              />
            ) : (
              <>
                {t("newSession.noMachines")} <ConnectLink>{t("newSession.howToConnect")}</ConnectLink>
              </>
            )}
            {away && <span className="sub" role="note">{t("machineOffline.why", { machine: machine?.machineName ?? "" })}</span>}
          </span>
        </div>
        {machine && (
          <div className="frow">
            <span className="fl">{t("newSession.agent")}</span>
            <span className="fv">
              {agents.length ? (
                <>
                  <Choice
                    label={t("newSession.agent")}
                    value={agent}
                    onChange={pickAgent}
                    options={agents.map((x) => ({
                      value: x.name,
                      label: codingAgentTitle(x.name),
                      sub: x.pause ? tf("prepare.paused") : undefined,
                      icon: <AgentLogo agent={x.name} size={14} />,
                      disabled: !!x.pause,
                      title: x.pause ? tf("prepare.paused") : undefined,
                    }))}
                  />
                  {usable.length === 0 && <span className="sub">{tf("prepare.allPaused")}</span>}
                </>
              ) : (
                <>
                  {t("newSession.noAgents", { machine: machine.machineName })} <ConnectLink>{t("newSession.howToConnect")}</ConnectLink>
                </>
              )}
            </span>
          </div>
        )}
        {a && (
          <>
            <div className="frow">
              <span className="fl">{t("newSession.source")}</span>
              <span className="fv">
                <Segmented
                  label={t("newSession.source")}
                  value={fromRepo ? "repo" : "project"}
                  onChange={(v) => setFromRepo(v === "repo")}
                  options={[{ value: "project", label: t("newSession.project") }, { value: "repo", label: t("newSession.repo") }]}
                />
              </span>
            </div>
            {!fromRepo ? (
              <div className="frow">
                <label className="fl" htmlFor="ns-project">{t("newSession.project")}</label>
                <span className="fv">
                  {projects.length ? (
                    <Picker id="ns-project" className="psel" label={t("newSession.project")} value={project} onChange={setProject} placeholder={t("newSession.pickProject")}
                      options={projects.map((p) => ({ value: p.projectId, label: p.projectId === a?.defaults?.project ? `${projectTitle(p)} · ${t("newSession.defaultTag")}` : projectTitle(p) }))} />
                  ) : (
                    <>
                      {t("newSession.noProjects", { machine: machine!.machineName, agent: title })}
                      <button
                        type="button"
                        className="link"
                        onClick={() =>
                          st.set({
                            // What was typed comes back with the new project picked (工单 #291 #4).
                            sheet: { kind: "addProject", machineId: mid, agent, back: { kind: "newSession", machineId: mid, agent, draft: { prompt, files: attach.files.map((d) => d.file) } } },
                          })
                        }
                      >
                        {t("newSession.addProject")}
                      </button>
                    </>
                  )}
                </span>
              </div>
            ) : (
              <>
                <div className="frow">
                  <label className="fl" htmlFor="ns-repo">{t("newSession.repoLabel")}</label>
                  <span className="fv">
                    <input id="ns-repo" className="field mono" style={{ width: 260 }} placeholder={t("newSession.repoPlaceholder")} value={repo} onChange={(e) => setRepo(e.target.value)} />
                  </span>
                </div>
                <div className="frow">
                  <label className="fl" htmlFor="ns-branch">{t("newSession.branch")}</label>
                  <span className="fv">
                    <input id="ns-branch" className="field mono" style={{ width: 260 }} placeholder={t("newSession.branchPlaceholder")} value={branch} onChange={(e) => setBranch(e.target.value)} />
                  </span>
                </div>
              </>
            )}
            {a.models.length > 0 && (!a.capabilities || a.capabilities.selectModel) && (
              <div className="frow">
                <label className="fl" htmlFor="ns-model">{t("newSession.model")}</label>
                <span className="fv">
                  <Picker id="ns-model" className="psel" label={t("newSession.model")} value={model} onChange={(v) => { const nextEff = modelEfforts(a, v); setOptions(v, nextEff.includes(effort) ? effort : "", mode); }} options={modelOptions(tc, a)} onOpen={() => freshModels(machine)} />
                </span>
              </div>
            )}
            {efforts.length > 0 && (
              <div className="frow">
                <label className="fl" htmlFor="ns-effort">{t("newSession.effort")}</label>
                <span className="fv">
                  <Picker id="ns-effort" className="psel" label={t("newSession.effort")} value={effort} onChange={setEffort} options={[{ value: "", label: t("newSession.default") }, ...efforts.map((x) => ({ value: x, label: tf(`prepare.efforts.${x}`, { defaultValue: x }) }))]} />
                </span>
              </div>
            )}
            {a.modes.length > 0 && (
              <div className="frow">
                <label className="fl" htmlFor="ns-mode">{hasPermissionPresets(a.modes) ? tc("composer.permission") : t("newSession.mode")}</label>
                <span className="fv">
                  <Picker id="ns-mode" className="psel" label={hasPermissionPresets(a.modes) ? tc("composer.permission") : t("newSession.mode")} value={mode} onChange={setMode} options={[{ value: "", label: permission.defaultLabel ?? t("newSession.default") }, ...a.modes.map((x) => ({ value: x.id, label: modeLabel(a.name, x), disabled: !permission.within(x.id) }))]} />
                </span>
              </div>
            )}
            {permission.above && <div className="frow sheet-err" role="note">{permission.above}</div>}
          </>
        )}
      </div>
      {a && a.models.length === 0 && a.modes.length === 0 && <p className="sheet-note muted">{t("newSession.noOffers", { agent: title })}</p>}
      {a && fromRepo && <p className="sheet-note muted">{t("newSession.repoHint", { machine: machine!.machineName })}</p>}
      {a && (
        <>
          <label className="wk-lab" htmlFor="ns-prompt">{t("newSession.prompt")}</label>
          <textarea
            id="ns-prompt"
            className="field ns-prompt"
            rows={5}
            placeholder={t("newSession.promptPlaceholder", { agent: title })}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            // ⌘↩ starts it, as Send would; ↩ alone breaks the line.
            onKeyDown={(e) => e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing && start(e)}
            // A screenshot, a picture or files copied go with it, as in the message box (工单 #143).
            onPaste={(e) => {
              const fs = [...e.clipboardData.files];
              if (pasteAttaches(e.clipboardData.getData("text/plain"), fs.length, fs.map((f) => window.aide?.pathForFile(f) ?? ""))) {
                e.preventDefault();
                attach.add(fs);
              }
            }}
          />
          {attach.files.length > 0 && <AttachedFiles attach={attach} images={images} />}
          <div className="ns-attach">
            <button type="button" className="btn" onClick={() => pick.current?.click()} disabled={busy}>
              <Icon name="plus" />
              {t("newSession.attach")}
            </button>
            <input ref={pick} type="file" multiple hidden data-attach="file" onChange={(e) => (attach.add([...(e.target.files ?? [])]), (e.target.value = ""))} />
            <span className="sub">{t("newSession.attachLimits", { max: maxAttachments, size: sizeText(maxAttachmentBytes) })}</span>
          </div>
          {attach.refused.length > 0 && <p className="sheet-err" role="alert">{attach.refused.join(" ")}</p>}
          {notes.length > 0 && <p className="sheet-note muted" role="note">{notes.join(" ")}</p>}
        </>
      )}
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={close}>{t("cancel")}</button>
        <button type="submit" className="btn primary" disabled={busy || !ready} title={away ? t("machineOffline.why", { machine: machine?.machineName ?? "" }) : undefined}>
          {busy ? t("newSession.starting") : t("newSession.start")}
        </button>
      </div>
    </form>
  );
}
