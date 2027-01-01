package io.aide.android.model

import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.SilentBurnAlert
import io.aide.android.ui.t
import java.time.Instant
import java.util.Locale

// 工单 #242: 全部标为已读 and 归档全部已完成 take what finished, and nothing else — never a turn at work, a question
// waiting for an answer or a failure to look at, nor one put off (稍后再看), its time come or not (as the desktop's bulk.ts).

/** Finished well, its result not opened yet: what 全部标为已读 takes. */
fun readable(s: Session): Boolean =
    s.status == SessionStatus.IDLE && s.progress?.lastFailure == null && s.progress?.pendingQuestion == null && s.later == null && unseen(s)

/**
 * Finished (well, or stopped on purpose), nothing waiting on it: what 归档全部已完成 takes. Not one 「未完成」 lists
 * ([unfinished]: their ids, World.unfinishedIds, 所有者 2026-12-22), until the owner puts it away there.
 */
fun finished(s: Session, unfinished: Set<String>): Boolean {
    val f = s.progress?.lastFailure
    return s.status == SessionStatus.IDLE && s.progress?.pendingQuestion == null && s.later == null && (f == null || f.kind == "FAILURE_KIND_INTERRUPTED") && s.sessionId !in unfinished
}

/** What 归档该项目全部已完成 takes (工单 #292 条目 5): what finished, as 归档全部已完成 takes it, of one machine's project alone. */
fun finishedOf(sessions: Collection<Session>, machineId: String, projectId: String, unfinished: Set<String>): List<Session> =
    sessions.filter { it.machineId == machineId && it.projectId == projectId && finished(it, unfinished) }

/**
 * What a silent burn alert says in words (工单 #243, as packages/core silentBurnText): what is using quota, the evidence
 * (when it was last at it, what it used meanwhile) and, apart, what the session's finished turns used — no background
 * use. The machine's own detail is English, for logs.
 */
data class BurnText(val what: String, val evidence: String, val turnUse: String, val process: String)

private fun usd(n: Double): String = String.format(Locale.ROOT, if (n < 0.01) "~$%.4f" else "~$%.2f", n)

fun burnText(a: SilentBurnAlert, now: Instant): BurnText {
    val last = a.lastActivityAt.takeIf { it.isNotEmpty() }?.let { t("last active ${agoText(instant(it), now)}", "最近一次活动 ${agoText(instant(it), now)}") }.orEmpty()
    val used = a.burnedInputTokens + a.burnedOutputTokens
    val cost = if (a.costUsd > 0) " · ${usd(a.costUsd)}" else ""
    val turnTokens = a.turnInputTokens + a.turnOutputTokens
    val turnUse = if (turnTokens > 0) t("finished turns used ${tokensText(turnTokens)} tokens (not background use)", "已完成回合用量 ${tokensText(turnTokens)} token（不是后台消耗）") +
        (if (a.turnCostUsd > 0) " · ${usd(a.turnCostUsd)}" else "") else ""
    val process = if (a.agentProcess) t("agent process still running", "Agent 进程仍在运行") else ""
    val since = a.unattendedSince.takeIf { it.isNotEmpty() }?.let { agoText(instant(it), now) }
    return when (a.kind) {
        "background_activity" -> {
            val n = maxOf(1, a.wakes)
            BurnText(
                t("Between turns the agent went on by itself $n time(s) (woke up, or automatic cache warm-ups)", "回合之外 Agent 自己又干了 $n 次活（自行唤醒或自动保温缓存）"),
                listOf(last, if (used > 0) t("${tokensText(used)} tokens used between turns", "回合外增量 ${tokensText(used)} token") + cost else t("use between turns: not reported by the agent", "回合外增量：Agent 未上报用量"))
                    .filter { it.isNotEmpty() }.joinToString(" · "),
                turnUse, process,
            )
        }
        "safety_monitor" -> BurnText(
            t("Antigravity Safety Monitor escalated ${a.burnedTurns} time(s)", "Antigravity 安全守护升级调用 ${a.burnedTurns} 次"),
            listOf(since?.let { t("since $it", "自 $it 起") }.orEmpty(), a.detail).filter { it.isNotEmpty() }.joinToString(" · "),
            "", process,
        )
        else -> BurnText(
            since?.let { t("A turn has been running with no input since $it", "回合一直在跑，${it}起没有人输入") } ?: t("A turn has been running a long time with no input", "回合一直在跑，长时间没有人输入"),
            listOf(last, if (a.burnedTurns > 0) t("${a.burnedTurns} turns finished unattended · ${tokensText(used)} tokens", "无人值守期间已完成 ${a.burnedTurns} 轮 · ${tokensText(used)} token") + cost else "")
                .filter { it.isNotEmpty() }.joinToString(" · "),
            turnUse, process,
        )
    }
}
