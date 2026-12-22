import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ConnectError } from "@connectrpc/connect";
import { ErrorReasonSchema } from "@aide/proto/local";
import { RollbackFileChange, type RollbackFile, type RollbackPreview } from "@aide/proto/session";
import { local } from "../api";
import { prefillComposer } from "../session/prefill";
import { SRow, Switch } from "../settings/common";
import { needsUpdate } from "../skew";
import { errorText, useStore, type Sheet } from "../store";
import { useCloseSheet } from "./close";
import { ErrorLine } from "./common";

/**
 * Rolling a session back to the end of a turn (0: its base), confirmed on what it does to the worktree's files as they
 * are (工单 #310): those put back or deleted, and apart from them the new ones no snapshot holds, kept unless the owner
 * turns their deletion on. Files changed since the preview, nothing is rolled back and a new preview shows. A machine
 * older than previews says so, and rolls back as it did.
 */
export function RollbackSheet({ sheet }: { sheet: Extract<Sheet, { kind: "rollback" }> }) {
  const { t } = useTranslation("session");
  const ts = useTranslation("sheets").t;
  const st = useStore();
  const close = useCloseSheet();
  const { sessionId, to, last, prompt, messageSeq } = sheet;
  const [preview, setPreview] = useState<RollbackPreview | "old">();
  const [stale, setStale] = useState(false);
  const [deleteNew, setDeleteNew] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  // What the newest look asked for shows: an earlier one's answer, or one after the sheet closed, does not.
  const asked = useRef(0);
  const look = useCallback(async () => {
    const n = ++asked.current;
    setPreview(undefined);
    setDeleteNew(false);
    setError("");
    try {
      const p = await local.previewSessionRollback(messageSeq ? { sessionId, messageSeq } : { sessionId, turn: to });
      if (n === asked.current) setPreview(p);
    } catch (e) {
      if (n !== asked.current) return;
      if (needsUpdate(e)) setPreview("old");
      else setError(errorText(e));
    }
  }, [sessionId, to, messageSeq]);
  useEffect(() => {
    void look();
    return () => void asked.current++;
  }, [look]);

  const p = preview === "old" ? undefined : preview;
  const blocked = !!p && p.inTheWayCount > 0 && !deleteNew;
  const go = async () => {
    setBusy(true);
    setError("");
    try {
      await local.rollbackSession({ sessionId, ...(messageSeq ? { messageSeq } : { turn: to }), previewToken: p?.token ?? "", deleteNewFiles: deleteNew });
      if (prompt) prefillComposer(sessionId, prompt);
      st.set({ sheet: null });
      st.show(t("actions.rolledBack", { title: sheet.title, turn: to }));
    } catch (e) {
      if (e instanceof ConnectError && e.findDetails(ErrorReasonSchema)[0]?.reason === "rollback_preview_stale") {
        setStale(true);
        void look();
      } else setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <h3 id="sheet-title">{t("actions.rollbackTitle", { turn: to + 1 })}</h3>
      <p className="sub">{t("actions.rollbackMessage", { from: to + 1, to: last })}</p>
      {stale && p && <p className="rb-note" role="status">{t("rollback.stale")}</p>}
      {!preview && !error && <p className="rb-wait" role="status"><i className="erase-spin" />{t("rollback.loading")}</p>}
      {preview === "old" && <p className="rb-note">{t("rollback.old")}</p>}
      {p && (
        <div className="rb-lists">
          {p.changedCount + p.removedCount + p.newCount === 0 && <p className="sub">{t("rollback.none")}</p>}
          <Files title={t("rollback.changed", { count: p.changedCount })} note={p.uncommittedCount > 0 ? t("rollback.uncommittedNote", { count: p.uncommittedCount }) : ""} files={p.changed} count={p.changedCount} />
          <Files title={t("rollback.removed", { count: p.removedCount })} note={t("rollback.removedNote")} files={p.removed} count={p.removedCount} />
          <Files title={t("rollback.new", { count: p.newCount })} note={deleteNew ? t("rollback.newDeleted") : p.inTheWayCount === 0 ? t("rollback.newKept") : p.inTheWayCount < p.newCount ? t("rollback.restKept") : ""} files={p.newFiles} count={p.newCount} fresh />
          {p.inTheWayCount > 0 && (
            <p className="rb-note">
              {t("rollback.inTheWay", { count: p.inTheWayCount })} <button className="link" disabled={busy} onClick={() => (setStale(false), look())}>{t("rollback.again")}</button>
            </p>
          )}
          {p.newCount > 0 && (
            <div className="fgroup">
              <SRow title={t("rollback.deleteNew", { count: p.newCount })} desc={t("rollback.deleteNewDesc")}>
                <Switch on={deleteNew} label={t("rollback.deleteNew", { count: p.newCount })} set={setDeleteNew} disabled={busy} />
              </SRow>
            </div>
          )}
        </div>
      )}
      <ErrorLine text={error} />
      <div className="sheet-foot">
        <button className="btn" onClick={close}>{ts("cancel")}</button>
        {!preview && error ? (
          <button className="btn primary" onClick={look}>{t("rollback.retry")}</button>
        ) : (
          <button className="btn primary destructive" disabled={busy || !preview || blocked} onClick={go}>{t("actions.rollbackButton")}</button>
        )}
      </div>
    </>
  );
}

const words = {
  [RollbackFileChange.UNSPECIFIED]: undefined,
  [RollbackFileChange.REVERTED]: "rollback.reverted",
  [RollbackFileChange.DELETED]: "rollback.deleted",
  [RollbackFileChange.RESTORED]: "rollback.restored",
  [RollbackFileChange.UNSTAGED]: "rollback.unstaged",
} as const;

/** One list of the preview: each file's path, and what becomes of it; fresh: the files kept unless the owner says. */
function Files({ title, note, files, count, fresh }: { title: string; note: string; files: RollbackFile[]; count: number; fresh?: boolean }) {
  const { t } = useTranslation("session");
  if (count === 0) return null;
  return (
    <section className="rb-list" aria-label={title}>
      <h4>{title}</h4>
      {note && <p>{note}</p>}
      <ul>
        {files.map((f) => {
          const word = words[f.change];
          return (
            <li key={f.path}>
              <span className="rb-path">{visible(f.path)}</span>
              {f.inTheWay && <span className="au-badge orange">{t("rollback.blocks")}</span>}
              {f.uncommitted && !fresh && <span className="au-badge orange">{t("rollback.uncommitted")}</span>}
              {word && !fresh && <span className="rb-what">{t(word)}</span>}
            </li>
          );
        })}
        {count > files.length && <li className="rb-more">{t("rollback.more", { count: count - files.length })}</li>}
      </ul>
    </section>
  );
}

/** A path as it is, a line break or another control character in it shown as its escape. */
function visible(path: string): string {
  return path.replace(/\p{Cc}/gu, (c) => JSON.stringify(c).slice(1, -1));
}
