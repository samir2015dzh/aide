package io.aide.android.model

import io.aide.android.api.Session
import io.aide.android.ui.t
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter

// 工单 #293, as the desktop's in @aide/core (resets.ts): when a failure can be tried again, and when the machine goes on
// by itself, as the session page says them where it tells the failure. An estimate never reads as an exact time.

/** A time to come, or just gone: "14:05" today, else with its date ("12月18日 14:05", "Dec 18 14:05"). */
fun clockAt(at: Instant, now: Instant, zone: ZoneId = ZoneId.systemDefault()): String {
    val hm = DateTimeFormatter.ofPattern("HH:mm").withZone(zone).format(at)
    if (LocalDate.ofInstant(at, zone) == LocalDate.ofInstant(now, zone)) return hm
    val d = LocalDate.ofInstant(at, zone)
    return t("${DateTimeFormatter.ofPattern("MMM d", java.util.Locale.ENGLISH).format(d)} $hm", "${d.monthValue}月${d.dayOfMonth}日 $hm")
}

/** A line of a failure's times: its words, and whether it is an estimate (shown apart, with estimateHint). */
data class ResetLine(val text: String, val estimate: Boolean)

/**
 * When a failure (kind, Failure.resetsAt and resetSource) can be tried again: a quota's reset, a rate limit's end as
 * the agent said it, or the machine's own retry; null when nothing says when.
 */
fun resetLine(kind: String, resetsAt: String, resetSource: String, now: Instant, zone: ZoneId = ZoneId.systemDefault()): ResetLine? {
    val at = instantOrNull(resetsAt) ?: return null
    val time = clockAt(at, now, zone)
    val past = !at.isAfter(now)
    if (resetSource == "RESET_SOURCE_RETRY") return if (past) null else ResetLine(t("Retries by itself at $time", "$time 自动重试"), false)
    val estimate = resetSource == "RESET_SOURCE_ESTIMATE"
    return when {
        kind == "FAILURE_KIND_QUOTA" -> ResetLine(
            when {
                estimate && past -> t("Quota expected back by about $time (estimate)", "额度预计已在 $time 前后恢复（估算）")
                estimate -> t("Quota expected back around $time (estimate)", "额度预计 $time 前后恢复（估算）")
                past -> t("Quota should be back since $time", "额度应已在 $time 恢复")
                else -> t("Quota back around $time", "额度约 $time 恢复")
            },
            estimate,
        )
        kind == "FAILURE_KIND_RATE_LIMIT" && !past && !estimate -> ResetLine(t("Can be retried around $time", "约 $time 可再试"), false)
        else -> null
    }
}

/** What an estimate is, said beside it (agent: the coding agent's title). */
fun estimateHint(agent: String): String =
    t("$agent did not say when its quota resets: this is an estimate, the real time may differ.", "$agent 没说额度何时恢复，这是估算，以实际为准。")

/** The automatic resume after a quota: its words, and whether it is scheduled (else off). */
data class ResumeLine(val text: String, val scheduled: Boolean)

/**
 * The automatic resume after the quota resets, for a session whose last failure is its quota: scheduled (and when), or
 * off by its agent's policy (autoResume: the machine's AgentStatus.quotaRecovery.autoResumeOnReset; null when not
 * known). null when neither: another failure, or on with nothing scheduled. Off, the failure card leads to its switch
 * (resumeSettings), on its agent's settings page (所有者 2026-12-18 裁定).
 */
fun autoResumeLine(s: Session, autoResume: Boolean?, now: Instant, zone: ZoneId = ZoneId.systemDefault()): ResumeLine? {
    if (s.progress?.lastFailure?.kind != "FAILURE_KIND_QUOTA") return null
    instantOrNull(s.quotaResumeAt)?.let { return ResumeLine(t("Auto-resume scheduled (${clockAt(it, now, zone)})", "已安排自动续跑（${clockAt(it, now, zone)}）"), true) }
    if (autoResume == false) return ResumeLine(t("Auto-resume is off", "未开启自动续跑"), false)
    return null
}

/** The way from 「未开启自动续跑」 to its switch, as the desktop's (chat.resumeSettings). */
fun resumeSettings(): String = t("Turn it on in Settings", "去设置开启")

/** Whether a quota recovery policy, as its machine gave it (protojson), resumes by itself after the quota resets. */
fun autoResumeOf(policy: JsonObject): Boolean = (policy["autoResumeOnReset"] as? JsonPrimitive)?.booleanOrNull ?: false

/**
 * The policy as its machine gave it, with only its auto-resume set (工单 #293 跟进): its other paths — the fallback
 * agents, handing off, switching accounts and its risk fields — go back exactly as they were read.
 */
fun withAutoResume(policy: JsonObject, agent: String, on: Boolean): JsonObject =
    JsonObject(policy + mapOf("agent" to JsonPrimitive(agent), "autoResumeOnReset" to JsonPrimitive(on)))
