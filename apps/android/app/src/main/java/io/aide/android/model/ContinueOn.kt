package io.aide.android.model

import io.aide.android.api.ContinueSessionOnProgress
import io.aide.android.api.ContinueTarget
import io.aide.android.ui.t

// Continue On (工单 #250, docs/continue-on.md) on the phone, as on the desktop (continueView.ts): a session moved to
// another of the owner's machines from here, its stages, and why a machine can't take it.

/** A move this device asked for: its stage as last heard, or how it failed (then retried or put away). */
data class SessionMove(
    val sessionId: String,
    val machineId: String,
    val machineName: String,
    val stage: String = "preparing",
    val sent: Long = 0,
    val total: Long = 0,
    /** It failed: what the owner is told. */
    val error: String? = null,
    /** Where it went on, once made there. */
    val newSessionId: String = "",
)

/** The move with what the owner's device said of it next. */
fun SessionMove.stepped(p: ContinueSessionOnProgress): SessionMove = copy(
    stage = p.stage,
    sent = if (p.stage == "sending" || p.stage == "restoring") p.sent else sent,
    total = if (p.total > 0) p.total else total,
    newSessionId = p.session?.sessionId?.takeIf { it.isNotEmpty() } ?: newSessionId,
)

/** Whether it can still be called off: before the other machine makes the session of it. */
val SessionMove.cancellable: Boolean get() = error == null && stage in setOf("waiting", "preparing", "sending")

/** Its stage in the owner's words. */
fun SessionMove.stageText(): String {
    val m = machineName
    if (error != null) return t("Couldn’t continue it on $m: it goes on here.", "没能在 $m 上继续：会话仍留在这里。")
    return when (stage) {
        "waiting" -> t("Waiting for the turn to end, then moving to $m…", "等这一轮结束后迁移到 $m…")
        "sending" -> if (total > 0) {
            val pct = (sent * 100 / total).coerceIn(0, 100)
            t("Sending to $m… $pct% of ${size(total)}", "正在发送到 $m… $pct%，共 ${size(total)}")
        } else t("Sending to $m…", "正在发送到 $m…")
        "restoring" -> t("Setting it up on $m…", "正在 $m 上恢复…")
        "finishing" -> t("Finishing on $m…", "正在 $m 上收尾…")
        "done" -> t("Continued on $m", "已在 $m 上继续")
        else -> t("Getting ready to move to $m…", "正在准备迁移到 $m…")
    }
}

/** Why a machine can't take it, or null when it can: offline, out of reach, a reason with words, else as aided said it. */
fun whyNot(target: ContinueTarget): String? = when {
    target.available -> null
    target.code == "offline" -> t("${target.machineName} is offline.", "${target.machineName} 不在线。")
    target.code == "unreachable" -> t("${target.machineName} can’t be reached right now.", "现在连不上 ${target.machineName}。")
    else -> reasonText(target.code, emptyMap(), target.reason) ?: target.reason
}

private fun size(n: Long): String {
    val mib = n / (1024.0 * 1024.0)
    return when {
        mib >= 10 -> "${Math.round(mib)} MB"
        mib >= 0.1 -> String.format(java.util.Locale.ROOT, "%.1f MB", mib)
        else -> "${maxOf(1, Math.round(n / 1024.0))} KB"
    }
}
