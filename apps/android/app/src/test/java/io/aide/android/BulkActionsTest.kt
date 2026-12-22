package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.Failure
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Question
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionSeen
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.finished
import io.aide.android.model.readable
import io.aide.android.ui.AideTheme
import io.aide.android.ui.PageFeedback
import io.aide.android.ui.SessionsTab
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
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
import java.time.Instant
import java.util.Locale

/**
 * 工单 #242: on Home, 全部标为已读 clears every finished-unseen result in one tap — the count goes to nothing at once —
 * and 归档全部已完成 takes what finished to the archive (found again at the list's end, undone by the line); neither
 * touches a turn at work, a question waiting or a failure. Through the app's own Home tab against a local core that
 * keeps what it is told.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class BulkActionsTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableListOf<Triple<String, String, String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    private val now = Instant.now()
    private fun ago(min: Long) = now.minusSeconds(min * 60).toString()
    private fun s(id: String, status: String, title: String, min: Long, p: SessionProgress = SessionProgress(turnCount = 1), seen: Int = 0) =
        Session(sessionId = id, machineId = "m1", projectId = "aide", agent = "antigravity", status = status, createdBy = "c_muse", title = title,
            createdAt = ago(min + 30), updatedAt = ago(min), progress = p, seen = SessionSeen(turns = seen))

    // Twelve polished results not opened yet, as the owner had them, and one opened.
    private val unseen = (1..12).map { s("u$it", SessionStatus.IDLE, "润色稿 $it", 10L + it) }
    private val opened = s("d1", SessionStatus.IDLE, "取文件", 40, seen = 1)
    private val running = s("r1", SessionStatus.RUNNING, "跑 E2E", 1, SessionProgress(turnCount = 0, currentTool = "Bash", lastEventAt = ago(0)))
    private val asking = s("q1", SessionStatus.WAITING_INPUT, "等你选方案", 2, SessionProgress(turnCount = 1, pendingQuestion = Question(questionId = "q")))
    private val failed = s("f1", SessionStatus.IDLE, "探针失败", 3, SessionProgress(turnCount = 1, lastFailure = Failure(kind = "FAILURE_KIND_AGENT_CRASHED", message = "boom")))
    private val all = unseen + listOf(opened, running, asking, failed)

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = runCatching { Json.parseToJsonElement(request.body.readUtf8()).jsonObject }.getOrNull()
                val id = body?.get("sessionId")?.jsonPrimitive?.content.orEmpty()
                val read = body?.get("read")?.jsonPrimitive?.content.orEmpty()
                synchronized(asked) { asked += Triple(method, id, read) }
                val was = all.firstOrNull { it.sessionId == id } ?: return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
                val out = when (method) {
                    "MarkSessionSeen" -> was.copy(seen = SessionSeen(turns = was.progress?.turnCount ?: 0))
                    "ArchiveSession" -> was.copy(status = SessionStatus.ARCHIVED)
                    "UnarchiveSession" -> was
                    else -> null
                }
                val json = out?.let { "{\"session\":${Json.encodeToString(Session.serializer(), it)}}" } ?: "{}"
                return MockResponse().setBody(json).setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, version = "0.2.26", account = "owner"),
            machines = listOf(Machine(machineId = "m1", machineName = "devbox", online = true, status = MachineStatus(platform = "windows/amd64"))),
            projects = listOf(Project("m1", "aide", name = "Aide")),
            sessions = all.associateBy { it.sessionId },
            watched = true,
        )
        rule.setContent {
            AideTheme {
                Scaffold(Modifier.fillMaxSize(), snackbarHost = { PageFeedback(model) }, containerColor = MaterialTheme.colorScheme.background) { pad ->
                    androidx.compose.foundation.layout.Box(Modifier.padding(pad)) { SessionsTab(model) {} }
                }
            }
        }
        rule.waitForIdle()
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun calls(method: String) = synchronized(asked) { asked.filter { it.first == method } }

    @Test fun onlyWhatFinishedIsTaken() {
        assertEquals(unseen.map { it.sessionId }, all.filter(::readable).map { it.sessionId })
        assertEquals(unseen.map { it.sessionId } + "d1", all.filter { finished(it, world.value.unfinishedIds) }.map { it.sessionId })
        // Stopped by hand: 未完成's until the owner puts it away there (所有者 2026-12-22), then finished as any other.
        val stopped = s("x1", SessionStatus.IDLE, "停下的", 5, SessionProgress(turnCount = 1, lastFailure = Failure(kind = "FAILURE_KIND_INTERRUPTED")))
        for (away in listOf(false, true)) {
            val w = world.value.copy(sessions = mapOf("x1" to stopped.copy(interruptionDismissed = away)))
            assertEquals(away, finished(w.sessions["x1"]!!, w.unfinishedIds))
        }
    }

    /** 需要你处理 counts what it lists (所有者 2026-12-22): the one asking, not the one that failed, which 未完成 lists and counts. */
    @Test fun aFailureIsCountedUnderUnfinishedAlone() {
        assertEquals(listOf("q1"), world.value.asking.map { it.sessionId })
        assertEquals(setOf("f1"), world.value.unfinishedIds)
    }

    @Test fun markAllReadClearsTheCountAtOnceAndTouchesNothingElse() {
        // One tap from the opening screen: the button is under the overview, its count the results not opened.
        rule.onNodeWithText("全部标为已读（12）").performClick()
        // At once, before the machine answers: no result unread is left on the screen.
        rule.waitUntil(2_000) { count("有新结果未看") == 0 }
        assertEquals(0, count("全部标为已读（12）"))
        rule.waitUntil(5_000) { count("已将 12 个完成未看的会话标为已读") > 0 }
        assertEquals(12, calls("MarkSessionSeen").size)
        val marked = calls("MarkSessionSeen")
        assertEquals(unseen.map { it.sessionId }.toSet(), marked.map { it.second }.toSet())
        assertTrue("marked read, not opened", marked.all { it.third == "true" })
        // What needs the owner and what works are as they were.
        assertTrue(count("等你选方案") > 0 && count("跑 E2E") > 0 && count("探针失败") > 0)
    }

    @Test fun archiveAllFinishedLeavesOnlyWorkAndWhatWaitsAndComesBack() {
        rule.onNodeWithText("归档全部已完成（13）").performClick()
        rule.waitUntil(2_000) { count("润色稿 1") == 0 && count("取文件") == 0 }
        // The line says it once every request is answered (waiting on the screen also runs the main looper).
        rule.waitUntil(5_000) { count("已归档 13 个已完成的会话；首页底部「已归档」可找回") > 0 }
        assertEquals(13, calls("ArchiveSession").size)
        assertEquals((unseen + opened).map { it.sessionId }.toSet(), calls("ArchiveSession").map { it.second }.toSet())
        assertTrue(count("等你选方案") > 0 && count("跑 E2E") > 0 && count("探针失败") > 0)

        // Found again at the list's end, and brought back one by one with a long press.
        world.value = world.value.copy(sessions = all.associateBy { it.sessionId } + (unseen + opened).associate { it.sessionId to it.copy(status = SessionStatus.ARCHIVED) })
        rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText("已归档（13）"))
        rule.onNodeWithText("已归档（13）").performClick()
        rule.onAllNodes(hasScrollAction()).onFirst().performScrollToNode(hasText("取文件"))
        rule.onNodeWithText("取文件").performTouchInput { longClick() }
        rule.onNodeWithText("取消归档").performClick()
        rule.waitUntil(5_000) { rule.waitForIdle(); calls("UnarchiveSession").map { it.second } == listOf("d1") }
    }

    @Test fun theArchiveIsUndoneByTheLine() {
        rule.onNodeWithText("归档全部已完成（13）").performClick()
        rule.waitUntil(5_000) { count("撤销") > 0 }
        rule.onNodeWithText("撤销").performClick()
        rule.waitUntil(5_000) { rule.waitForIdle(); calls("UnarchiveSession").size == 13 }
    }
}
