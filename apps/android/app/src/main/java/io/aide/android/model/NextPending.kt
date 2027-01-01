package io.aide.android.model

import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.push.LiveNotices

// 「下一个待处理」 (工单 #295 条目 3), as packages/core team.ts pendingQueue and nextPending: the sessions 需要你处理
// lists, those asking first, then those whose turn failed, then those put off and due, each the latest first. Never a finished result not opened
// yet (done_unseen: the owner's ruling, 2026-12-17), one at work, done or archived. It only goes there: nothing is marked.

/** What waits on the owner, in turn. */
fun pendingQueue(sessions: Collection<Session>): List<Session> {
    val visible = sessions.filter { it.status != SessionStatus.ARCHIVED }
    val waiting = visible.filter { it.status == SessionStatus.WAITING_INPUT && !isPutOff(it) }.sortedByDescending { instant(it.updatedAt) }
    val failed = visible.filter { LiveNotices.failed(it) && it.later == null && !it.interruptionDismissed }.sortedByDescending { instant(it.updatedAt) }
    val due = visible.filter { isDue(it) && it.status != SessionStatus.WAITING_INPUT }.sortedByDescending { instant(it.updatedAt) }
    return waiting + failed + due
}

/** The session to go to from current: the one after it, round to the first; the first when current is not in it; null when nothing else waits. */
fun nextPending(sessions: Collection<Session>, current: String?): Session? {
    val queue = pendingQueue(sessions)
    val i = queue.indexOfFirst { it.sessionId == current }
    if (i < 0) return queue.firstOrNull()
    return if (queue.size > 1) queue[(i + 1) % queue.size] else null
}

/** Where answering current's question goes on to: the next other session asking, or null. Not one that failed: it asks nothing. */
fun nextAsking(sessions: Collection<Session>, current: String): Session? =
    pendingQueue(sessions).firstOrNull { it.sessionId != current && LiveNotices.pendingQuestion(it) != null }
