package io.aide.android.push

import io.aide.android.api.Machine
import io.aide.android.api.Notice
import io.aide.android.api.Question
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.BridgeView
import io.aide.android.model.World
import io.aide.android.model.bridgeView
import io.aide.android.model.displayTitle
import io.aide.android.model.instant
import io.aide.android.model.instantOrNull
import io.aide.android.model.isDue
import io.aide.android.model.isPutOff
import io.aide.android.ui.t
import java.time.Duration
import java.time.Instant

/**
 * Notices from the core's own connection (docs/android-app.md §4): what
 * changed in the owner's world, as Watch brings it, said as the notices a
 * machine seals for a phone (the kinds in noticeKinds), so they show as
 * before (show, Push.notify). It follows the
 * desktop's rules (packages/core notices.ts):
 *
 * - A session seen for the first time is new when it was created after the
 *   first look and not by the owner (the owner just did); one seen before
 *   tells about a new failure. Finished turns are not asked for.
 * - A question goes to the owner's desktop first (docs/session-states.md
 *   §7, questionDue): the phone tells of it once no desktop said it told the
 *   owner within DESKTOP_GRACE of its asking, or one did but the owner was
 *   away and it is still unanswered ESCALATE_AFTER after; never once the
 *   owner was at a desktop while it waited. From a machine that keeps
 *   nothing seen (an older one), at once, as before.
 *
 * - One the owner put off (稍后再看) is quiet until it is due, which is told
 *   once, also at the first look: the owner set that time.
 *
 * What is no longer pending (an answered question, one due and then opened)
 * is withdrawn.
 */
class LiveNotices {
    private data class Snapshot(val failed: Boolean, val due: Boolean)

    /** What to show, and the threads (notificationId) to take back. */
    data class Changes(val show: List<Notice>, val withdraw: List<String>)

    private var seen = mapOf<String, Snapshot>()
    private var since: Instant? = null
    private var asking = setOf<String>()
    /** Each pending question by its id: when this phone first saw it; and those it told of. */
    private var firstSeen = mapOf<String, Instant>()
    private var rang = setOf<String>()
    /** The quiet turns told of ("<session>@<turn start>"). */
    private var quietTold = setOf<String>()
    /** DSH's plugin out of date, told of: "<machine>:<when its machine found it so>" (工单 #283). */
    private var bridgeTold = setOf<String>()

    fun look(w: World, now: Instant = Instant.now()): Changes {
        val show = mutableListOf<Notice>()
        val withdraw = mutableListOf<String>()
        val status = w.status
        if (!status.initialized || status.removed) return Changes(show, withdraw)

        // Sessions.
        for (s in w.sessions.values) {
            val before = seen[s.sessionId]
            if (isPutOff(s)) continue
            val q = pendingQuestion(s)
            if (isDue(s) && before?.due != true) {
                show += notice(w, s, "later")
                if (q != null) rang = rang + q.questionId
                continue
            }
            if (before == null && since?.let { instant(s.createdAt) >= it } == true && s.createdBy != "owner") {
                show += notice(w, s, "session_started")
            }
            if (q != null && q.questionId !in rang) {
                val due = questionDue(s, q, firstSeen[q.questionId] ?: now)
                if (due != null && !now.isBefore(due)) {
                    show += notice(w, s, "question").copy(question = q)
                    rang = rang + q.questionId
                }
            }
            if (before != null && failed(s) && !before.failed) {
                show += notice(w, s, "failure").copy(failure = s.progress?.lastFailure?.kind.orEmpty(), failureMessage = s.progress?.lastFailure?.message.orEmpty())
            }
            // Handed out and quiet two minutes since its turn started (工单 #70, as the desktop's quietSessions): once a turn.
            quietKey(s, now)?.let { k -> if (k !in quietTold) { show += notice(w, s, "quiet"); quietTold = quietTold + k } }
        }
        // DSH's Aide plugin out of date on a machine (工单 #283, as the desktop's bridgeOutdatedNotices): once for the
        // moment its machine found it so (DSHBridge.outdatedSince); one from before the first look is Needs You's, not news.
        for (m in w.machines) {
            if (!m.online || m.unreachable.isNotEmpty()) continue
            val a = m.status?.agents?.firstOrNull { it.name == "deepseek" } ?: continue
            val b = a.dshBridge ?: continue
            if (a.hidden || !a.available || bridgeView(b) != BridgeView.OUTDATED) continue
            val at = instantOrNull(b.outdatedSince.orEmpty()) ?: continue
            val key = "${m.machineId}:${at.epochSecond}"
            if (key in bridgeTold) continue
            bridgeTold = bridgeTold + key
            if (at.isBefore((since ?: now).minusSeconds(60))) continue
            val line = if (b.version.isNotEmpty() && b.latestVersion.isNotEmpty())
                t("Plugin ${b.version}, latest ${b.latestVersion}: the old one can’t take over DSH’s sessions. Tap to install the new one.", "插件 ${b.version}，最新 ${b.latestVersion}：旧版接管不了 DSH 的会话。点这里去安装新版。")
            else t("The old one can’t take over DSH’s sessions. Tap to install the new one.", "旧版接管不了 DSH 的会话。点这里去安装新版。")
            show += Notice(kind = "bridge_outdated", machine = m.machineName, botKey = "m:${m.machineId}/deepseek", line = line)
        }
        val nowAsking = w.sessions.values.filter { !isPutOff(it) && (pendingQuestion(it) != null || isDue(it)) }.map { it.sessionId }.toSet()
        // A question answered here or elsewhere, or one due opened: its notification goes (a failure since replaced it).
        for (id in asking - nowAsking) if (show.none { it.sessionId == id }) withdraw += id
        asking = nowAsking
        val pending = w.sessions.values.mapNotNull { pendingQuestion(it)?.questionId }.toSet()
        firstSeen = pending.associateWith { firstSeen[it] ?: now }
        rang = rang intersect pending
        seen = w.sessions.mapValues { (_, s) -> Snapshot(failed(s), isDue(s)) }
        if (since == null) since = now

        return Changes(show, withdraw)
    }

