package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.text.TextLayoutResult
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.ConnectClient
import io.aide.android.api.DSHSession
import io.aide.android.api.DSHSessionEntry
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.model.AppModel
import io.aide.android.model.Item
import io.aide.android.model.Transcript
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.DSHSessionPage
import io.aide.android.ui.LocalSessions
import io.aide.android.ui.SessionPage
import io.aide.android.ui.TopBarCollapse
import io.aide.android.ui.statusLine
import java.io.File
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * 工单 #292 条目 3、4 and #295 条目 4 on the session page, as the desktop's compaction292 spec:
 * - a compaction of the agent's context is said where it happened, on what a real core told the phone (e2e
 *   TestCompactionNotice, compaction292-recorded.json): Claude Code's, Codex's (told once though Codex said it twice),
 *   DSH's (found in its log), and the owner's own DSH session's;
 * - a message of the owner's past six lines as drawn (a long line wraps into several) is folded, 展开 / 收起; a short
 *   one is not, nor is the agent's reply;
 * - scrolled down, the bar folds to its NavBar row (the state line under the title and the project strip go); scrolled
 *   up, or at the top, they are back.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class Session292UiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val doc = recorded()
    private var events: List<String> = emptyList()

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.path.orEmpty()
                if (path.endsWith("StreamSessionEvents")) {
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    events.forEach { env(0, it) }
                    env(2, "{}")
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                if (path.endsWith("ReadDSHSession")) {
                    val body = buildJsonObject { put("session", doc["dshNative"]!!); put("events", doc["nativeEvents"]!!) }
                    return MockResponse().setBody(body.toString()).setHeader("Content-Type", "application/json")
                }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
    }

    @After fun tearDown() = server.shutdown()

    private fun session(key: String) = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc[key]!!)
    private fun recordedEvents(key: String) = (doc[key] as JsonArray).map { it.toString() }

    private fun world(vararg sessions: Session) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = sessions.map { it.machineId }.distinct().map { Machine(machineId = it, machineName = "workstation", online = true) },
        projects = sessions.map { Project(it.machineId, it.projectId, name = "aide-docs", path = "/work/demo") }.distinct(),
        sessions = sessions.associateBy { it.sessionId },
        watched = true,
    )

    private fun model(w: World): AppModel {
        val m = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(m, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>).value = w
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_foreground").apply { isAccessible = true }.get(m) as MutableStateFlow<Boolean>).value = true
        return m
    }

    private fun show(content: @Composable () -> Unit) {
        rule.setContent {
            CompositionLocalProvider(LocalSessions provides emptyList()) {
                AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { content() } }
            }
        }
        rule.waitForIdle()
    }

    private fun page(s: Session, eventsOf: List<String>, waitFor: String): World {
        events = eventsOf
        val w = world(s)
        show { SessionPage(model(w), s.sessionId, back = {}) }
        rule.waitUntil(10_000) { rule.onAllNodesWithText(waitFor, substring = true).fetchSemanticsNodes().isNotEmpty() }
        return w
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")

    private val compacted = "上下文已压缩：前面的对话已由 Agent 概括成摘要，之后按摘要接着做"

    @Test fun eachAgentsCompactionIsSaidOnceWhereItHappened() {
        for (key in listOf("claudeEvents", "codexEvents", "dshEvents")) {
            val t = Transcript().also { t -> recordedEvents(key).forEach { t.add(ConnectClient.json.decodeFromString(SessionEvent.serializer(), it)) } }
            val kinds = t.items().filter { it is Item.User || it is Item.Agent || it is Item.Compacted }.map { it::class.simpleName }
            assertEquals(key, 1, kinds.count { it == "Compacted" })
            assertTrue("$key: $kinds", kinds.indexOf("Compacted") > kinds.indexOf("User") && kinds.indexOf("Compacted") < kinds.lastIndexOf("Agent"))
        }
        val s = session("dsh")
        page(s, recordedEvents("dshEvents"), waitFor = "压缩后接着做完了")
        assertEquals(1, count(compacted))
        shot("292-android-compacted")
    }

    @Test fun theOwnersOwnDSHSessionSaysItsCompaction() {
        val native = ConnectClient.json.decodeFromJsonElement(DSHSession.serializer(), doc["dshNative"]!!)
        val m = model(world(session("dsh")))
        show { DSHSessionPage(m, DSHSessionEntry(machineId = session("dsh").machineId, machineName = "workstation", session = native)) {} }
        rule.waitUntil(10_000) { count("整理好了。") > 0 }
        assertEquals(1, count(compacted))
    }

    private fun ev(seq: Int, json: String) = """{"seq":"$seq","turnId":"1",$json}"""

    @Test fun aLongMessageOfTheOwnersFoldsToSixLines() {
        val s = session("claude")
        val steps = (1..12).joinToString("\\n") { "第 $it 步：把这一项做完" }
        val wraps = "这一段没有换行，" + "把每个改动都说清楚，再写一遍它为什么要这样改，".repeat(12) + "完。"
        page(s, listOf(
            ev(1, """"userMessage":{"text":"$steps","from":"owner"}"""),
            ev(2, """"agentMessage":{"text":"${(1..8).joinToString("\\n") { "回复第 $it 段" }}"}"""),
            ev(3, """"userMessage":{"text":"$wraps","from":"owner"}"""),
            ev(4, """"userMessage":{"text":"好","from":"owner"}"""),
        ), waitFor = "第 1 步")
        // The twelve lines and the long line that wraps are drawn in six lines, 展开 under each; 好 is not folded, nor is
        // the reply's eight lines. (The semantics text is the whole message either way: it is the drawn lines that tell.)
        assertEquals(2, count("展开"))
        assertEquals(6, drawn("第 1 步"))
        assertEquals(6, drawn("这一段没有换行"))
        assertEquals(1, drawn("好"))
        assertEquals(8, drawn("回复第 1 段"))
        shot("292-android-folded")
        rule.onAllNodesWithText("展开")[0].performClick()
        rule.waitForIdle()
        assertEquals(12, drawn("第 1 步"))
        assertEquals(6, drawn("这一段没有换行"))
        assertEquals(1, count("收起"))
        rule.onAllNodesWithText("收起")[0].performClick()
        rule.waitForIdle()
        assertEquals(6, drawn("第 1 步"))
        assertEquals(2, count("展开"))
        // The long line that wraps opens too.
        rule.onAllNodesWithText("展开")[1].performClick()
        rule.waitForIdle()
        assertTrue(drawn("这一段没有换行") > 6)
    }

    /** How many lines the one text containing [text] is drawn in. */
    private fun drawn(text: String): Int {
        val node = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().single()
        val out = mutableListOf<TextLayoutResult>()
        node.config[SemanticsActions.GetTextLayoutResult].action!!.invoke(out)
        return out.single().lineCount
    }

    @Test fun scrolledDownTheBarFoldsToItsNavBarRow() {
        val s = session("claude")
        val many = (1..30).flatMap { listOf(ev(it * 2, """"userMessage":{"text":"问题 $it","from":"owner"}"""), ev(it * 2 + 1, """"agentMessage":{"text":"回答 $it：${"说明。".repeat(20)}"}""")) }
        val w = page(s, many, waitFor = "回答 30")
        val state = statusLine(s, w)
        val strip = "aide-docs · /work/demo"
        fun whole() = assertTrue(count(strip) == 1 && count(state) >= 1)
        whole()
        val list = rule.onNode(hasScrollToIndexAction())
        // Opened at the end: up a little first (it stays whole), then down: folded to the NavBar row.
        list.performTouchInput { swipeDown() }
        rule.waitForIdle()
        whole()
        list.performTouchInput { swipeUp() }
        rule.waitForIdle()
        assertEquals(0, count(strip))
        assertEquals(0, count(state))
        assertEquals(1, count(s.title))
        shot("295-android-bar-folded")
        // Up again: whole.
        list.performTouchInput { swipeDown() }
        rule.waitForIdle()
        whole()
        // Folded, then at the top of the conversation: whole.
        list.performTouchInput { swipeUp() }
        rule.waitForIdle()
        assertEquals(0, count(strip))
        list.performScrollToIndex(0)
        rule.waitForIdle()
        whole()
    }

    @Test fun theBarGoesByWhatTheListScrolled() {
        val bar = TopBarCollapse(24f)
        fun scrolled(dy: Float) = bar.onPostScroll(Offset(0f, dy), Offset.Zero, NestedScrollSource.UserInput)
        scrolled(-10f)
        assertFalse("a jitter", bar.collapsed)
        scrolled(-20f)
        assertTrue("on down", bar.collapsed)
        scrolled(10f)
        assertTrue(bar.collapsed)
        scrolled(0f) // nothing scrolled (the end, or too short to scroll): nothing changes
        assertTrue(bar.collapsed)
        scrolled(20f)
        assertFalse("back up", bar.collapsed)
        scrolled(-30f)
        bar.expand()
        assertFalse("at the top", bar.collapsed)
    }

    companion object {
        fun recorded(): JsonObject {
            val text = System.getenv("AIDE_ANDROID_COMPACTION_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
                ?: Session292UiTest::class.java.getResource("/compaction292-recorded.json")!!.readText()
            return ConnectClient.json.parseToJsonElement(text).jsonObject
        }
    }
}
