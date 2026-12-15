import { useLayoutEffect } from "react";
import { AddDeviceSheet, AddMachineSheet, AddProjectSheet } from "./sheets/Add";
import { AutomationSheet } from "./sheets/Automation";
import { AutomationRunsSheet } from "./sheets/AutomationRuns";
import { ConfirmSheet } from "./sheets/Confirm";
import { PersonaSheet } from "./sheets/Contacts";
import { DeleteRoomSheet, NewRoomSheet } from "./bots/Rooms";
import { ToastView } from "./MainWindow";
import { EraseSheet } from "./sheets/Erase";
import { ForkSheet } from "./sheets/Fork";
import { NewGrantSheet } from "./sheets/NewGrant";
import { NewSessionSheet } from "./sheets/NewSession";
import { ProjectIgnoreSheet } from "./sheets/ProjectIgnore";
import { AgentScopeSheet, ScopeSheet } from "./sheets/Scope";
import { WakeSheet } from "./sheets/Wake";
import { HooksSheet } from "./sheets/Hooks";
import { ChatCommandsSheet, ForwardSheet, HandoffSheet, ScheduleSheet } from "./session/SessionExtras";
import { useLeaving } from "./components";
import { useStore, type Sheet } from "./store";
import "./sheets/sheets.css";

// Sheets over the window: connect an agent, start a session, add machine/project/device, scope, an agent's wake, confirm, erase everything, turning Her off. One at a time, in st.sheet (the app
// menu's commands open them through commands.ts).

const widths: Record<Sheet["kind"], number> = { newGrant: 620, addMachine: 560, addProject: 540, newSession: 600, persona: 600, newRoom: 620, addDevice: 520, scope: 560, agentScope: 520, wake: 480, confirm: 440, fork: 520, erase: 520, deleteRoom: 480, hooks: 620, automation: 580, automationRuns: 860, projectIgnore: 560, forward: 560, handoff: 620, schedule: 560, chatCommands: 560 };

export function SheetHost() {
  const st = useStore();
  const { sheet, set } = st;
  // Before the sheet is painted: an Escape pressed as soon as it shows closes it.
  useLayoutEffect(() => {
    if (!sheet) return;
    // Erasing everything is not left half way: its sheet has its own Cancel.
    const esc = (e: KeyboardEvent) => e.key === "Escape" && sheet.kind !== "erase" && set({ sheet: null });
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [sheet, set]);
  // Closed, it fades out as it was.
  const { shown, leaving } = useLeaving(sheet);
  if (!shown) return null;
  return (
    <>
      <div className={`sheet-scrim ${leaving ? "leaving" : ""}`} />
      <div className={`sheet ${leaving ? "leaving" : ""}`} inert={leaving} role="dialog" aria-modal="true" aria-labelledby="sheet-title" style={{ width: widths[shown.kind] }}>
        <Body key={shown.kind} sheet={shown} />
        <ToastView inSheet />
      </div>
    </>
  );
}

function Body({ sheet }: { sheet: Sheet }) {
  switch (sheet.kind) {
    case "newGrant":
      return <NewGrantSheet />;
    case "addMachine":
      return <AddMachineSheet />;
    case "addProject":
      return <AddProjectSheet machineId={sheet.machineId} agent={sheet.agent} />;
    case "newSession":
      return <NewSessionSheet machineId={sheet.machineId} agent={sheet.agent} />;
    case "persona":
      return <PersonaSheet draft={sheet.draft} />;
    case "newRoom":
      return <NewRoomSheet />;
    case "addDevice":
      return <AddDeviceSheet />;
    case "scope":
      return <ScopeSheet clientId={sheet.clientId} renew={sheet.renew} />;
    case "agentScope":
      return <AgentScopeSheet machineId={sheet.machineId} agent={sheet.agent} />;
    case "wake":
      return <WakeSheet sheet={sheet} />;
    case "confirm":
      return <ConfirmSheet sheet={sheet} />;
    case "fork":
      return <ForkSheet sheet={sheet} />;
    case "erase":
      return <EraseSheet />;
    case "automation":
      return <AutomationSheet entry={sheet.entry} zones={sheet.zones} />;
    case "automationRuns":
      return <AutomationRunsSheet entry={sheet.entry} zones={sheet.zones} />;
    case "deleteRoom":
      return <DeleteRoomSheet machineId={sheet.machineId} roomId={sheet.roomId} name={sheet.name} members={sheet.members} />;
    case "hooks":
      return <HooksSheet sheet={sheet} />;
    case "projectIgnore":
      return <ProjectIgnoreSheet sheet={sheet} />;
    case "forward":
      return <ForwardSheet sheet={sheet} />;
    case "handoff":
      return <HandoffSheet s={sheet.s} />;
    case "schedule":
      return <ScheduleSheet s={sheet.s} />;
    case "chatCommands":
      return <ChatCommandsSheet projectId={sheet.projectId} reload={sheet.reload} />;
  }
}
