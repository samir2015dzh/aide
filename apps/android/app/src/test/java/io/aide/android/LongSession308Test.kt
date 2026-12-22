package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.AgentMessage
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionStatus
import io.aide.android.api.ToolCall
import io.aide.android.api.ToolResult
import io.aide.android.api.TurnCompleted
import io.aide.android.api.TurnStarted
import io.aide.android.api.UserMessage
import io.aide.android.model.AppModel
import io.aide.android.model.EventSegment
import io.aide.android.model.Item
import io.aide.android.model.OutboxCodec
import io.aide.android.model.OutboxStatus
import io.aide.android.model.SessionFeed
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.KeepPlaceAsEarlierCome
import io.aide.android.ui.SessionPage
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * 工单 #308: a session of well over a thousand events, over a machine that pages and streams its events as aided does
 * (before_seq / after_seq / limit, has_more_before): it opens on its last segment, the earlier ones come in as the
 * owner scrolls up, what is read staying where it is; a stream that breaks goes on after the last event it gave.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
open class LongSession308Test {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel

    /** The session's events as the machine keeps them, and how the app asked for them: "last", "before N", "after N". */
    private val log = mutableListOf<SessionEvent>()
    private val asked = mutableListOf<String>()
    /** Holds the pages before a seq until the test lets them go; refuses them. */
    @Volatile private var gate: CountDownLatch? = null
    @Volatile private var refuse = false
    /** Holds the last page until the test lets it go. */
    @Volatile private var tailGate: CountDownLatch? = null
    /** How many events a stream gives before the network goes; 0: all there are, then it ends as the machine does. */
    @Volatile private var perStream = 0

    private fun add(turn: Int, make: (Long) -> SessionEvent) = synchronized(log) { log += make(log.size + 1L).copy(turnId = "$turn", ts = "2026-12-20T08:00:00Z") }

    /** One turn: its start, the owner's ask, eight steps of a few words and a command each, its end: 27 events. */
    private fun turn(n: Int) {
        add(n) { SessionEvent(seq = it, turnStarted = TurnStarted(turn = n)) }
        add(n) { SessionEvent(seq = it, userMessage = UserMessage("第 $n 轮：把第 $n 个模块的重试逻辑抽出来", from = "owner")) }
        for (i in 1..8) {
            add(n) { SessionEvent(seq = it, agentMessage = AgentMessage("答复 $n-$i：这一步看过了，接着跑测试。")) }
            add(n) { SessionEvent(seq = it, toolCall = ToolCall(callId = "c$n-$i", kind = "shell", name = "Bash", summary = "go test ./part$i", title = "go test ./part$i")) }
            add(n) { SessionEvent(seq = it, toolResult = ToolResult(callId = "c$n-$i", summary = "ok")) }
        }
        add(n) { SessionEvent(seq = it, turnCompleted = TurnCompleted(turn = n)) }
    }

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.path.orEmpty()
                val body = request.body.readByteArray()
                fun field(json: String, name: String) = ConnectClient.json.parseToJsonElement(json).jsonObject[name]?.jsonPrimitive?.long ?: 0L
                if (path.endsWith("ListSessionEvents")) {
                    val before = field(body.decodeToString(), "beforeSeq")
                    val limit = field(body.decodeToString(), "limit").toInt()
                    synchronized(asked) { asked += if (before == 0L) "last" else "before $before" }
                    (if (before > 0) gate else tailGate)?.await(20, TimeUnit.SECONDS)
                    if (refuse) return MockResponse().setResponseCode(503).setBody("""{"code":"unavailable","message":"no answer"}""")
                    val upTo = synchronized(log) { log.filter { before == 0L || it.seq < before } }
                    val page = upTo.takeLast(limit)
                    val events = page.joinToString(",") { ConnectClient.json.encodeToString(SessionEvent.serializer(), it) }
                    return MockResponse().setBody("""{"events":[$events],"hasMoreBefore":${upTo.size > page.size}}""").setHeader("Content-Type", "application/json")
                }
                if (path.endsWith("StreamSessionEvents")) {
                    val after = field(body.drop(5).toByteArray().decodeToString(), "afterSeq")
                    synchronized(asked) { asked += "after $after" }
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    val rest = synchronized(log) { log.filter { it.seq > after } }
                    val some = if (perStream > 0) rest.take(perStream) else rest
                    some.forEach { env(0, ConnectClient.json.encodeToString(SessionEvent.serializer(), it)) }
                    // Cut: no end of the stream comes, the connection just closes.
                    if (some.size == rest.size) env(2, "{}")
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        set("_foreground", true)
        set("_canPoll", true)
    }

