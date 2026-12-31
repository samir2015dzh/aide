package io.aide.android.model

import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.ui.t

// Work a session's agent left running in the background between turns (工单 #276), in the desktop's words
// (packages/core background.ts): its chip in the lists, the tip under the session page's header, and in the
// conversation the turn it began by itself when the work ended, or that the work stopped with its process.

/** What a session waits on in the background, as its agent described each; none while a turn runs. */
fun backgroundWaiting(s: Session): List<String> = if (s.status == SessionStatus.RUNNING) emptyList() else s.backgroundTasks

/** The chip in a session's row: 「后台 · 1」. */
fun backgroundChip(n: Int): String = t("Background · $n", "后台 · $n")

private fun joined(tasks: List<String>): String = tasks.joinToString(t(", ", "、"))

/** The tip's first line: what still runs. */
fun backgroundTip(tasks: List<String>): String = t("Still running in the background: ${joined(tasks)}", "后台还在跑：${joined(tasks)}")

/** The tip's second line: what happens then. */
fun backgroundTipNote(): String =
    t("When it's done, the session picks up by itself. Its process is kept meanwhile, for up to 2 hours.", "跑完会话会自己接着做。这段时间进程保留，最长 2 小时。")

/** The line over a turn nobody here asked for: the session began it as the work ended, or DSH ran it (by says so). */
fun wokenTitle(turn: Int, by: String = ""): String =
    if (by.startsWith("DSH Desktop")) t("Went on in DSH Desktop · turn $turn", "在 DSH Desktop 里接着做了 · 第 $turn 轮")
    else t("Background work ended, picked up by itself · turn $turn", "后台任务结束，自动续跑 · 第 $turn 轮")

/** The card's title when the work stopped with its process. */
fun backgroundStoppedTitle(): String = t("Background work stopped with the process; it won't wake the session", "后台任务随进程停止，不会再唤醒会话")

/** The card's second line: what stopped, and why ("idle", "released"; anything else, the process ended). */
fun backgroundStoppedLine(tasks: List<String>, reason: String): String {
    val why = when (reason) {
        "idle" -> t("Idle over 2 hours, the process was let go. Send a message to go on.", "空闲超过 2 小时，进程已收回。要继续就发一条消息。")
        "released" -> t("The process was stopped. Send a message to go on.", "进程已停止。要继续就发一条消息。")
        else -> t("The process exited. Send a message to go on.", "进程已退出。要继续就发一条消息。")
    }
    return "${joined(tasks)} · $why"
}
