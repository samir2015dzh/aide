import { useTranslation } from "react-i18next";
import type { Session } from "@aide/proto/session";
import { displayTitle, nextPending, pendingQueue } from "@aide/core";
import { Icon } from "../icons";
import { keys } from "../platform";
import { useStore, useStored } from "../store";

/**
 * 下一个待处理 (工单 #295 条目 3), in the session page's toolbar: the next session the overview's 需要你处理 lists after
 * this one (packages/core nextPending; ⌘2 goes the same way), opened in its place; how many others wait on its corner.
 * Shown only while another waits. Nothing is marked: it only goes there.
 */
export function NextPendingButton({ s }: { s: Session }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const next = useStored((x) => nextPending(x.sessions, s.sessionId));
  const others = useStored((x) => pendingQueue(x.sessions).filter((o) => o.sessionId !== s.sessionId).length);
  if (!next) return null;
  return (
    <button
      className="tb"
      data-testid="next-pending"
      title={t("page.nextPendingTitle", { title: displayTitle(next), keys: keys("CmdOrCtrl+2") })}
      aria-label={t("page.nextPending")}
      onClick={() => st.select(next.sessionId)}
    >
      <Icon name="arrowR" />
      <span className="tb-badge" aria-hidden="true">{others}</span>
    </button>
  );
}
