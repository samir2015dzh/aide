import type { ChatCommand } from "@aide/proto/local";
import type { AgentModel } from "@aide/proto/machine";
import { SessionStatus, type Session } from "@aide/proto/session";
import { codingAgentTitle, isArchivable, isInterruptible, modelTitle } from "@aide/core";
import { i18n } from "../../../shared/i18n";
import type { SlashCommand } from "../bots/Composer";
import { runCommand } from "../commands";
import type { Store } from "../store";
import { restartSessionEngine } from "./SessionExtras";

// What a session's composer offers (工单 #92): the commands typing / lists, and the choices it runs with under it.

/**
 * The commands typed after / in a session's composer: the work-order macros the machine expands (!plan, !implement:
 * rust/crates/aide-machine/src/expand.rs), and the app's own session commands, as its menus run them (commands.ts), while they apply.
 */
export function sessionCommands(
  st: Store,
  s: Session,
  setText: (v: string) => void,
  chatCommands: ChatCommand[] = [],
  onSendDirect?: (prompt: string) => void,
): SlashCommand[] {
  const t = (k: "plan" | "implement" | "newSession" | "interrupt" | "archive" | "unarchive" | "copyId" | "restart") => i18n.t(`common:composer.cmd.${k}`);
  const custom: SlashCommand[] = chatCommands.map((cmd) => ({
    id: `cmd:${cmd.commandId}`,
    name: cmd.name.replace(/^\/+/, ""),
    label: cmd.description || cmd.prompt.slice(0, 60),
    run: () => {
      if (cmd.sendDirectly && onSendDirect) onSendDirect(cmd.prompt);
      else setText(cmd.prompt);
    },
  }));
  return [
    { id: "plan", name: "plan", label: t("plan"), run: () => setText("!plan ") },
    { id: "implement", name: "implement", label: t("implement"), run: () => setText("!implement ") },
    { id: "restart", name: "restart", label: t("restart"), run: () => void restartSessionEngine(st, s) },
    { id: "new", name: "new", label: t("newSession"), run: () => st.set({ sheet: { kind: "newSession", machineId: s.machineId, agent: s.agent } }) },
    ...(isInterruptible(s) ? [{ id: "interrupt", name: "stop", label: t("interrupt"), run: () => runCommand(st, "interrupt") }] : []),
    ...(isArchivable(s) ? [{ id: "archive", name: "archive", label: t("archive"), run: () => runCommand(st, "archive") }] : []),
    ...(s.status === SessionStatus.ARCHIVED ? [{ id: "unarchive", name: "unarchive", label: t("unarchive"), run: () => runCommand(st, "unarchive") }] : []),
    { id: "copyId", name: "id", label: t("copyId"), run: () => runCommand(st, "copySessionId") },
    ...custom,
  ];
}

/** The model and effort the session runs with, in words (工单 #92), told where they are not chosen; an agent that does not tell its model follows its own setting. */
export function sessionParams(s: Session, models?: AgentModel[]): { model: string; effort: string } {
  return {
    model: s.model === "" ? i18n.t("session:inspector.sameAs", { agent: codingAgentTitle(s.agent) }) : modelTitle(s.model, models),
    effort: s.effort === "" ? "" : i18n.t(`firstrun:prepare.efforts.${s.effort}`, { defaultValue: s.effort }),
  };
}
