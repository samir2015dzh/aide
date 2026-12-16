import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { Session } from "@aide/proto/session";
import { local } from "./api";
import { eachOf, finished, readable, stillUnread } from "./bulk";
import { Icon } from "./icons";
import { errorText, useStore } from "./store";

/**
 * 全部标为已读 and 归档全部已完成 (工单 #242), above a list of sessions: what finished well is marked read in one click,
 * the count going to nothing there and then; what finished goes to the archive, said with an undo and where to find
 * it again. A turn at work, a question waiting or a failure is never taken (bulk.ts).
 */
export function BulkActions({ sessions }: { sessions: readonly Session[] }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [busy, setBusy] = useState<"" | "read" | "archive">("");
  const toRead = sessions.filter(readable);
  const toArchive = sessions.filter(finished);
  if (toRead.length === 0 && toArchive.length === 0 && busy === "") return null;

  const markRead = async () => {
    setBusy("read");
    const got = await eachOf(toRead, async (s) => {
      const r = (await local.markSessionSeen({ sessionId: s.sessionId, read: true })).session;
      // A machine older than 工单 #242 takes no read: it is opened then.
      if (stillUnread(r)) await local.markSessionSeen({ sessionId: s.sessionId, opened: true });
    });
    await st.refresh();
    setBusy("");
    st.show(
      got.failed === 0
        ? t("bulk.readDone", { count: got.ok.length })
        : t("bulk.readSome", { count: got.ok.length, failed: got.failed, why: errorText(got.why) }),
      undefined,
      // Some failed: a warning, never the check of a success (工单 #291 #16).
      got.failed === 0 ? undefined : "error",
    );
  };

  const archiveAll = async () => {
    setBusy("archive");
    const got = await eachOf(toArchive, (s) => local.archiveSession({ sessionId: s.sessionId }));
    await st.refresh();
    setBusy("");
    const undo = () => {
      void eachOf(got.ok, (s) => local.unarchiveSession({ sessionId: s.sessionId })).then(() => st.refresh());
    };
    st.show(
      got.failed === 0
        ? t("bulk.archiveDone", { count: got.ok.length })
        : t("bulk.archiveSome", { count: got.ok.length, failed: got.failed, why: errorText(got.why) }),
      got.ok.length > 0 ? undo : undefined,
      got.failed === 0 ? undefined : "error", // (工单 #291 #16)
    );
  };

  return (
    <div className="bulk-acts" role="group" aria-label={t("bulk.label")}>
      <button type="button" className="btn sm" data-testid="bulk-read" disabled={busy !== "" || toRead.length === 0} onClick={() => void markRead()}>
        <Icon name="check" className="sm" />
        {busy === "read" ? t("bulk.reading") : <>{t("bulk.read")}<span className="btn-n">{toRead.length}</span></>}
      </button>
      <button type="button" className="btn sm" data-testid="bulk-archive" disabled={busy !== "" || toArchive.length === 0} onClick={() => void archiveAll()}>
        <Icon name="archive" className="sm" />
        {busy === "archive" ? t("bulk.archiving") : <>{t("bulk.archive")}<span className="btn-n">{toArchive.length}</span></>}
      </button>
    </div>
  );
}
