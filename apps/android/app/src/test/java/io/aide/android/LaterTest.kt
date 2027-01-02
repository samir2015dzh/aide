package io.aide.android

import io.aide.android.api.ConnectClient
import io.aide.android.api.Failure
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.Machine
import io.aide.android.api.Question
import io.aide.android.api.Session
import io.aide.android.api.SessionLater
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionSeen
import io.aide.android.api.SessionStatus
import io.aide.android.api.SetSessionLaterRequest
import io.aide.android.model.BotMood
import io.aide.android.model.Bot
import io.aide.android.model.BotState
import io.aide.android.model.ConnState
import io.aide.android.model.Later
import io.aide.android.model.Usable
import io.aide.android.model.World
import io.aide.android.model.botMood
import io.aide.android.model.doneUnseen
import io.aide.android.model.finished
import io.aide.android.model.instant
import io.aide.android.model.interruptions
import io.aide.android.model.isDue
import io.aide.android.model.isPutOff
import io.aide.android.model.laterChoices
import io.aide.android.model.laterDone
import io.aide.android.model.laterTime
import io.aide.android.model.needsYou
import io.aide.android.model.nextPending
import io.aide.android.model.openedNews
import io.aide.android.model.pendingQueue
import io.aide.android.model.putOffSessions
import io.aide.android.model.readable
import io.aide.android.push.LiveNotices
import io.aide.android.push.NoticeTarget
import io.aide.android.push.show
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File
import java.time.Instant
import java.time.LocalDateTime
import java.time.ZoneId
import java.util.Locale

/** 稍后再看: the same cases as packages/core later.test.ts, and what the phone read of a real machine's (e2e TestPutOffSession). */
class LaterTest {
    private val zone = ZoneId.of("Asia/Shanghai")
    /** A Monday. */
    private val now = LocalDateTime.of(2026, 10, 19, 15, 42).atZone(zone).toInstant()
    private fun at(seconds: Long) = now.plusSeconds(seconds)
    private fun on(year: Int, month: Int, day: Int, hour: Int) = LocalDateTime.of(year, month, day, hour, 0).atZone(zone).toInstant()
    private lateinit var locale: Locale

    @Before fun chinese() {
        locale = Locale.getDefault()
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
    }

    @After fun restore() = Locale.setDefault(locale)

