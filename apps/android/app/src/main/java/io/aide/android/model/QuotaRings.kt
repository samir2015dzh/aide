package io.aide.android.model

import io.aide.android.api.UsageWindow

// 额度显示的两圈（工单 #304，所有者 2026-12-19：安卓那边也改成两个圈）：外圈 5 小时限额，内圈每周限额，各按剩余画弧、
// 按快慢着色；旁边两个剩余数字同色。As on the desktop (quotaRings.ts).

/** How a window stands: fine, running out before it resets (or less than 15% left), or used up. */
enum class QuotaTone { Ok, Warn, Full }

fun quotaTone(w: UsageWindow): QuotaTone = when {
    w.utilization >= 100.0 -> QuotaTone.Full
    w.exhaustsBeforeReset || w.utilization >= 85.0 -> QuotaTone.Warn
    else -> QuotaTone.Ok
}

/** The two rings' windows. Either may be missing; with neither five hours nor a week, the fullest window is the outer. */
data class QuotaRings(val outer: UsageWindow?, val inner: UsageWindow?)

/**
 * Outer the five-hour limit, inner the week. A model's own week (seven_day_opus …) is a week too, and the fullest week
 * (the least left) is the one that stops work; with groups of models (Antigravity) the fullest group.
 */
fun quotaRings(windows: List<UsageWindow>): QuotaRings {
    val outer = windows.filter { it.key == "five_hour" }.maxByOrNull { it.utilization }
    val inner = windows.filter { it.key.startsWith("seven_day") }.maxByOrNull { it.utilization }
    if (outer == null && inner == null) return QuotaRings(windows.maxByOrNull { it.utilization }, null)
    return QuotaRings(outer, inner)
}

/** What is left of a window, in percent, 0 to 100: its ring's arc and its number. */
fun remainingPct(utilization: Double): Int {
    if (utilization.isNaN()) return 100
    return 100 - Math.round(utilization.coerceIn(0.0, 100.0)).toInt()
}
