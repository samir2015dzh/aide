import { useEffect, useState, type MouseEvent } from "react";
import { Trans, useTranslation } from "react-i18next";
import type { AgentModel } from "@aide/proto/machine";
import { SessionStatus, type Session } from "@aide/proto/session";
import { codingAgentTitle, listedModel, modelChoices, modelMetadataSummary, modelTitle } from "@aide/core";
import { AgentLogo } from "@aide/ui";
import { local } from "../api";
import { GrantAvatar, PopMenu, type MenuEntry } from "../components";
import { Icon } from "../icons";
import { copy } from "../settings/common";
import { grantLabel, machineName } from "../Sidebar";
import { errorText, useStore } from "../store";
import { push } from "./actions";
import { Insights } from "./Insights";
import { PullRequest } from "./PullRequest";
import { Checkpoints, CheckpointsLine, checkpointsLine, useCheckpoints } from "./Checkpoints";
import { claudeResumeURL } from "../../../shared/claudeDesktop";

type Menu = { of: "project" | "branch" | "mode"; anchor: HTMLElement; keyboard: boolean };

/**
 * The session's settings, in the menu from the toolbar's gear (工单 #90;
 * SessionPage's SettingsMenu). The session's environment: who started it,
 * which coding agent runs it, on which machine (its settings a click away),
 * in which project (and the GitHub repository and branch it came from, for
 * a session started in one), on which branch; the project and the branch
 * open a menu to copy them, the branch's also to push it (Aide never
 * pushes unasked), and on this Mac the project's to open its folder. Under it,
 * its context: the model and reasoning effort it runs with, once known.
 */