    private fun session(id: String, status: String, progress: SessionProgress = SessionProgress()) = Session(
        sessionId = id, machineId = "m1", projectId = "p1", agent = "claude", title = id, createdBy = "owner", status = status,
        createdAt = at(-900).toString(), updatedAt = at(-60).toString(), progress = progress,
    )
    /** s put off until a time from now, or due once it came. */
    private fun off(s: Session, due: Boolean = false, seconds: Long = 3600) = s.copy(later = SessionLater(at(seconds).toString(), due))
    private fun asking(id: String) = session(id, SessionStatus.WAITING_INPUT, SessionProgress(pendingQuestion = Question(questionId = "q-$id")))
    private fun failed(id: String) = session(id, SessionStatus.IDLE, SessionProgress(lastFailure = Failure(kind = "FAILURE_KIND_QUOTA")))
    private fun done(id: String, turns: Int = 1) = session(id, SessionStatus.IDLE, SessionProgress(turnCount = turns)).copy(seen = SessionSeen(turns = 0))
    private fun ids(list: List<Session>) = list.map { it.sessionId }
    private fun world(vararg sessions: Session) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, ownerId = "o"),
        machines = listOf(Machine(machineId = "m1", machineName = "desk-1", online = true)), sessions = sessions.associateBy { it.sessionId }, watched = true,
    )

    @Test fun putOffItNeedsTheOwnerForNothingAndIsInNoListOfTheirsButItsOwn() {
        val all = listOf(off(asking("asks")), off(failed("failed"), seconds = 60), off(done("done"), seconds = 7200))
        for (s in all) assertEquals(s.sessionId, listOf(true, false, false, false, false, false), listOf(isPutOff(s), isDue(s), needsYou(s), doneUnseen(s), readable(s), finished(s, emptySet())))
        val w = world(*all.toTypedArray())
        assertEquals(listOf(emptyList<Session>(), emptyList(), emptyList()), listOf(w.asking, w.buckets.needsYou, w.buckets.unseen))
        assertEquals(listOf(emptyList<Any>(), emptyList(), null), listOf(pendingQueue(all), interruptions(all), nextPending(all, null)))
        assertEquals(listOf("failed", "asks", "done"), ids(putOffSessions(all + done("other") + off(session("gone", SessionStatus.ARCHIVED)))))
        val bot = Bot("m:m1/claude", false, "Claude Code", "claude", "m1", null, BotState(ConnState.OK, "已登录", "已登录", Usable.YES), "", 0, 0)
        assertEquals(listOf(BotMood("idle"), BotMood("blocked")), listOf(off(asking("asks")), asking("asks")).map { botMood(bot, listOf(it), now) })
        // At work, it still is.
        val runs = off(session("runs", SessionStatus.RUNNING))
        assertEquals(listOf("runs"), ids(world(runs).buckets.inProgress))
    }

    @Test fun dueItNeedsTheOwnerUntilTheyOpenItWhateverItWasAt() {
        val all = listOf(off(asking("asks"), true), off(failed("failed"), true), off(done("done"), true), off(session("runs", SessionStatus.RUNNING), true))
        for (s in all) assertEquals(s.sessionId, listOf(false, true, true, false, false), listOf(isPutOff(s), isDue(s), needsYou(s), readable(s), finished(s, emptySet())))
        val w = world(*all.toTypedArray())
        // Each in 需要你处理 once, and nowhere else: a failed one is not 未完成's then.
        assertEquals(setOf("asks", "done", "failed", "runs"), ids(w.asking).toSet())
        assertEquals(4, w.asking.size)
        assertEquals("asks", pendingQueue(all).first().sessionId)
        assertEquals(setOf("asks", "done", "failed", "runs"), ids(pendingQueue(all)).toSet())
        assertEquals(listOf(emptyList<Any>(), emptyList()), listOf(interruptions(all), putOffSessions(all)))
        assertEquals(listOf(emptyList<Session>(), emptyList(), emptyList()), w.buckets.let { listOf(it.unseen, it.inProgress, it.recent) })
    }

    @Test fun itsPageTellsItsMachineOnceOpenedWhenDueAlsoWithNothingElseNewAndNotOfOneOnALostMachine() {
        val s = done("s").copy(seen = SessionSeen(turns = 1))
        assertEquals(listOf("", "", "1//due"), listOf(openedNews(s), openedNews(off(s)), openedNews(off(s, true))))
        val lost = off(s, true).copy(status = SessionStatus.UNKNOWN)
        assertEquals(listOf(false, false, ""), listOf(isDue(lost), needsYou(lost), openedNews(lost)))
    }

    @Test fun aTurnFinishingFailingAskingOrGoingQuietWhilePutOffTellsNothingItsTimeDoesOnce() {
        val live = LiveNotices()
        fun told(t: Instant, vararg s: Session) = live.look(world(*s), t).show.map { it.kind }
        val runs = off(session("s", SessionStatus.RUNNING, SessionProgress(turnStartedAt = at(-600).toString())))
        assertEquals(emptyList<String>(), told(now, runs))
        assertEquals(emptyList<String>(), told(at(10), off(done("s"))))
        assertEquals(emptyList<String>(), told(at(20), off(failed("s"))))
        assertEquals(emptyList<String>(), told(at(30), off(asking("s"))))
        val due = live.look(world(off(done("s", 2), true).copy(title = "改登录页")), at(3600))
        val n = show(due.show.single())
        assertEquals(listOf("稍后再看", "改登录页", "s", NoticeTarget(session = "s")), listOf(n.title, n.body, n.thread, n.target))
        assertEquals(emptyList<String>(), told(at(3610), off(done("s", 2), true)))
        // Opened: its notice goes.
        assertEquals(listOf("s"), live.look(world(done("s", 2)), at(3620)).withdraw)
        // Due before this app started: told at the first look too; nothing of a question put off. Due with a question, only that it is due.
        assertEquals(listOf("later", "later"), LiveNotices().look(world(off(done("d"), true), off(asking("q")), off(asking("dq"), true)), now).show.map { it.kind })
    }

    @Test fun aQuestionToldOfBeforeIsNotToldAgainOnceTakenBack() {
        val live = LiveNotices()
        fun look(t: Instant, s: Session) = live.look(world(s), t).let { c -> c.show.map { it.kind } to c.withdraw }
        assertEquals(listOf("question") to emptyList<String>(), look(now, asking("s")))
        // Put off: its notice goes with it.
        assertEquals(emptyList<String>() to listOf("s"), look(at(5), off(asking("s"))))
        assertEquals(emptyList<String>() to emptyList<String>(), look(at(10), asking("s")))
    }

    @Test fun inAnHourThisEveningWhileItIsToComeTomorrowMorningNextMonday() {
        assertEquals(
            listOf(Later.HOUR to at(3600), Later.EVENING to on(2026, 10, 19, 20), Later.TOMORROW to on(2026, 10, 20, 9), Later.MONDAY to on(2026, 10, 26, 9)),
            laterChoices(now, zone),
        )
        val evening = laterChoices(on(2026, 10, 31, 20), zone) // a Saturday at eight, the last of its month
        assertEquals(listOf(Later.HOUR to on(2026, 10, 31, 21), Later.TOMORROW to on(2026, 11, 1, 9), Later.MONDAY to on(2026, 11, 2, 9)), evening)
    }

    @Test fun whenItComesBackSaidShort() {
        fun back(t: Instant) = laterTime(off(done("s"), seconds = t.epochSecond - now.epochSecond), now, zone)
        assertEquals(listOf("16:42", "明天 09:00", "10月26日 09:00"), listOf(back(at(3600)), back(on(2026, 10, 20, 9)), back(on(2026, 10, 26, 9))))
        assertEquals(listOf("", ""), listOf(laterTime(off(done("s"), true), now, zone), laterTime(done("s"), now, zone)))
    }

    // What the phone read as the owner put a session off, its time came and the desktop opened it (TestPutOffSession; a
    // fresh record from AIDE_ANDROID_LATER_RECORD when set), and what the app asks with, as the core took it.
    @Test fun aRealMachinesSessionGoesOffComesDueAndIsOver() {
        val text = System.getenv("AIDE_ANDROID_LATER_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() } ?: javaClass.getResource("/later-recorded.json")!!.readText()
        val doc = ConnectClient.json.parseToJsonElement(text).jsonObject
        val read = listOf("off", "due", "over", "back").associateWith { ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc[it]!!) }
        val (off, due, over) = listOf(read["off"]!!, read["due"]!!, read["over"]!!)
        assertEquals(listOf(true, false, false, false), read.values.map(::isPutOff))
        assertEquals(listOf(false, true, false, false), read.values.map(::isDue))
        assertEquals(1, setOf(off.sessionId, due.sessionId, over.sessionId).size)
        val asOf = instant(off.later!!.until).minusSeconds(3600)
        assertTrue(laterDone(off, asOf).let { it.startsWith("「晚上再看的发布」先放一放，") && it.endsWith(" 回来") })
        assertTrue(openedNews(due).endsWith("/due"))
        // Opened on the desktop: seen on every device, nothing more to tell.
        assertEquals("", openedNews(over))
        val live = LiveNotices()
        fun look(s: Session) = live.look(World().apply(io.aide.android.api.WatchResponse(
            reset = true, status = GetStatusResponse(initialized = true, relayConnected = true, ownerId = "o"),
            machines = listOf(Machine(machineId = s.machineId, machineName = "desk-1", online = true)), sessions = listOf(s),
        )), asOf).let { c -> c.show.map { it.kind } to c.withdraw }
        assertEquals(listOf(emptyList<String>() to emptyList<String>(), listOf("later") to emptyList(), emptyList<String>() to listOf(off.sessionId)), listOf(look(off), look(due), look(over)))

        val (back, soon) = doc["asks"]!!.jsonArray.map { it.jsonObject }
        fun asked(r: SetSessionLaterRequest) = ConnectClient.json.encodeToJsonElement(SetSessionLaterRequest.serializer(), r)
        assertEquals(back, asked(SetSessionLaterRequest(read["back"]!!.sessionId)))
        val until = instant(ConnectClient.json.decodeFromJsonElement(SetSessionLaterRequest.serializer(), soon).until!!)
        assertEquals(soon, asked(SetSessionLaterRequest(off.sessionId, until.toString())) as JsonObject)
    }
}
