import {
  ReceiptRecipient_State,
  SessionStatus,
  UnfinishedReason_Kind,
  type ReceiptRecipient,
  type Session,
  type UnfinishedReason,
} from "@aide/proto/session";
import { t } from "./i18n";

// A turn that ended without its work being done, and where its receipt went (工单 #277): how the apps say it — a chip
// in the lists, a tip under the session page's title, and the receipt's card in the session's settings.

/** Why the session's last turn is not the end of its work; none while a turn runs, or when it is. */
export function unfinishedReasons(s: Session): UnfinishedReason[] {
  if (s.status === SessionStatus.RUNNING || s.status === SessionStatus.QUEUED || s.status === SessionStatus.PREPARING) return [];
  return s.unfinished?.reasons ?? [];
}

/**
 * What the apps call out: the reasons other than work still running in the background, which the background chip and
 * tip already show (工单 #276), and which ends by itself.
 */
export function unfinishedShown(s: Session): UnfinishedReason[] {
  return unfinishedReasons(s).filter((r) => r.kind !== UnfinishedReason_Kind.BACKGROUND);
}

/** The chip in a session's row: 「未做完」. */
export function unfinishedChip(): string {
  return t("unfinished.chip");
}

/** The tip's title: 「这一轮结束了，但活没干完」. */
export function unfinishedTitle(): string {
  return t("unfinished.title");
}

/** One reason, in a line. */
export function unfinishedLine(r: UnfinishedReason): string {
  switch (r.kind) {
    case UnfinishedReason_Kind.BACKGROUND:
      return t("unfinished.background", { what: r.detail });
    case UnfinishedReason_Kind.SAYS_UNFINISHED:
      return t("unfinished.says", { what: r.detail });
    case UnfinishedReason_Kind.OUTPUTS_MISSING:
      return t("unfinished.outputs", { what: r.detail.split(", ").join(t("background.and")) });
    case UnfinishedReason_Kind.NO_PULL_REQUEST:
      return r.detail === "" ? t("unfinished.noPrInPlace") : t("unfinished.noPr", { branch: r.detail });
    case UnfinishedReason_Kind.BACKGROUND_STOPPED:
      return t("unfinished.stopped", { what: r.detail });
  }
  return r.detail;
}

/** The tip's last line: what to do. */
export function unfinishedNote(): string {
  return t("unfinished.note");
}

/**
 * The receipt card's badge for a recipient: 「已送达」「等待中继」「投递失败」, and 「已读并汇报」 once the agent that asked for
 * the turn acknowledged it handled (工单 #285: the turn is no new result for the owner then).
 */
export function receiptStateTitle(r: ReceiptRecipient): string {
  switch (r.state) {
    case ReceiptRecipient_State.HANDLED:
      return t("receipt.handled");
    case ReceiptRecipient_State.SENT:
      return t("receipt.sent");
    case ReceiptRecipient_State.WAITING:
      return t("receipt.waiting");
    case ReceiptRecipient_State.DROPPED:
      return t("receipt.dropped");
  }
  return "";
}

/** The receipt's kind, said: 「完成」「未做完」「失败」「被打断」. */
export function receiptKindTitle(kind: string): string {
  return t(`receipt.kind.${kind}`, { defaultValue: kind });
}
