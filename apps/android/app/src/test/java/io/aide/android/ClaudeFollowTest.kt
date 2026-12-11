package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.ClaudeSession
import io.aide.android.api.ClaudeSessionEntry
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ClaudeSessionPage
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.followEvery
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * 工单 #251: the page of one of the Claude desktop app's sessions, over a machine that pages its transcript as
 * ReadClaudeSession does (after_seq / before_seq / limit, has_more_*): a long session opens on its last page, is
 * followed while open by what came after the last event shown only, opened again reads what came since only, and
 * reads its last page whole again when the transcript can't be followed on. What each read sent and got is counted.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class ClaudeFollowTest {
    // The page's coroutines (and the recomposer) run on the test's thread only, as on the phone's main thread: by
    // default they go on on whichever thread resumed them (OkHttp's, Dispatchers.IO's), racing the test's clock.
    @OptIn(ExperimentalTestApi::class)
    @get:Rule val rule = createComposeRule(StandardTestDispatcher())
    private val server = MockWebServer()
    private lateinit var model: AppModel

    /** One read: the cursor it gave, the bytes of its request and its answer, the events it got. */
    data class Read(val afterSeq: Long, val beforeSeq: Long, val sent: Long, val got: Long, val events: Int)
    private val reads = mutableListOf<Read>()

    /** The transcript as the machine reads it: events by seq (line × 1000 + its place in the line), oldest first. */
    private var transcript = mutableListOf<Pair<Long, JsonObject>>()
    private var lines = 0L
    /** The machine answers its last page whatever the cursor (one that read it whole). */
    @Volatile private var whole = false

    private val meta = """{"sessionId":"local_c-long","title":"重构同步层","cwd":"/repo/aide","repo":"aide","createdAt":"2026-12-01T08:00:00Z","lastActivityAt":"2026-12-07T09:30:00Z","model":"claude-sonnet-5-5","status":"completed","cliSessionId":"c-long","projectId":"aide"}"""

    /** One turn of Claude Code's as it writes it: the owner's ask, a tool call, its result, the reply; four lines. */
    private fun turn(n: Int, word: String = "答复") {
        fun line(vararg evs: JsonObject) {
            lines++
            evs.forEachIndexed { i, e -> transcript += lines * 1000 + i to e }
        }
        line(buildJsonObject { put("ts", "2026-12-07T09:00:00Z"); put("userMessage", buildJsonObject { put("text", "第 $n 步：把同步层里 ${n} 号模块的重试逻辑抽出来，顺便补上测试。") }) })
        line(buildJsonObject { put("toolCall", buildJsonObject { put("callId", "toolu_$n"); put("name", "Bash"); put("title", "go test ./internal/sync/..."); put("summary", """{"command":"go test ./internal/sync/... -run TestRetry$n","description":"跑同步层测试"}""") }) })
        line(buildJsonObject { put("toolResult", buildJsonObject { put("callId", "toolu_$n"); put("summary", (1..30).joinToString("\n") { "=== RUN   TestRetry$n/case_$it\n--- PASS: TestRetry$n/case_$it (0.00s)" }) }) })
        line(buildJsonObject { put("agentMessage", buildJsonObject { put("text", "$word#$n：已把重试逻辑抽成 retry.go 里的 Backoff，调用方改为传入策略；补了 30 个用例，全部通过。" + "下一步看是否需要把超时也收进同一个策略里。".repeat(4)) }) })
    }

    private fun page(after: Long, before: Long, limit: Int): Triple<List<Pair<Long, JsonObject>>, Boolean, Boolean> {
        val evs = transcript
        fun from(seq: Long) = evs.indexOfFirst { it.first > seq }.let { if (it < 0) evs.size else it }
        if (after > 0) {
            val i = from(after)
            val j = minOf(i + limit, evs.size)
            return Triple(evs.subList(i, j), i > 0, j < evs.size)
        }
        val j = if (before > 0) from(before - 1) else evs.size
        val i = maxOf(j - limit, 0)
        return Triple(evs.subList(i, j), i > 0, j < evs.size)
    }

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        for (n in 1..150) turn(n)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val sent = request.bodySize
                if (method != "ReadClaudeSession") return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
                val req = Json.parseToJsonElement(request.body.readUtf8()).jsonObject
                fun long(k: String) = req[k]?.jsonPrimitive?.content?.toLong() ?: 0
                val after = long("afterSeq")
                val before = long("beforeSeq")
                val limit = long("limit").toInt().takeIf { it > 0 } ?: 50
                val body = synchronized(this@ClaudeFollowTest) {
                    val (evs, moreBefore, moreAfter) = if (whole) page(0, 0, limit) else page(after, before, limit)
                    val events = evs.joinToString(",") { (seq, e) -> JsonObject(mapOf("seq" to JsonPrimitive(seq.toString())) + e).toString() }
                    // As Connect's JSON gives it: what is false is left out.
                    val out = "{\"session\":$meta,\"events\":[$events]" + (if (moreBefore) ",\"hasMoreBefore\":true" else "") + (if (moreAfter) ",\"hasMoreAfter\":true" else "") + "}"
                    reads += Read(after, before, sent, out.toByteArray().size.toLong(), evs.size)
                    out
                }
                return MockResponse().setBody(body).setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>).value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.20", account = "owner"),
            machines = listOf(Machine("m1", "workstation", online = true)),
            watched = true,
        )
    }

    @After fun tearDown() = server.shutdown()

    private val entry = ClaudeSessionEntry(machineId = "m1", machineName = "workstation", session = ClaudeSession(sessionId = "local_c-long", title = "重构同步层", cwd = "/repo/aide", status = "completed"))
    private var open by mutableStateOf(true)

    private fun show() {
        rule.setContent {
            CompositionLocalProvider(LocalSessions provides emptyList()) {
                AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { if (open) ClaudeSessionPage(model, entry) {} } }
            }
        }
    }

    private fun readsSoFar() = synchronized(this) { reads.toList() }
    /**
     * Until [done], for the machine's answers and what the page does with them, the clock moved only by the frames the
     * page asks for: rule.waitUntil moves it a frame each try (faster than real time), which can bring a read on early.
     */
    private fun await(millis: Long = 10_000, done: () -> Boolean): Boolean {
        val end = System.nanoTime() + millis * 1_000_000
        while (true) {
            rule.mainClock.advanceTimeBy(0) // what an answer resumed, run now
            rule.waitForIdle()
            if (done()) return true
            if (System.nanoTime() > end) return false
            Thread.sleep(10)
        }
    }
    private fun awaitReads(n: Int) = check(await { readsSoFar().size >= n }) { "${readsSoFar().size} reads, not $n" }
    private fun shown(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun awaitShown(text: String) = check(await { shown(text) > 0 }) { "\"$text\" not shown" }
    private fun lastSeq() = synchronized(this) { transcript.last().first }
    /**
     * The page stays open one more round of reading on. It waits followEvery from when it took in the last answer,
     * which may be after the clock moved (the answer was still on its way): then on, a second at a time, until this
     * round's read goes out.
     */
    private fun stay(reads: Int) {
        val was = readsSoFar().size
        rule.mainClock.advanceTimeBy(followEvery)
        val end = System.nanoTime() + 10_000_000_000
        while (!await(100) { readsSoFar().size > was }) {
            check(System.nanoTime() < end) { "no read in 10 s" }
            rule.mainClock.advanceTimeBy(1_000)
        }
        awaitReads(reads)
        rule.waitForIdle()
    }
    private fun bytes(r: List<Read>) = "${r.size} 次请求，发 ${r.sumOf { it.sent }} B，收 ${r.sumOf { it.got }} B，${r.sumOf { it.events }} 个事件"

    @Test fun longSessionOpensOnItsLastPageThenReadsWhatCameOnly() {
        show()
        awaitReads(1)
        awaitShown("答复#150")
        val opened = readsSoFar()
        // Opened: its last page, no cursor (a page of 200 of its 600 events).
        assertEquals(Read(0, 0, opened[0].sent, opened[0].got, 200), opened[0])
        val shownLast = lastSeq()

        // While open, nothing new: after the last event shown, nothing comes.
        stay(2)
        assertEquals(shownLast, readsSoFar()[1].afterSeq)
        assertEquals(0, readsSoFar()[1].events)

        // Claude Code goes on: that turn only, shown at the end, once.
        synchronized(this) { turn(151) }
        stay(3)
        assertEquals(shownLast, readsSoFar()[2].afterSeq)
        assertEquals(4, readsSoFar()[2].events)
        awaitShown("答复#151")
        assertEquals(1, shown("答复#151"))
        stay(4)
        stay(5)
        assertEquals(listOf(lastSeq(), lastSeq()), readsSoFar().drop(3).map { it.afterSeq })
        val stayed = readsSoFar().drop(1) // a minute: four reads on

        // Back, and opened again: from the last event shown (still there as shown), what came since only.
        open = false
        rule.waitForIdle()
        synchronized(this) { turn(152) }
        val before = readsSoFar().size
        open = true
        rule.waitForIdle()
        awaitReads(before + 1)
        awaitShown("答复#152")
        val reopened = readsSoFar().drop(before)
        assertEquals(1, reopened.size)
        assertEquals(lastSeq() - 4000 - 1, reopened[0].afterSeq) // from turn 151's reply, itself
        assertEquals(5, reopened[0].events)
        assertEquals(1, shown("答复#151"))
        println("工单 #251 改后 · 打开（首次）：${bytes(opened)}")
        println("工单 #251 改后 · 停留 1 分钟（其间新增一轮 4 个事件）：${bytes(stayed)}；其中无新增的一轮 ${bytes(stayed.take(1))}，有新增的一轮 ${bytes(stayed.drop(1).take(1))}")
        println("工单 #251 改后 · 返回再打开（其间新增一轮）：${bytes(reopened)}")
    }

    @Test fun whatCantBeFollowedOnIsReadWholeAgain() {
        show()
        awaitReads(1)
        awaitShown("答复#150")

        // The machine answers it whole, whatever the cursor: its last page is read again, each event shown once.
        whole = true
        synchronized(this) { turn(151) }
        stay(3)
        whole = false
        val r = readsSoFar()
        assertEquals(lastSeq() - 4000, r[1].afterSeq)
        assertEquals(Read(0, 0, r[2].sent, r[2].got, 200), r[2])
        awaitShown("答复#151")
        assertEquals(1, shown("答复#151"))

        // More than a page came: its last page.
        synchronized(this) { for (n in 152..210) turn(n) }
        stay(5)
        assertEquals(true, readsSoFar()[3].afterSeq > 0)
        assertEquals(Read(0, 0, readsSoFar()[4].sent, readsSoFar()[4].got, 200), readsSoFar()[4])
        awaitShown("答复#210")

        // The transcript emptied (nothing at or before the cursor any more): read whole, then what is written anew.
        synchronized(this) {
            transcript = mutableListOf()
            lines = 0
        }
        stay(7)
        assertEquals(Read(0, 0, readsSoFar()[6].sent, readsSoFar()[6].got, 0), readsSoFar()[6])
        awaitShown("还没有内容")
        synchronized(this) { for (n in 1..3) turn(n, "重写后") }
        stay(8)
        awaitShown("重写后#3")
        assertEquals(0, shown("答复#210"))

        // Replaced by a shorter one while the page was closed (its seq went back): opened again, the last event shown
        // is not there, so it is read whole, and only the new one shows.
        open = false
        rule.waitForIdle()
        synchronized(this) {
            transcript = mutableListOf()
            lines = 0
            for (n in 1..2) turn(n, "再写")
        }
        open = true
        rule.waitForIdle()
        awaitReads(10)
        awaitShown("再写#2")
        assertEquals(12000L - 1, readsSoFar()[8].afterSeq)
        assertEquals(Read(0, 0, readsSoFar()[9].sent, readsSoFar()[9].got, 8), readsSoFar()[9])
        assertEquals(0, shown("重写后#3"))
    }
}