export function Inspector({ s }: { s: Session }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const grant = grantLabel(st, s);
  const [checkpoints, setCheckpoints] = useCheckpoints(s);
  const m = st.machines.find((x) => x.machineId === s.machineId);
  const here = m?.local === true;
  // A trusted device sets every machine; a machine only, its own.
  const settings = here || (st.status?.initialized === true && st.status.machineOnly !== true);
  const machine = here ? t("thisMac") : machineName(st, s.machineId);
  const path = st.projects.find((p) => p.machineId === s.machineId && p.projectId === s.projectId)?.path ?? "";
  const branch = useBranch(s, path);
  const [menu, setMenu] = useState<Menu>();
  const toggle = (of: Menu["of"]) => (e: MouseEvent<HTMLElement>) =>
    setMenu(menu?.of === of ? undefined : { of, anchor: e.currentTarget, keyboard: e.detail === 0 });
  const open = (to: "files" | "terminal") => window.aide?.openFolder(path, to);
  // A Claude Code session on this computer goes on in the Claude desktop app, once Aide is done with it (工单 #131). Its
  // Claude Code session id is not in what lists show (machine.BasicSession): read from the full session when asked.
  const inClaude = s.agent === "claude" && here;
  const busy = [SessionStatus.QUEUED, SessionStatus.PREPARING, SessionStatus.RUNNING, SessionStatus.WAITING_INPUT].includes(s.status);
  const openInClaude = () =>
    local.listSessions({ machineId: s.machineId }).then(
      (r) => {
        const url = claudeResumeURL(r.sessions.find((x) => x.sessionId === s.sessionId)?.providerSessionRef ?? "");
        if (url) window.aide?.openExternal(url);
        else st.show(t("inspector.openInClaudeNone"));
      },
      (e) => st.show(errorText(e)),
    );
  // Its mode (an ACP agent's permission preset), changed while it lives (工单 #170): the next tool call is decided by
  // the new one. DSH chooses its preset as a session starts and keeps it: said, not offered.
  const modes = m?.status?.agents.find((a) => a.name === s.agent)?.modes ?? [];
  const modeName = (id: string) => modes.find((x) => x.id === id)?.name || id;
  const fixedMode = s.agent === "deepseek";
  const changeable = !fixedMode && modes.length > 0 && s.status !== SessionStatus.ARCHIVED;
  const setMode = (mode: string) =>
    st.run(() => local.setSessionMode({ sessionId: s.sessionId, mode }), t("inspector.modeChanged", { mode: modeName(mode) }));
  const items: MenuEntry[] =
    menu?.of === "mode"
      ? modes.filter((x) => x.id !== s.mode).map((x) => ({ id: x.id, label: x.name || x.id, run: () => setMode(x.id) }))
      : menu?.of === "project"
      ? [
          { id: "copy", label: t("inspector.copyPath"), run: () => copy(st, path) },
          ...(here ? [
            { id: "files", label: t(window.aide?.platform === "win32" ? "inspector.openInExplorer" : "inspector.openInFinder"), run: () => open("files") },
            { id: "terminal", label: t("inspector.openInTerminal"), run: () => open("terminal") },
          ] : []),
        ]
      : [
          { id: "copy", label: t("inspector.copyBranch"), run: () => copy(st, branch ?? "") },
          ...(s.branch !== "" ? [{ id: "push", label: t("inspector.push"), run: () => push(st, s) }] : []),
          ...(s.repo !== "" ? [{ id: "pr", label: t("inspector.pullRequest"), run: () => push(st, s, true) }] : []),
        ];
  return (
    <div className="insp-stack">
      <aside className="insp" aria-label={t("inspector.label")}>
        <h3 className="insp-h">{t("inspector.title")}</h3>
        <ul className="insp-facts">
          <li>
            <GrantAvatar c={st.clients.find((c) => c.clientId === s.createdBy) ?? { label: grant }} size="sm" />
            <span className="dim" title={grant}><Trans t={t} i18nKey="inspector.startedBy" values={{ grant }} components={{ b: <b /> }} /></span>
          </li>
          <li>
            <AgentLogo agent={s.agent} size={16} />
            <span className="dim"><Trans t={t} i18nKey="inspector.runBy" values={{ agent: codingAgentTitle(s.agent) }} components={{ b: <b /> }} /></span>
            {inClaude && (
              <button className="btn sm insp-claude" disabled={busy} title={t(busy ? "inspector.openInClaudeBusy" : "inspector.openInClaudeHint")} onClick={openInClaude}>
                {t("inspector.openInClaude")}
              </button>
            )}
          </li>
          <li>
            <Icon name="laptop" />
            <span title={machine}>{machine}</span>
            {settings && (
              <button className="tb insp-gear" aria-label={t("inspector.machineSettings")} title={t("inspector.machineSettings")} onClick={() => window.aide?.openSettings(`machines/${s.machineId}`)}>
                <Icon name="gear" />
              </button>
            )}
          </li>
          <li>
            {path === "" ? (
              <>
                <Icon name="folder" />
                <span>{s.projectId}</span>
              </>
            ) : (
              <button className="insp-pick" title={path} aria-haspopup="menu" aria-expanded={menu?.of === "project"} onClick={toggle("project")}>
                <Icon name="folder" />
                <span>{s.projectId}</span>
              </button>
            )}
          </li>
          {s.repo !== "" && (
            <li>
              <Icon name="web" />
              <span className="dim" title={`${s.repo} · ${s.repoBranch}`}>
                <Trans t={t} i18nKey="inspector.repo" values={{ repo: s.repo, branch: s.repoBranch }} components={{ b: <b /> }} />
              </span>
            </li>
          )}
          {branch !== undefined && (
            <li>
              {branch === "" ? (
                <>
                  <Icon name="branch" />
                  <span className="dim">{t("inspector.notRepo")}</span>
                </>
              ) : (
                <button className="insp-pick" title={branch} aria-haspopup="menu" aria-expanded={menu?.of === "branch"} onClick={toggle("branch")}>
                  <Icon name="branch" />
                  <span>{branch}</span>
                </button>
              )}
            </li>
          )}
          {(modes.length > 0 || s.mode !== "") && (
            <li>
              {changeable ? (
                <button className="insp-pick" title={t("inspector.modeHint")} aria-haspopup="menu" aria-expanded={menu?.of === "mode"} onClick={toggle("mode")}>
                  <Icon name="shield" />
                  <span><Trans t={t} i18nKey="inspector.mode" values={{ mode: s.mode === "" ? t("inspector.modeDefault") : modeName(s.mode) }} components={{ b: <b /> }} /></span>
                </button>
              ) : (
                <>
                  <Icon name="shield" />
                  <span className="dim" title={fixedMode ? t("inspector.modeFixed") : undefined}>
                    <Trans t={t} i18nKey="inspector.mode" values={{ mode: s.mode === "" ? t("inspector.modeDefault") : modeName(s.mode) }} components={{ b: <b /> }} />
                  </span>
                </>
              )}
            </li>
          )}
        </ul>
        {menu && <PopMenu label={t(`inspector.${menu.of}Menu`)} items={items} anchor={menu.anchor} keyboard={menu.keyboard} onClose={() => setMenu(undefined)} />}
      </aside>
      {(s.model !== "" || s.effort !== "") && <Context s={s} models={m?.status?.agents.find((a) => a.name === s.agent)?.models} />}
      {/* Links and one-line facts are rows under one heading (工单 #193); checkpoints with something to show, their own. */}
      <aside className="insp" aria-label={t("inspector.more")}>
        <h3 className="insp-h">{t("inspector.more")}</h3>
        <ul className="insp-facts">
          <Insights s={s} />
          <PullRequest s={s} />
          {checkpointsLine(checkpoints) && <CheckpointsLine data={checkpoints!} />}
        </ul>
      </aside>
      {checkpoints && !checkpointsLine(checkpoints) && <Checkpoints s={s} data={checkpoints} setData={setCheckpoints} />}
    </div>
  );
}

