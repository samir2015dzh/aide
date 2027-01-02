package io.aide.android.model

import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.ui.t
import java.time.DayOfWeek
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.temporal.TemporalAdjusters

// 稍后再看, as packages/core has it (later.ts, sessions.ts isPutOff and isDue, team.ts putOffSessions): a session the
// owner puts off until a time leaves the lists of what needs them, and comes back by itself. Its machine keeps the time
// and says when it came (Session.later); nothing here counts down.

/** Put off by the owner until a time that has not come: it needs them for nothing until then. */
fun isPutOff(s: Session): Boolean = s.later != null && !s.later.due

/** Put off until a time that has come: it needs the owner until they open it. Not known of one on a lost machine. */
fun isDue(s: Session): Boolean = s.later?.due == true && s.status != SessionStatus.UNKNOWN && s.status != SessionStatus.ARCHIVED

/** The sessions the owner put off, the first to come back first. */
fun putOffSessions(sessions: Collection<Session>): List<Session> =
    sessions.filter { isPutOff(it) && it.status != SessionStatus.ARCHIVED }.sortedBy { instant(it.later?.until.orEmpty()) }

enum class Later { HOUR, EVENING, TOMORROW, MONDAY }

/** The times offered at now, on the owner's own clock: this evening only while it is still to come. */
fun laterChoices(now: Instant, zone: ZoneId = ZoneId.systemDefault()): List<Pair<Later, Instant>> {
    val today = LocalDate.ofInstant(now, zone)
    val on = { day: LocalDate, hour: Int -> day.atTime(hour, 0).atZone(zone).toInstant() }
    return listOfNotNull(
        Later.HOUR to now.plusSeconds(3600),
        (Later.EVENING to on(today, 20)).takeIf { now < it.second },
        Later.TOMORROW to on(today.plusDays(1), 9),
        Later.MONDAY to on(today.with(TemporalAdjusters.next(DayOfWeek.MONDAY)), 9),
    )
}

fun laterChoice(c: Later): String = when (c) {
    Later.HOUR -> t("In 1 hour", "1 小时后")
    Later.EVENING -> t("Tonight at 8", "今晚 8 点")
    Later.TOMORROW -> t("Tomorrow at 9 am", "明天早上 9 点")
    Later.MONDAY -> t("Next Monday at 9 am", "下周一早上 9 点")
}

/** When a session put off comes back: 「20:00」, 「明天 09:00」, else with its date; "" for one not put off. */
fun laterTime(s: Session, now: Instant, zone: ZoneId = ZoneId.systemDefault()): String {
    val at = (if (isPutOff(s)) instantOrNull(s.later?.until.orEmpty()) else null) ?: return ""
    if (LocalDate.ofInstant(at, zone) != LocalDate.ofInstant(now, zone).plusDays(1)) return clockAt(at, now, zone)
    val hm = DateTimeFormatter.ofPattern("HH:mm").withZone(zone).format(at)
    return t("tomorrow $hm", "明天 $hm")
}

fun laterTitle(): String = t("Look later", "稍后再看")

fun laterNow(): String = t("Look now", "现在就看")

fun laterDue(): String = t("It’s time to look", "到点了，该看了")

fun laterBack(s: Session, now: Instant = Instant.now()): String = laterTime(s, now).let { t("Back: $it", "$it 回来") }

fun laterDone(s: Session, now: Instant = Instant.now()): String =
    laterTime(s, now).let { t("“${displayTitle(s)}” put off. Back: $it", "「${displayTitle(s)}」先放一放，$it 回来") }
