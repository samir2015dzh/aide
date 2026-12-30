import { useEffect, useState, type FormEvent } from "react";
import { useCloseSheet, useSheetDirty } from "./close";
import { useTranslation } from "react-i18next";
import { displayTitle } from "@aide/core";
import { local } from "../api";
import { useStore, type Sheet } from "../store";
import { useSendKey } from "../sendKey";
import { ErrorLine, useAction } from "./common";

/**
 * Forking a session from the end of a turn (0: its base): a new task of the owner's on the same project, agent and
 * model, its worktree as that turn left it, its first message the next turn's, prefilled to edit. The session forked
 * from is not changed. Forked, the new task opens once the list has it.
 */
export function ForkSheet({ sheet }: { sheet: Extract<Sheet, { kind: "fork" }> }) {
  const { t } = useTranslation("session");
  const ts = useTranslation("sheets").t;
  const st = useStore();
  const [prompt, setPrompt] = useState(sheet.prompt);
  // Cancelled with the prompt changed, it asks first (工单 #291 #3).
  useSheetDirty(prompt !== sheet.prompt);
  const close = useCloseSheet();
  // A second click, or a retry after the answer was lost, forks no second task.
  const sendKey = useSendKey();
  const [started, setStarted] = useState<string>();
  const act = useAction();
  const { set } = st;
  const has = started !== undefined && st.sessions.some((s) => s.sessionId === started);
  useEffect(() => {
    if (!started) return;
    const open = () => set({ sheet: null, selection: { kind: "session", id: started } });
    if (has) return open();
    const late = setTimeout(open, 10_000);
    return () => clearTimeout(late);
  }, [started, has, set]);
  const ready = prompt.trim() !== "";
  const busy = act.busy || !!started;
  const fork = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || busy) return;
    await act.go(async () => {
      const s = (await local.forkSession({ sessionId: sheet.sessionId, turn: sheet.turn, prompt, idempotencyKey: sendKey.of(prompt), shareWorkspace: Boolean(sheet.shareWorkspace) })).session!;
      st.show(t("actions.forked", { title: displayTitle(s) }));
      setStarted(s.sessionId);
    });
  };
  const messageKey = sheet.shareWorkspace
    ? sheet.turn > 0
      ? "actions.forkMessageShare"
      : "actions.forkMessageShareBase"
    : sheet.turn > 0
      ? "actions.forkMessage"
      : "actions.forkMessageBase";
  return (
    <form onSubmit={fork}>
      <h3 id="sheet-title">{sheet.turn > 0 ? t("actions.forkTitle", { turn: sheet.turn }) : t("actions.forkTitleBase")}</h3>
      <p className="sub">{t(messageKey, { turn: sheet.turn })}</p>
      <label className="wk-lab" htmlFor="fork-prompt">{t("actions.forkPrompt")}</label>
      <textarea
        id="fork-prompt"
        className="field ns-prompt"
        rows={5}
        autoFocus
        value={prompt}
        onChange={(e) => setPrompt(e.target.value)}
        // ⌘↩ forks, as Send would; ↩ alone breaks the line.
        onKeyDown={(e) => e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing && fork(e)}
      />
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={close}>{ts("cancel")}</button>
        <button type="submit" className="btn primary" disabled={busy || !ready}>
          {busy ? t("actions.forking") : t("actions.forkButton")}
        </button>
      </div>
    </form>
  );
}
