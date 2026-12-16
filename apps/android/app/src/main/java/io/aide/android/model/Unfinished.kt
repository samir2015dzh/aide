package io.aide.android.model

import io.aide.android.api.ReceiptRecipient
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.UnfinishedReason
import io.aide.android.ui.t

// A turn that ended without its work being done, and where its receipt went (工单 #277), in the desktop's words
// (packages/core unfinished.ts): a chip in the lists, a tip under the session page's header, and the receipt's card
// in the session's settings.

/** Why the session's last turn is not the end of its work; none while a turn runs, or when it is. */
fun unfinishedReasons(s: Session): List<UnfinishedReason> =
    if (s.status == SessionStatus.RUNNING || s.status == SessionStatus.QUEUED || s.status == SessionStatus.PREPARING) emptyList()
    else s.unfinished?.reasons.orEmpty()

/** What the apps call out: the reasons other than work still running in the background, which the background chip and tip show (工单 #276). */
fun unfinishedShown(s: Session): List<UnfinishedReason> = unfinishedReasons(s).filter { it.kind != UnfinishedReason.BACKGROUND }

/** The chip in a session's row: 「未做完」. */
fun unfinishedChip(): String = t("Unfinished", "未做完")

/** The tip's title. */
fun unfinishedTitle(): String = t("This turn ended, but the work isn't done", "这一轮结束了，但活没干完")

/** One reason, in a line. */
fun unfinishedLine(r: UnfinishedReason): String = when (r.kind) {
    UnfinishedReason.BACKGROUND -> t("Still running in the background: ${r.detail}", "后台还在跑：${r.detail}")
    UnfinishedReason.SAYS_UNFINISHED -> t("It says it isn't done: ${r.detail}", "它自己说还没做完：${r.detail}")
    UnfinishedReason.OUTPUTS_MISSING -> {
        val what = r.detail.split(", ").joinToString(t(", ", "、"))
        t("Expected outputs missing: $what", "约定的产物缺：$what")
    }
    UnfinishedReason.NO_PULL_REQUEST ->
        if (r.detail.isEmpty()) t("A pull request was expected, but it works in the project's folder, with no branch of its own", "约定要开 PR，但它在项目目录里干活，没有自己的分支")
        else t("A pull request was expected; branch ${r.detail} has none", "约定要开 PR，分支 ${r.detail} 上没有")
    UnfinishedReason.BACKGROUND_STOPPED ->
        t("Background work stopped with the process and won't wake the session: ${r.detail}", "后台任务随进程停止，不会再唤醒会话：${r.detail}")
    else -> r.detail
}

/** The tip's last line: what to do. */
fun unfinishedNote(): String = t("Send it a message to have it go on.", "要它接着做，就发一条消息。")

/** The receipt card's title. */
fun receiptTitle(): String = t("Receipt", "回执")

/** A recipient's state, said: 「已送达」「等待中继」「投递失败」, and 「已读并汇报」 once the agent acknowledged it handled (工单 #285). */
fun receiptStateTitle(state: String): String = when (state) {
    ReceiptRecipient.HANDLED -> t("Read and reported", "已读并汇报")
    ReceiptRecipient.SENT -> t("Delivered", "已送达")
    ReceiptRecipient.WAITING -> t("Waiting for the relay", "等待中继")
    ReceiptRecipient.DROPPED -> t("Not delivered", "投递失败")
    else -> ""
}

/** The worst of its recipients' states: one not delivered, then one waiting, then one delivered, else read and reported. */
fun receiptWorst(recipients: List<ReceiptRecipient>): String = when {
    recipients.any { it.state == ReceiptRecipient.DROPPED } -> ReceiptRecipient.DROPPED
    recipients.any { it.state == ReceiptRecipient.WAITING } -> ReceiptRecipient.WAITING
    recipients.isNotEmpty() && recipients.all { it.state == ReceiptRecipient.HANDLED } -> ReceiptRecipient.HANDLED
    else -> ReceiptRecipient.SENT
}

/** The receipt's kind, said: 「完成」「未做完」「失败」「被打断」. */
fun receiptKindTitle(kind: String): String = when (kind) {
    "turn_done" -> t("Done", "完成")
    "turn_unfinished" -> t("Unfinished", "未做完")
    "failure" -> t("Failed", "失败")
    "interrupted" -> t("Interrupted", "被打断")
    else -> kind
}

/** The card's last line: which turn's receipt, of what kind. */
fun receiptTurnLine(turn: Int, kind: String): String = t("Receipt of turn $turn · ${receiptKindTitle(kind)}", "第 $turn 轮结束时的回执 · ${receiptKindTitle(kind)}")

/** Said of a recipient whose agent connected again since: the receipt went to where it is now. */
fun receiptRedirected(): String = t("Its dispatcher connected again: sent to where it is now", "派单方重连过，已转投它现在的连接")
