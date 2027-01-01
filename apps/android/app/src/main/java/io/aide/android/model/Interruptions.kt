package io.aide.android.model

import io.aide.android.api.Session
import io.aide.android.ui.t
import java.time.Instant
import java.time.ZoneId

// 「未完成」 (工单 #306), as packages/core interruptions.ts, checked against the same cases
// (interruptions.json, as InterruptionsTest): the sessions whose last turn broke off, in one list, whatever
// broke it. No new state: its last turn failed or was stopped (stateOf), or ended with its work not done
// (unfinishedShown, 工单 #277). The machine keeps only that the owner put one away (Session.interruptionDismissed, over
// with its next turn). Worked out from the sessions as last known, so one whose machine went offline stays listed.

/** What broke it off, as the owner reads it; Unknown when nothing says (never guessed). */
enum class InterruptionWhy { Stopped, Exited, Quota, Network, Unfinished, Failed, Unknown }

data class Interruption(
    val session: Session,
    val why: InterruptionWhy,
    /** When it broke off. */
    val at: Instant,
    /** The machine goes on with it by itself then (工单 #293): not to be continued by hand, or it would run twice. */
    val resumesAt: Instant?,
    /** The owner can continue it: their own session (an agent's only takes its agent's messages), not resuming by itself. */
    val continues: Boolean,
)

/** What s's last turn left broken off; null when it did not, or the owner put it away or off (稍后再看: due, it is 需要你处理's). */
fun interruptionOf(s: Session): Interruption? {
    if (s.interruptionDismissed || s.later != null) return null
    val state = stateOf(s)
    val broke = state == SessionState.FAILED || state == SessionState.INTERRUPTED
    val ended = state == SessionState.DONE || state == SessionState.DONE_UNSEEN
    if (!broke && !(ended && unfinishedShown(s).isNotEmpty())) return null
    val resumesAt = if (broke) instantOrNull(s.quotaResumeAt) else null
    return Interruption(
        s,
        if (broke) whyOf(s.progress?.lastFailure?.kind.orEmpty()) else InterruptionWhy.Unfinished,
        (if (broke) null else instantOrNull(s.unfinished?.at.orEmpty())) ?: lastEventAt(s) ?: instant(s.updatedAt),
        resumesAt,
        continues = s.createdBy == "owner" && resumesAt == null,
    )
}

private fun whyOf(kind: String): InterruptionWhy = when (kind) {
    "FAILURE_KIND_INTERRUPTED" -> InterruptionWhy.Stopped
    "FAILURE_KIND_AGENT_CRASHED", "FAILURE_KIND_MEMORY_LIMIT" -> InterruptionWhy.Exited
    "FAILURE_KIND_QUOTA" -> InterruptionWhy.Quota
    "FAILURE_KIND_NETWORK" -> InterruptionWhy.Network
    else -> if (toldApart(kind)) InterruptionWhy.Failed else InterruptionWhy.Unknown
}

/** All of them, the newest first; not one another session took over (工单 #125: its rescue goes on with the work). */
fun interruptions(sessions: Collection<Session>): List<Interruption> {
    val rescued = sessions.mapNotNullTo(HashSet()) { it.rescuedFromSessionId.ifEmpty { null } }
    return sessions.filter { it.sessionId !in rescued }.mapNotNull(::interruptionOf)
        .sortedWith(compareByDescending<Interruption> { it.at }.thenByDescending { it.session.sessionId })
}

/** Its reason in a word or two: 「手动停止」「进程退出」「额度用完」…. */
fun interruptionTitle(why: InterruptionWhy): String = when (why) {
    InterruptionWhy.Stopped -> t("Stopped by hand", "手动停止")
    InterruptionWhy.Exited -> t("Process exited", "进程退出")
    InterruptionWhy.Quota -> t("Out of quota", "额度用完")
    InterruptionWhy.Network -> t("Network lost", "网络断开")
    InterruptionWhy.Unfinished -> t("Not done", "没做完")
    InterruptionWhy.Failed -> t("Failed", "出错停下")
    InterruptionWhy.Unknown -> t("Reason unknown", "原因未知")
}

/** What there is to say beyond the reason, in a line (never the agent's raw message); "" when nothing. */
fun interruptionDetail(i: Interruption, now: Instant, zone: ZoneId = ZoneId.systemDefault()): String {
    val f = i.session.progress?.lastFailure
    return when (i.why) {
        InterruptionWhy.Stopped -> ""
        InterruptionWhy.Unknown -> t("Nothing says what stopped it; open the session to see", "没有记下是什么让它停下的，打开会话看看")
        InterruptionWhy.Unfinished -> unfinishedShown(i.session).joinToString(" · ", transform = ::unfinishedLine)
        else -> {
            if (f == null) return ""
            val reset = if (i.resumesAt != null) null else resetLine(f.kind, f.resetsAt, f.resetSource, now, zone) // the automatic resume says when already
            listOfNotNull(failureHeadline(f.kind, agentTitle(i.session.agent), f.provider), reset?.text).joinToString(" · ")
        }
    }
}

/** 「等待自动续跑（14:05）」. */
fun interruptionResumes(at: Instant, now: Instant, zone: ZoneId = ZoneId.systemDefault()): String =
    t("Waiting to resume by itself (${clockAt(at, now, zone)})", "等待自动续跑（${clockAt(at, now, zone)}）")

/** What 继续 sends, as the desktop's. */
fun continuePrompt(): String = t("Continue the unfinished task.", "继续刚才没做完的任务。")

/**
 * The id of the message that continues it: one for each interruption, so a second tap, or another device, sends
 * nothing twice (SendMessageRequest.client_message_id).
 */
fun continueMessageId(s: Session): String =
    "continue-${s.sessionId}-${s.progress?.lastEventSeq?.takeIf { it != 0L } ?: instant(s.updatedAt).toEpochMilli()}"
