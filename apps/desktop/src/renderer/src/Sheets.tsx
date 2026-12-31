import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { SheetCloseContext, type SheetAsk } from "./sheets/close";
import { useTranslation } from "react-i18next";
import { AddDeviceSheet, AddMachineSheet, AddProjectSheet } from "./sheets/Add";
import { AutomationSheet } from "./sheets/Automation";
import { AutomationRunsSheet } from "./sheets/AutomationRuns";
import { ConfirmSheet } from "./sheets/Confirm";
import { PersonaSheet } from "./sheets/Contacts";
import { DeleteRoomSheet, NewRoomSheet } from "./sheets/Rooms";
import { ToastView } from "./ToastCard";
import { EraseSheet } from "./sheets/Erase";
import { ForkSheet } from "./sheets/Fork";
import { NewGrantSheet } from "./sheets/NewGrant";
import { NewSessionSheet } from "./sheets/NewSession";
import { ProjectIgnoreSheet } from "./sheets/ProjectIgnore";
import { RollbackSheet } from "./sheets/Rollback";
import { AgentScopeSheet, ScopeSheet } from "./sheets/Scope";
import { WakeSheet } from "./sheets/Wake";
import { HooksSheet } from "./sheets/Hooks";
import { ChatCommandsSheet, ForwardSheet, HandoffSheet, ScheduleSheet } from "./session/SessionExtras";
import { PageBoundary, useFocusTrap, useLeaving } from "./components";
import { useStore, type Sheet } from "./store";

// Sheets over the window: connect an agent, start a session, add machine/project/device, scope, an agent's wake, confirm, erase everything, turning Her off. One at a time, in st.sheet (the app
// menu's commands open them through commands.ts).

const widths: Record<Sheet["kind"], number> = { newGrant: 620, addMachine: 560, addProject: 540, newSession: 600, persona: 600, newRoom: 620, addDevice: 520, scope: 560, agentScope: 520, wake: 480, confirm: 440, rollback: 560, fork: 520, erase: 520, deleteRoom: 480, hooks: 620, automation: 580, automationRuns: 860, projectIgnore: 560, forward: 560, handoff: 620, schedule: 560, chatCommands: 560 };

export function SheetHost() {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const { sheet, set } = st;
  const dirty = useRef<boolean | SheetAsk>(false);
  const [asking, setAsking] = useState<SheetAsk | null>(null);
  const setDirty = useCallback((d: boolean | SheetAsk) => void (dirty.current = d), []);
  // A sheet opened from another one goes back to it (工单 #291 #4).
  const back = sheet && "back" in sheet ? (sheet.back ?? null) : null;
  const close = useCallback(() => {
    const d = dirty.current;
    if (!d) return set({ sheet: back });
    // A one-time secret not yet copied (工单 #291 #6) asks in its own words.
    setAsking(d === true ? { ask: t("discard.ask"), keep: t("discard.keep"), drop: t("discard.drop") } : d);
  }, [set, back, t]);
  const drop = () => (setAsking(null), (dirty.current = false), set({ sheet: back }));
  // A new sheet starts with nothing to ask about.
  useEffect(() => setAsking(null), [sheet]);
  // Before the sheet is painted: an Escape pressed as soon as it shows closes it.
  useLayoutEffect(() => {
    if (!sheet) return;
    // Erasing everything is not left half way: its sheet has its own Cancel. A key a sheet took for itself stays its own.
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || sheet.kind === "erase" || e.defaultPrevented) return;
      e.preventDefault();
      if (asking) setAsking(null);
      else close();
    };
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [sheet, close, asking]);
  // Closed, it fades out as it was.
  const { shown, leaving } = useLeaving(sheet);
  // Opened again while it still fades out, it starts anew, not as it was left (a rollback's old preview, 工单 #310).
  const [opening, setOpening] = useState({ n: 0, open: false });
  if (opening.open !== !!sheet) setOpening({ n: opening.n + (sheet ? 1 : 0), open: !!sheet });
  // The keyboard stays in it while open, and goes back where it was (工单 #291 #48); a sheet after another takes it in again.
  const box = useRef<HTMLDivElement>(null);
  useFocusTrap(box, !!sheet, sheet?.kind);
  if (!shown) return null;
  return (
    <SheetCloseContext.Provider value={{ close, setDirty }}>
      <div className={`sheet-scrim ${leaving ? "leaving" : ""}`} />
      <div ref={box} tabIndex={-1} className={`sheet ${leaving ? "leaving" : ""}`} inert={leaving} role="dialog" aria-modal="true" aria-labelledby="sheet-title" style={{ width: widths[shown.kind] }}>
        <PageBoundary page={`${shown.kind} ${opening.n}`}>
          <Body key={`${shown.kind} ${opening.n}`} sheet={shown} />
        </PageBoundary>
        {asking && (
          <div className="sheet-discard" role="alertdialog" aria-label={asking.ask}>
            <span>{asking.ask}</span>
            <button type="button" className="btn sm" autoFocus onClick={() => setAsking(null)}>
              {asking.keep}
            </button>
            <button type="button" className="btn sm danger" onClick={drop}>
              {asking.drop}
            </button>
          </div>
        )}
        <ToastView inSheet />
      </div>
    </SheetCloseContext.Provider>
  );
}

function Body({ sheet }: { sheet: Sheet }) {
  switch (sheet.kind) {
    case "newGrant":
      return <NewGrantSheet />;
    case "addMachine":
      return <AddMachineSheet />;
    case "addProject":
      return <AddProjectSheet machineId={sheet.machineId} agent={sheet.agent} back={sheet.back} />;
    case "newSession":
      return <NewSessionSheet machineId={sheet.machineId} agent={sheet.agent} draft={sheet.draft} />;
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
    case "rollback":
      return <RollbackSheet sheet={sheet} />;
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
