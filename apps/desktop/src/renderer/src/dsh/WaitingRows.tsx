import { useState } from "react";
import { useTranslation } from "react-i18next";
import { DSHQueueAction, type DSHQueuedMessage, type DSHSessionQueueResponse } from "@aide/proto/machine";
import { userWords } from "@aide/core";
import { local } from "../api";
import type { JustSent } from "../dshTakeover";
import { Icon } from "../icons";
import { errorText } from "../store";

/**
 * What a taken-over DSH session has not taken yet, in the order it will: into the turn that runs, or waiting for one of
 * its own, each to change, send now or take back; and the message just sent, until DSH shows it. After a turn was
 * stopped what waits stays, and goes when the owner says so. changed: the queue as it is now, or to be asked again.
 */
export function WaitingRows({ machineId, sessionId, items, running, just, changed }: {
  machineId: string; sessionId: string; items: DSHQueuedMessage[]; running: boolean; just?: JustSent; changed: (q?: DSHSessionQueueResponse) => void;
}) {
  const { t } = useTranslation("common");
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [edit, setEdit] = useState<{ itemId: string; text: string }>();
  const act = (itemId: string, action: DSHQueueAction, text = "") => {
    if (busy) return;
    setBusy(itemId);
    setError("");
    local.updateDSHQueue({ machineId, sessionId, itemId, action, text }).then(
      (q) => (setBusy(""), setEdit(undefined), changed(q)),
      // The words being changed stay: DSH may have taken the message up meanwhile, and they can be sent as a new one.
      (e) => (setBusy(""), setError(errorText(e)), changed()),
    );
  };
  // Changed until it is saved or let go, also once DSH took the message up: what was written is not thrown away.
  const lost = edit && !items.some((q) => q.itemId === edit.itemId);
  const editor = edit && (
    <form
      className="dsh-wait-edit"
      onSubmit={(e) => (e.preventDefault(), edit.text.trim() && !lost && act(edit.itemId, DSHQueueAction.DSH_QUEUE_ACTION_EDIT, edit.text))}
    >
      <textarea autoFocus rows={3} value={edit.text} aria-label={t("dsh.wait.editLabel")} onChange={(e) => setEdit({ ...edit, text: e.target.value })} onKeyDown={(e) => e.key === "Escape" && setEdit(undefined)} />
      {lost && <div className="outbox-meta" role="alert">{t("dsh.wait.editGone")}</div>}
      <div className="dsh-wait-acts">
        <button type="button" className="btn sm" onClick={() => setEdit(undefined)}>{t("dsh.cancel")}</button>
        <button type="submit" className="btn sm primary" disabled={lost || busy !== "" || !edit.text.trim()}>{t("dsh.wait.save")}</button>
      </div>
    </form>
  );
  return (
    <div className="outbox-list" data-testid="dsh-waiting" aria-live="polite">
      {items.map((q) => (
        <div key={q.itemId} className="outbox-item outbox-waiting">
          {q.from !== "owner" && <div className="um-by">{q.from ? t("dsh.viaAideBy", { name: q.fromName || q.from }) : t("dsh.wait.typed")}</div>}
          {edit?.itemId === q.itemId ? editor : (
            <div className="ubub">
              <div className="umsg">{userWords(q.text, q.attachments.length)}</div>
              {q.attachments.length > 0 && <div className="outbox-meta">{t("dsh.wait.files", { count: q.attachments.length })}</div>}
              <div className="outbox-meta outbox-wait">
                <Icon name={q.steering && running ? "bolt" : "clock"} className="sm" />
                {t(!running ? "dsh.wait.held" : q.steering ? "dsh.wait.steering" : "dsh.wait.queued")}
              </div>
            </div>
          )}
          {edit?.itemId !== q.itemId && (
            <div className="dsh-wait-acts">
              {q.editable && <button type="button" className="btn sm" disabled={busy !== ""} onClick={() => (setError(""), setEdit({ itemId: q.itemId, text: q.text }))}>{t("dsh.wait.edit")}</button>}
              {!(q.steering && running) && <button type="button" className="btn sm" disabled={busy !== ""} title={t(running ? "dsh.wait.nowHint" : "dsh.wait.nowIdleHint")} onClick={() => act(q.itemId, DSHQueueAction.DSH_QUEUE_ACTION_SEND_NOW)}>{t("dsh.wait.now")}</button>}
              <button type="button" className="btn sm" disabled={busy !== ""} onClick={() => act(q.itemId, DSHQueueAction.DSH_QUEUE_ACTION_REMOVE)}>{t("dsh.wait.remove")}</button>
            </div>
          )}
        </div>
      ))}
      {lost && <div className="outbox-item outbox-waiting">{editor}</div>}
      {just && (
        <div className="outbox-item outbox-pending">
          <div className="ubub">
            <div className="umsg">{userWords(just.text, just.files)}</div>
            {just.files > 0 && <div className="outbox-meta">{t("dsh.wait.files", { count: just.files })}</div>}
            <div className="outbox-meta outbox-wait">
              <Icon name={just.steered ? "bolt" : "clock"} className="sm" />
              {t(just.steered ? "dsh.wait.steering" : "dsh.wait.handed")}
            </div>
          </div>
        </div>
      )}
      {error && <div className="outbox-meta" role="alert">{error}</div>}
    </div>
  );
}