    @After fun tearDown() {
        gate?.countDown()
        tailGate?.countDown()
        server.shutdown()
    }

    @Suppress("UNCHECKED_CAST")
    private fun <T> set(flow: String, value: T) {
        (AppModel::class.java.getDeclaredField(flow).apply { isAccessible = true }.get(model) as MutableStateFlow<T>).value = value
    }

    private fun session() = Session(sessionId = "s1", machineId = "m1", projectId = "p1", agent = "claude", title = "重构同步层", createdBy = "owner",
        status = SessionStatus.IDLE, progress = SessionProgress(lastEventSeq = log.size.toLong()))

    private fun world() = set("_world", World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "vps-1", online = true)),
        sessions = mapOf("s1" to session()), watched = true,
    ))

    private fun show(content: @Composable () -> Unit) {
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { content() } } }
        rule.waitForIdle()
    }

    private fun asks() = synchronized(asked) { asked.toList() }
    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun awaitShown(text: String) = rule.waitUntil(15_000) { count(text) > 0 }
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    private fun scrollUp() = rule.onNode(hasScrollToIndexAction()).performTouchInput { swipeDown(startY = height * 0.3f, endY = height * 0.7f, durationMillis = 300) }

    /** The session's feed alone, as its page runs it. */
    private fun feed(): SessionFeed {
        val feed = SessionFeed(model, "s1")
        show { LaunchedEffect(feed) { feed.start(this) } }
        return feed
    }

    @Test fun opensOnItsLastSegmentAndReadsBackAsItIsScrolled() {
        for (n in 1..50) turn(n)
        assertTrue(log.size > 1300)
        world()
        show { SessionPage(model, "s1", back = {}) }
        awaitShown("答复 50-8")
        shot("308-android-open")
        // The last segment, then what comes after it: not the 1350 events.
        assertEquals(listOf("last", "after 1350"), asks().take(2))

        // Up, by hand, to where the earlier part is asked for; it does not come yet.
        gate = CountDownLatch(1)
        rule.waitUntil(20_000) { scrollUp(); rule.waitForIdle(); asks().any { it.startsWith("before") } }
        assertEquals("before 1151", asks().first { it.startsWith("before") })
        for (i in 1..12) scrollUp()
        rule.waitForIdle()
        awaitShown("正在读取更早的对话…")
        shot("308-android-loading")
        // The row being read, and where it is.
        val reading = (43..50).flatMap { n -> (1..8).map { "答复 $n-$it：" } }.first { count(it) > 0 }
        val was = rule.onNodeWithText(reading, substring = true).getUnclippedBoundsInRoot().top
        gate!!.countDown()
        rule.waitUntil(15_000) { rule.waitForIdle(); count("正在读取更早的对话…") == 0 }
        val now = rule.onNodeWithText(reading, substring = true).getUnclippedBoundsInRoot().top
        assertEquals("the row being read moved", was.value, now.value, 1f)
        gate = null

        // It can't be read: said there, and read again on a tap.
        refuse = true
        rule.waitUntil(30_000) { scrollUp(); rule.waitForIdle(); count("没读到更早的对话") > 0 }
        shot("308-android-failed")
        refuse = false
        val before = asks().size
        rule.onNodeWithText("没读到更早的对话").performClick()
        rule.waitUntil(15_000) { rule.waitForIdle(); asks().size > before }

        // On up to the conversation's start.
        rule.waitUntil(60_000) { scrollUp(); rule.waitForIdle(); count("第 1 轮：") > 0 }
        for (i in 1..3) scrollUp()
        rule.waitForIdle()
        shot("308-android-start")
        val pages = asks().filter { it.startsWith("before") }
        assertEquals("a part read twice but for the one refused", pages.toSet().size + 1, pages.size)
    }

    @Test fun aBrokenStreamGoesOnAfterTheLastEventItGave() {
        for (n in 1..50) turn(n)
        world()
        val feed = feed()
        rule.waitUntil(15_000) { feed.lastSeq == 1350L }
        // The agent writes on while the network keeps going: forty events a connection.
        perStream = 40
        for (n in 51..60) turn(n)
        rule.waitUntil(60_000) { rule.mainClock.advanceTimeBy(500); rule.waitForIdle(); feed.lastSeq == log.size.toLong() }
        val streams = asks().filter { it.startsWith("after") }.map { it.removePrefix("after ").toLong() }
        assertTrue("streams: $streams", streams.toSet().containsAll((1350L..1620L step 40).toSet()))
        assertEquals(streams.sorted(), streams)

        // And back to the start: each row once, in order.
        feed.reach(1)
        rule.waitUntil(15_000) { rule.waitForIdle(); feed.from.value == 0L }
        val keys = feed.stored.value.map { it.key.removePrefix("e").toInt() }
        assertEquals(keys.toSet().size, keys.size)
        assertEquals(keys.sorted(), keys)
        assertEquals(60 * (1 + 2 * 8), keys.size) // of each turn, the ask, and each step's words and command
        assertEquals((1..60).toList(), feed.stored.value.filterIsInstance<Item.User>().map { it.turn })
    }

    @Test fun aShortSessionIsReadWholeAsBefore() {
        for (n in 1..5) turn(n)
        world()
        val feed = feed()
        rule.waitUntil(15_000) { feed.lastSeq == 135L }
        assertEquals("after 0", asks().first())
        assertTrue(asks().none { it == "last" || it.startsWith("before") })
        assertEquals(0L, feed.from.value)
        assertEquals(5 * 17, feed.stored.value.size)
    }

    @Test fun openedAgainItReadsWhatCameSinceOnly() {
        for (n in 1..50) turn(n)
        world()
        val first = feed()
        rule.waitUntil(15_000) { first.lastSeq == 1350L }
        val file = java.io.File(model.sessionEventsDir, SessionFeed.cacheName("s1"))
        rule.waitUntil(15_000) { rule.mainClock.advanceTimeBy(500); rule.waitForIdle(); file.exists() }
        turn(51)
        world()
        synchronized(asked) { asked.clear() }
        val again = SessionFeed(model, "s1")
        kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.Main).let { scope -> rule.runOnUiThread { again.start(scope) } }
        rule.waitUntil(15_000) { rule.waitForIdle(); again.lastSeq == 1377L }
        assertTrue("asked: ${asks()}", "after 1350" in asks())
        assertTrue("asked: ${asks()}", "after 0" !in asks() && "last" !in asks())
        assertTrue(again.from.value > 0)
    }

    @Test fun whatWasBeforeAnOldCopyDoesNotJoinTheLastSegment() {
        for (n in 1..20) turn(n)
        world()
        val first = feed()
        rule.waitUntil(15_000) { first.lastSeq == 540L }
        val file = java.io.File(model.sessionEventsDir, SessionFeed.cacheName("s1"))
        rule.waitUntil(15_000) { rule.mainClock.advanceTimeBy(500); rule.waitForIdle(); file.exists() }
        for (n in 21..50) turn(n)
        world()
        synchronized(asked) { asked.clear() }
        gate = CountDownLatch(1)
        tailGate = CountDownLatch(1)
        val again = SessionFeed(model, "s1")
        kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.Main).let { scope -> rule.runOnUiThread { again.start(scope) } }
        rule.waitUntil(15_000) { rule.waitForIdle(); again.from.value > 0 }
        // Scrolled up in the old copy; the last segment comes, then what was before the old copy.
        rule.runOnUiThread { again.loadEarlier() }
        rule.waitUntil(15_000) { rule.waitForIdle(); asks().any { it.startsWith("before") } && "last" in asks() }
        tailGate!!.countDown()
        rule.waitUntil(15_000) { rule.waitForIdle(); again.lastSeq == 1350L }
        gate!!.countDown()
        rule.waitUntil(15_000) { rule.waitForIdle(); again.earlier.value == SessionFeed.Earlier.Idle }
        rule.runOnUiThread { again.reach(1) }
        rule.waitUntil(15_000) { rule.waitForIdle(); again.from.value == 0L }
        assertEquals((1..50).toList(), again.stored.value.filterIsInstance<Item.User>().map { it.turn })
        assertEquals(50 * 17, again.stored.value.size)
    }

    @Test fun aSentMessageFarBackIsFoundNotCalledUndelivered() {
        for (n in 1..20) turn(n)
        // Sent from this phone at 540, which the machine recorded right after; 30 turns went by before the page opens again.
        val item = model.enqueueMessage("s1", "顺便把文档也改了", afterSeq = log.size.toLong())
        add(20) { SessionEvent(seq = it, userMessage = UserMessage("顺便把文档也改了", from = "owner", clientMessageIds = listOf(item.id))) }
        for (n in 21..50) turn(n)
        world()
        set("_outbox", OutboxCodec.markSent(model.outbox.value, item.id, now = "2026-12-20T08:00:00Z"))
        val seen = mutableSetOf<OutboxStatus>()
        gate = CountDownLatch(1)
        show { SessionPage(model, "s1", back = {}) }
        awaitShown("答复 50-8")
        for (i in 1..8) {
            rule.mainClock.advanceTimeBy(1_000)
            rule.waitForIdle()
            OutboxCodec.forSession(model.outbox.value, "s1").forEach { seen += it.status }
        }
        gate!!.countDown()
        rule.waitUntil(15_000) { rule.waitForIdle(); OutboxCodec.forSession(model.outbox.value, "s1").isEmpty() }
        assertEquals(setOf(OutboxStatus.SENT), seen) // never 未送达 while it was not looked for yet
    }

    @Test fun aListKeepsItsPlaceHoweverManyRowsComeInAbove() {
        val rows = mutableStateOf((401..500).map { Item.Agent("e$it", "Row $it") })
        lateinit var list: LazyListState
        show {
            list = androidx.compose.foundation.lazy.rememberLazyListState(3)
            KeepPlaceAsEarlierCome(list, rows.value)
            LazyColumn(Modifier.fillMaxSize(), state = list) { items(rows.value, key = { it.key }) { Text(it.text, Modifier.fillMaxWidth().height(60.dp)) } }
        }
        for (from in listOf(361, 161, 1)) { // 40 rows, 200, 160
            val was = rule.onNodeWithText("Row 405").getUnclippedBoundsInRoot().top
            rows.value = (from..500).map { Item.Agent("e$it", "Row $it") }
            rule.waitForIdle()
            assertEquals(was, rule.onNodeWithText("Row 405").getUnclippedBoundsInRoot().top)
        }
    }

    @Test fun segmentsJoinWithNothingMissingOrTwice() {
        fun run(a: Int, b: Int) = (a..b).map { SessionEvent(seq = it.toLong(), toolCall = ToolCall(callId = "c$it")) }
        fun seqs(s: EventSegment) = s.events.map { it.seq.toInt() }
        assertTrue(EventSegment.readsTail(0, 5000))
        assertTrue(EventSegment.readsTail(0, 0))
        assertEquals(false, EventSegment.readsTail(0, 200))
        assertEquals(false, EventSegment.readsTail(1000, 1200))
        assertTrue(EventSegment.readsTail(1000, 1201))
        assertEquals((701..1100).toList(), seqs(EventSegment(run(701, 950)).withTail(run(900, 1100), true)))
        assertEquals((301..500).toList(), seqs(EventSegment(run(1, 100), true).withTail(run(301, 500), true)))
        assertEquals((1..500).toList(), seqs(EventSegment(run(201, 500)).withEarlier(run(1, 210), false)))
        assertEquals((7..9).toList(), seqs(EventSegment(run(1, 3) + run(7, 9), true).unbroken()))
        // Shown from a turn or a message, never from inside a run of tools; nothing but tools, as they are.
        assertEquals(8L, EventSegment(run(5, 7) + SessionEvent(seq = 8, agentMessage = AgentMessage("好"))).shownFrom())
        assertEquals(5L, EventSegment(run(5, 7)).shownFrom())
        assertEquals(0L, EventSegment(run(5, 7), whole = true).shownFrom())
    }
}
