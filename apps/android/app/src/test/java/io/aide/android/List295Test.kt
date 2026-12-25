package io.aide.android

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.ConnectClient
import io.aide.android.api.Failure
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Question
import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionSeen
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.finishedOf
import io.aide.android.model.nextPending
import io.aide.android.model.pendingQueue
import io.aide.android.ui.AideTheme
import io.aide.android.ui.MachineProjects
import io.aide.android.ui.PageFeedback
import io.aide.android.ui.SessionPage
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
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import java.time.Instant
import java.util.Locale
import java.util.concurrent.TimeUnit

/**
 * 工单 #292 条目 2、5 and #295 条目 1、3 on Android, through the app's own pages against a local core that keeps what it
 * is told: a row says its machine (already so with several machines, before this batch); the long press pins and
 * unpins beside archiving, pinned ones in a section above the others (the phone's own read of a pinned session,
 * recorded by the Go e2e TestPinnedSession295, drawn the same); a project's sheet archives that project's finished
 * sessions and nothing else; a session page's 下一个待处理 goes through what asks, then what failed, never a result not
 * opened, in the page's place.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class List295Test {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableListOf<Pair<String, String>>()
    /** What a SetSessionPinned's answer does, by its place among them (工单 #316): late, or refused. */
    private var pinAnswer: (Int, MockResponse) -> MockResponse = { _, r -> r }
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    private val now = Instant.now()
    private fun ago(min: Long) = now.minusSeconds(min * 60).toString()
    private fun s(id: String, status: String, title: String, min: Long, p: SessionProgress = SessionProgress(turnCount = 1), seen: Int = 1, machine: String = "m1", project: String = "web") =
        Session(sessionId = id, machineId = machine, projectId = project, agent = "claude", status = status, createdBy = "owner", title = title,
            createdAt = ago(min + 30), updatedAt = ago(min), progress = p, seen = SessionSeen(turns = seen))

    private val asking = s("ask", SessionStatus.WAITING_INPUT, "等你选方案", 5, SessionProgress(turnCount = 1, pendingQuestion = Question(questionId = "q")))
    private val askingOld = s("ask-old", SessionStatus.WAITING_INPUT, "等你确认", 50, SessionProgress(turnCount = 1, pendingQuestion = Question(questionId = "q2")))
    private val failed = s("fail", SessionStatus.IDLE, "探针失败", 3, SessionProgress(turnCount = 1, lastFailure = Failure(kind = "FAILURE_KIND_AGENT_CRASHED", message = "boom")))
    private val crashed = s("crash", SessionStatus.CRASHED, "崩溃了", 30)
    private val unseen = s("new", SessionStatus.IDLE, "新结果", 1, seen = 0)
    private val done = s("done", SessionStatus.IDLE, "写完了", 20)
    private val running = s("run", SessionStatus.RUNNING, "跑着", 2, SessionProgress(turnCount = 0, currentTool = "Bash", lastEventAt = ago(0)))
    private val other = s("api-done", SessionStatus.IDLE, "接口改好", 25, project = "api")
    private val elsewhere = s("lab-done", SessionStatus.IDLE, "另一台上做完", 26, machine = "m2")
    private val all = listOf(asking, askingOld, failed, crashed, unseen, done, running, other, elsewhere)

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = runCatching { Json.parseToJsonElement(request.body.readUtf8()).jsonObject }.getOrNull()
                val id = body?.get("sessionId")?.jsonPrimitive?.content.orEmpty()
                synchronized(asked) { asked += method to body.toString() }
                val was = model.world.value.sessions[id] ?: return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
                val out = when (method) {
                    "SetSessionPinned" -> was.copy(pinned = body?.get("pinned")?.jsonPrimitive?.content == "true")
                    "ArchiveSession" -> was.copy(status = SessionStatus.ARCHIVED)
                    else -> null
                }
                val json = out?.let { "{\"session\":${Json.encodeToString(Session.serializer(), it)}}" } ?: "{}"
                val answer = MockResponse().setBody(json).setHeader("Content-Type", "application/json")
                return if (method == "SetSessionPinned") pinAnswer(calls(method).size, answer) else answer
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = worldOf(all)
    }

    @After fun tearDown() = server.shutdown()

    private fun worldOf(sessions: List<Session>) = World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "desk-1", online = true), Machine(machineId = "m2", machineName = "lab-2", online = true)),
        projects = listOf(Project("m1", "web", name = "web"), Project("m1", "api", name = "api"), Project("m2", "web", name = "web")),
        sessions = sessions.associateBy { it.sessionId },
        watched = true,
    )

    private fun show(content: @Composable () -> Unit) {
        rule.setContent {
            AideTheme {
                Scaffold(Modifier.fillMaxSize(), snackbarHost = { PageFeedback(model) }, containerColor = MaterialTheme.colorScheme.background) { pad ->
                    Box(Modifier.padding(pad)) { content() }
                }
            }
        }
        rule.waitForIdle()
    }

    /** The home list is lazy: what is below the screen is not drawn until scrolled to. */
    private fun scrollTo(text: String) {
        val lists = rule.onAllNodes(hasScrollToNodeAction())
        for (i in 0 until lists.fetchSemanticsNodes().size) if (runCatching { lists[i].performScrollToNode(hasText(text)) }.isSuccess) break
        rule.waitForIdle()
    }

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun calls(method: String) = synchronized(asked) { asked.filter { it.first == method }.map { it.second } }
    private fun ids(list: List<Session>) = list.map { it.sessionId }

    /** The queue as packages/core's (team.test.ts' cases): those asking, then those that failed, each the latest first; nothing else. */
    @Test fun theQueueIsWhatAsksThenWhatFailedNeverANewResult() {
        assertEquals(listOf("ask", "ask-old", "fail", "crash"), ids(pendingQueue(all)))
        assertEquals("ask-old", nextPending(all, "ask")?.sessionId)
        assertEquals("ask", nextPending(all, "crash")?.sessionId)
        assertEquals("ask", nextPending(all, "new")?.sessionId)
        assertNull(nextPending(listOf(asking, unseen, done), "ask"))
        // A result not opened yet is finished too, as 归档全部已完成 takes it (bulk.ts finished / Bulk.kt finished).
        assertEquals(listOf("new", "done"), ids(finishedOf(all, "m1", "web", emptySet())))
        assertEquals(listOf("api-done"), ids(finishedOf(all, "m1", "api", emptySet())))
    }

    /** 工单 #292 条目 2: with several machines a row says its own (as it did before this batch). */
    @Test fun aRowSaysItsMachine() {
        world.value = worldOf(listOf(asking, done, elsewhere))
        show { SessionsTab(model) {} }
        scrollTo("等你选方案")
        rule.onNode(hasText("等你选方案") and hasText("desk-1")).assertExists()
        scrollTo("另一台上做完")
        rule.onNode(hasText("另一台上做完") and hasText("lab-2")).assertExists()
    }

    /** 工单 #295 条目 1: the long press pins beside archiving, at once, kept by the machine; pinned ones first; unpinned, back. */
    @Test fun theLongPressPinsAndPinnedOnesComeFirst() {
        world.value = worldOf(listOf(asking, done, elsewhere))
        show { SessionsTab(model) {} }
        assertEquals(0, count("已置顶"))
        scrollTo("写完了")
        rule.onNodeWithText("写完了").performTouchInput { longClick() }
        rule.waitForIdle()
        assertTrue(count("归档") > 0)
        rule.onNodeWithText("置顶").performClick()
        rule.waitForIdle()
        scrollTo("已置顶")
        assertEquals(1, count("已置顶"))
        rule.waitUntilMain(5_000) { calls("SetSessionPinned").isNotEmpty() }
        val sent = calls("SetSessionPinned").single()
        assertTrue(sent, "\"sessionId\":\"done\"" in sent && "\"pinned\":true" in sent)
        assertTrue(model.world.value.sessions["done"]!!.pinned)
        // Above 需要你处理: the pinned section is the first.
        val top = { title: String -> rule.onNodeWithText(title).fetchSemanticsNode().boundsInRoot.top }
        assertTrue(top("已置顶") < top("写完了") && top("写完了") < top("等你选方案"))
        // Unpinned from the same press.
        rule.onNodeWithText("写完了").performTouchInput { longClick() }
        rule.waitForIdle()
        rule.onNodeWithText("取消置顶").performClick()
        rule.waitUntilMain(5_000) { calls("SetSessionPinned").size == 2 && count("已置顶") == 0 }
        assertTrue("\"pinned\"" !in calls("SetSessionPinned")[1])
    }

    /** 工单 #316: unpinned before the pin was answered, it stays unpinned when that late answer comes. */
    @Test fun aLateAnswerToThePinDoesNotUndoTheUnpin() {
        world.value = worldOf(listOf(asking, done, elsewhere))
        pinAnswer = { n, r -> if (n == 1) r.setHeadersDelay(500, TimeUnit.MILLISECONDS) else r }
        show { SessionsTab(model) {} }
        val session = { model.world.value.sessions["done"]!! }
        model.togglePinned(session())
        assertTrue(session().pinned)
        model.togglePinned(session())
        assertTrue(!session().pinned)
        rule.waitUntilMain(5_000) { calls("SetSessionPinned").size == 2 }
        val until = System.currentTimeMillis() + 1_000
        rule.waitUntilMain(5_000) { System.currentTimeMillis() > until }
        assertTrue("\"pinned\":true" in calls("SetSessionPinned")[0] && "\"pinned\"" !in calls("SetSessionPinned")[1])
        assertTrue(!session().pinned)
    }

    /** 工单 #316: neither taken by the machine, the session is as the machine has it, not as the first press left it. */
    @Test fun pinsTheMachineRefusedLeaveTheSessionAsItWas() {
        world.value = worldOf(listOf(asking, done, elsewhere))
        pinAnswer = { _, _ -> MockResponse().setResponseCode(503).setBody("{\"code\":\"unavailable\",\"message\":\"away\"}").setHeader("Content-Type", "application/json") }
        show { SessionsTab(model) {} }
        val session = { model.world.value.sessions["done"]!! }
        model.togglePinned(session())
        model.togglePinned(session())
        model.togglePinned(session())
        assertTrue(session().pinned)
        rule.waitUntilMain(5_000) { calls("SetSessionPinned").size == 3 && !session().pinned }
    }

    /** The phone's own read of a pinned and an unpinned session (TestPinnedSession295's record): the pinned one first. */
    @Test fun theRecordedPinIsDrawnFirst() {
        val text = System.getenv("AIDE_ANDROID_PINNED_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
            ?: List295Test::class.java.getResource("/pinned295-recorded.json")!!.readText()
        val doc = ConnectClient.json.parseToJsonElement(text).jsonObject
        val pinned = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc["pinned"]!!)
        val unpinned = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc["unpinned"]!!)
        assertTrue(pinned.pinned && !unpinned.pinned)
        world.value = worldOf(listOf(pinned, unpinned)).copy(machines = listOf(Machine(machineId = pinned.machineId, machineName = "desk-1", online = true)))
        show { SessionsTab(model) {} }
        assertEquals(1, count("已置顶"))
        val top = { title: String -> rule.onNodeWithText(title).fetchSemanticsNode().boundsInRoot.top }
        assertTrue(top("已置顶") < top(pinned.title) && top(pinned.title) < top(unpinned.title))
    }

    /** 工单 #292 条目 5: a project's sheet archives what finished of that project on that machine, nothing else. */
    @Test fun aProjectsSheetArchivesItsFinishedOnes() {
        val m = model.world.value.machines.first()
        show { Column { MachineProjects(model, m, model.world.value.projects.filter { it.machineId == "m1" }) } }
        rule.onNodeWithText("web").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("归档该项目全部已完成（2）").performClick()
        // Moved at once (as 归档全部已完成), then each archived by its machine.
        assertTrue(listOf("done", "new").all { model.world.value.sessions[it]!!.status == SessionStatus.ARCHIVED })
        rule.waitUntilMain(5_000) { rule.waitForIdle(); calls("ArchiveSession").size == 2 }
        val sent = calls("ArchiveSession")
        assertEquals(2, sent.size)
        assertTrue(sent.toString(), sent.any { "\"sessionId\":\"done\"" in it } && sent.any { "\"sessionId\":\"new\"" in it })
        // The other project's, the other machine's, and what asks, failed or runs are as they were.
        for (id in listOf("api-done", "lab-done", "ask", "fail", "crash", "run")) assertEquals(id, all.first { it.sessionId == id }.status, model.world.value.sessions[id]!!.status)
    }

    /** 工单 #295 条目 3: the page's 下一个待处理 goes in the page's place, through the queue, round to the first. */
    @Test fun nextPendingGoesThroughTheQueueInThePagesPlace() {
        var opened by mutableStateOf("ask")
        show { SessionPage(model, opened, back = {}, open = { opened = it }) }
        val seen = mutableListOf<String>()
        repeat(4) {
            rule.onNodeWithContentDescription("下一个待处理", substring = true).performClick()
            rule.waitForIdle()
            seen += opened
        }
        assertEquals(listOf("ask-old", "fail", "crash", "ask"), seen)
        // From a new result, not in the queue: the first; it never goes to one.
        opened = "new"
        rule.waitForIdle()
        rule.onNodeWithContentDescription("下一个待处理：等你选方案").assertExists()
        // Nothing else waiting: no button.
        world.value = worldOf(listOf(asking, unseen, done))
        opened = "ask"
        rule.waitForIdle()
        assertEquals(0, rule.onAllNodesWithContentDescription("下一个待处理", substring = true).fetchSemanticsNodes().size)
    }
}
