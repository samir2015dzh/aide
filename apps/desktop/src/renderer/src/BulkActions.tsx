import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { Session } from "@aide/proto/session";
import { displayTitle, interruptions } from "@aide/core";
import { local } from "./api";
import { eachOf, finished, readable, someNames, stillUnread } from "./bulk";
import { Icon } from "./icons";
import { i18n } from "../../shared/i18n";
import { errorText, useStore, type Store } from "./store";

/**
 * 全部标为已读 and 归档全部已完成 (工单 #242), above a list of sessions: what finished well is marked read in one click,
 * the count going to nothing there and then; what finished goes to the archive, said with an undo and where to find
 * it again. A turn at work, a question waiting or a failure is never taken (bulk.ts).
 */
export function BulkActions({ sessions }: { sessions: readonly Session[] }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [busy, setBusy] = useState<"" | "read" | "archive">("");
  // How far it is while it runs, n of all (工单 #291 #38).
  const [through, setThrough] = useState({ n: 0, of: 0 });
  const toRead = sessions.filter(readable);
  const unfinished = new Set(interruptions(st.sessions).map((i) => i.session.sessionId));
  const toArchive = sessions.filter((s) => finished(s, unfinished));
  if (toRead.length === 0 && toArchive.length === 0 && busy === "") return null;
  const step = (of: number) => (setThrough({ n: 0, of }), (n: number) => setThrough({ n, of }));

  const markRead = async () => {
    setBusy("read");
    const got = await eachOf(toRead, async (s) => {
      const r = (await local.markSessionSeen({ sessionId: s.sessionId, read: true })).session;
      // A machine older than 工单 #242 takes no read: it is opened then.
      if (stillUnread(r)) await local.markSessionSeen({ sessionId: s.sessionId, opened: true });
    }, 6, step(toRead.length));
    await st.refresh();
    setBusy("");
    st.show(
      got.failed === 0
        ? t("bulk.readDone", { count: got.ok.length })
        : t("bulk.readSome", { count: got.ok.length, failed: got.failed, which: which(got.bad), why: errorText(got.why) }),
      undefined,
      // Some failed: a warning, never the check of a success (工单 #291 #16).
      got.failed === 0 ? undefined : "error",
    );
  };

  const archiveAll = async () => {
    setBusy("archive");
    await archiveFinished(st, toArchive, step(toArchive.length));
    setBusy("");
  };

  return (
    <div className="bulk-acts" role="group" aria-label={t("bulk.label")}>
      <button type="button" className="btn sm" data-testid="bulk-read" disabled={busy !== "" || toRead.length === 0} onClick={() => void markRead()}>
        <Icon name="check" className="sm" />
        {busy === "read" ? t("bulk.readingOf", { n: through.n, of: through.of }) : <>{t("bulk.read")}<span className="btn-n">{toRead.length}</span></>}
      </button>
      <button type="button" className="btn sm" data-testid="bulk-archive" disabled={busy !== "" || toArchive.length === 0} onClick={() => void archiveAll()}>
        <Icon name="archive" className="sm" />
        {busy === "archive" ? t("bulk.archivingOf", { n: through.n, of: through.of }) : <>{t("bulk.archive")}<span className="btn-n">{toArchive.length}</span></>}
      </button>
    </div>
  );
}

/** Which didn't go, by title, for the line that says so (工单 #291 #38). */
function which(bad: readonly Session[]): string {
  const { first, more } = someNames(bad.map(displayTitle));
  const names = new Intl.ListFormat(i18n.language, { type: "conjunction" }).format(first.map((name) => i18n.t("common:bulk.name", { name })));
  return more > 0 ? i18n.t("common:bulk.whichMore", { names }) : names;
}

/**
 * Archives what finished (bulk.ts finished), said with an undo and where to find it again: 归档全部已完成 (工单 #242), and a
 * project's group's own (工单 #292 条目 5). step hears how many are through.
 */
export async function archiveFinished(st: Store, toArchive: readonly Session[], step?: (n: number) => void) {
  const got = await eachOf(toArchive, (s) => local.archiveSession({ sessionId: s.sessionId }), 6, step);
  await st.refresh();
  const undo = () => {
    void eachOf(got.ok, (s) => local.unarchiveSession({ sessionId: s.sessionId })).then(() => st.refresh());
  };
  st.show(
    got.failed === 0
      ? i18n.t("common:bulk.archiveDone", { count: got.ok.length })
      : i18n.t("common:bulk.archiveSome", { count: got.ok.length, failed: got.failed, which: which(got.bad), why: errorText(got.why) }),
    got.ok.length > 0 ? undo : undefined,
    got.failed === 0 ? undefined : "error", // (工单 #291 #16)
  );
}