/**
 * The model and reasoning effort the session runs with; what the agent does
 * not tell (Claude Code's effort) follows its own setting.
 */
function Context({ s, models }: { s: Session; models?: AgentModel[] }) {
  const { t } = useTranslation(["session", "firstrun"]);
  const same = t("inspector.sameAs", { agent: codingAgentTitle(s.agent) });
  const effort = s.effort === "" ? same : t(`firstrun:prepare.efforts.${s.effort}`, { defaultValue: s.effort });
  // The model it runs, as the agent reported it: its specific one in full too (工单 #99).
  const listed = listedModel(s.model, models ?? []);
  const ran = modelChoices(s.agent, models ?? [], s.model).find((x) => x.value === listed);
  const matchedModel = (models ?? []).find((m) => m.id === listed || (s.model !== "" && (m.id === s.model || m.resolved === s.model)));
  const meta = modelMetadataSummary(matchedModel, t("inspector.costEstimate", { defaultValue: "est." }));
  return (
    <aside className="insp" aria-label={t("inspector.context")}>
      <h3 className="insp-h">{t("inspector.context")}</h3>
      <ul className="insp-facts">
        <li>
          <Icon name="chip" />
          {s.model === "" ? (
            <span className="dim"><Trans t={t} i18nKey="inspector.model" values={{ model: same }} components={{ b: <b /> }} /></span>
          ) : (
            <span title={s.model}>
              {ran?.title ?? modelTitle(s.model, models)}
              {ran?.detail && <span className="dim"> · {ran.detail}</span>}
              {meta && <span className="dim"> · {meta}</span>}
            </span>
          )}
        </li>
        <li>
          <Icon name="gauge" />
          <span className="dim" title={effort}><Trans t={t} i18nKey="inspector.effort" values={{ effort }} components={{ b: <b /> }} /></span>
        </li>
      </ul>
    </aside>
  );
}

/**
 * The branch the session works on: its own in a worktree, else the one
 * checked out in the project's folder, read from the machine when the card
 * opens and as the session's state changes. "": not a git repository;
 * undefined: not known (yet, or the machine can't be read).
 */
function useBranch(s: Session, path: string): string | undefined {
  const [read, setRead] = useState<string>();
  useEffect(() => {
    setRead(undefined);
    if (s.branch !== "" || path === "") return;
    let live = true;
    local.listMachineFolders({ machineId: s.machineId, path }).then(
      (r) => live && setRead(r.repo ? r.branch : ""),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [s.branch, s.machineId, path, s.status]);
  return s.branch !== "" ? s.branch : read;
}