    private fun notice(w: World, s: Session, kind: String) = Notice(
        kind = kind, sessionId = s.sessionId, title = displayTitle(s), agent = s.agent, project = s.projectId,
        machine = w.machineName(s.machineId),
        grant = w.clients.firstOrNull { it.clientId == s.createdBy }?.label.orEmpty(),
    )

    companion object {
        /** How long a desktop has to say it told the owner of a question before the phone does. */
        val DESKTOP_GRACE: Duration = Duration.ofSeconds(10)
        /** A question a desktop told of, the owner away, still unanswered this long after it was asked, rings here. */
        val ESCALATE_AFTER: Duration = Duration.ofMinutes(3)

        /**
         * When the phone tells of a question q of s it first saw at firstSeen, or null: never, the owner having been
         * at a desktop while it waited (Session.seen, kept by its machine; docs/session-states.md §7).
         */
        fun questionDue(s: Session, q: Question, firstSeen: Instant): Instant? {
            val seen = s.seen ?: return firstSeen // an older machine: at once, as before
            val asked = instantOrNull(q.askedAt) ?: firstSeen
            return when {
                seen.questionId != q.questionId -> asked + DESKTOP_GRACE
                seen.questionPresent -> null
                else -> asked + ESCALATE_AFTER
            }
        }


        /** How long work handed out may show no sign of life before the owner is told (工单 #70). */
        val QUIET_AFTER: Duration = Duration.ofMinutes(2)

        /** A turn started QUIET_AFTER ago or more with nothing from the agent since: its key; else null. */
        fun quietKey(s: Session, now: Instant): String? {
            if (s.status !in setOf(SessionStatus.RUNNING, SessionStatus.PREPARING, SessionStatus.QUEUED)) return null
            // A turn under way says when it started; one not started yet (queued, preparing) dates from the session.
            val started = instantOrNull(s.progress?.turnStartedAt.orEmpty())
                ?: (if (s.status == SessionStatus.RUNNING) null else instantOrNull(s.createdAt)) ?: return null
            if (Duration.between(started, now) < QUIET_AFTER) return null
            val last = instantOrNull(s.progress?.lastEventAt.orEmpty())
            if (last != null && last.isAfter(started)) return null
            return "${s.sessionId}@${started.toEpochMilli()}"
        }

        /** The question a session waits on (as the desktop's pendingQuestion). */
        fun pendingQuestion(s: Session) = if (s.status == SessionStatus.WAITING_INPUT) s.progress?.pendingQuestion else null

        /** A session that failed (as the desktop's isFailed): crashed, or a turn's failure other than an interruption. */
        fun failed(s: Session): Boolean = s.status == SessionStatus.CRASHED || (
            s.status !in setOf(SessionStatus.WAITING_INPUT, SessionStatus.ARCHIVED, "", "SESSION_STATUS_UNSPECIFIED") &&
                s.progress?.lastFailure != null && s.progress.lastFailure.kind != "FAILURE_KIND_INTERRUPTED"
            )
    }
}
