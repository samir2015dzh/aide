package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextReplacement
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.ExperimentalRoborazziApi
import com.github.takahirom.roborazzi.captureScreenRoboImage
import io.aide.android.api.AgentCapabilities
import io.aide.android.api.AgentStatus
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Project
import io.aide.android.api.RollbackFile
import io.aide.android.api.RollbackPreview
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.Item
import io.aide.android.model.OutboxCodec
import io.aide.android.model.OutboxState
import io.aide.android.model.OutboxStatus
import io.aide.android.model.RollbackAsk
import io.aide.android.model.World
import io.aide.android.model.canRollBack
import io.aide.android.model.rollbackAsks
import io.aide.android.model.visiblePath
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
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
import java.util.Locale
import java.util.concurrent.TimeUnit

/**
 * 工单 #310 on the phone (所有者 2026-12-22): a message of the owner's rolls the session back to before it from its
 * long-press menu, confirmed on what that does to the worktree's files, as on the desktop. Through the app's own session
 * page against a local core that answers with what a real one did (e2e TestAndroidRollback, rollback310-recorded.json),
 * and, for what that run did not meet, with previews made here.
 */
@OptIn(ExperimentalRoborazziApi::class)
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
open class RollbackUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val doc = ConnectClient.json.parseToJsonElement(RollbackUiTest::class.java.getResource("/rollback310-recorded.json")!!.readText()).jsonObject
    private val session = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc["session"]!!)
    private val machine = ConnectClient.json.decodeFromJsonElement(Machine.serializer(), doc["machine"]!!)

    // What the core answers, one after another, the last one from then on; a test puts its own.
    private val previews = ArrayDeque(listOf(ok(doc["preview"]), ok(doc["again"])))
    private val rollbacks = ArrayDeque(listOf(refused(doc["stale"]), ok(doc["rolledBack"])))
    @Volatile private var rolledBack = false
    private val asked = mutableListOf<JsonObject>()
    private val rolls = mutableListOf<JsonObject>()
    private val sent = mutableListOf<JsonObject>()
    private lateinit var model: AppModel

    private fun json(body: String) = MockResponse().setBody(body).setHeader("Content-Type", "application/json")
    private fun ok(e: Any?) = json(e.toString())
    private fun refused(e: Any?) = json(e.toString()).setResponseCode(400)
    private fun ok(p: RollbackPreview) = json(ConnectClient.json.encodeToString(RollbackPreview.serializer(), p))
    private fun <T> ArrayDeque<T>.next(): T = if (size > 1) removeFirst() else first()

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8().let { if (method == "StreamSessionEvents") it.drop(5) else it }
                val req = runCatching { ConnectClient.json.parseToJsonElement(body).jsonObject }.getOrDefault(JsonObject(emptyMap()))
                return synchronized(this@RollbackUiTest) {
                    when (method) {
                        "StreamSessionEvents" -> {
                            val after = req["afterSeq"]?.jsonPrimitive?.long ?: 0
                            val b = okio.Buffer()
                            fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                            (doc[if (rolledBack) "eventsAfter" else "events"] as JsonArray).filter { it.jsonObject["seq"]!!.jsonPrimitive.long > after }.forEach { env(0, it.toString()) }
                            env(2, "{}")
                            MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                        }
                        "PreviewSessionRollback" -> { asked += req; previews.next().clone() }
                        "RollbackSession" -> { rolls += req; rollbacks.next().clone().also { if (it.status.contains("200")) rolledBack = true } }
                        "SendMessage" -> { sent += req; json("{}") }
                        else -> json("{}")
                    }
                }
            }
        }
        server.start()
    }

    @After fun tearDown() = server.shutdown()

    private fun open(s: Session = session, m: Machine = machine) {
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        flow<World>("_world").value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(m),
            projects = listOf(Project(s.machineId, s.projectId, name = s.projectId)),
            sessions = mapOf(s.sessionId to s),
            watched = true,
        )
        flow<Boolean>("_foreground").value = true
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(model, s.sessionId, back = {}) } } }
        await("登录页也改好了。")
    }

    @Suppress("UNCHECKED_CAST")
    private fun <T> flow(name: String) = AppModel::class.java.getDeclaredField(name).apply { isAccessible = true }.get(model) as MutableStateFlow<T>

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true, useUnmergedTree = true).fetchSemanticsNodes().size
    private fun await(text: String) = rule.waitUntilMain(10_000) { count(text) > 0 }
    private fun menuOf(message: String) {
        rule.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick) and hasAnyDescendant(hasText(message, substring = true))).onFirst().performSemanticsAction(SemanticsActions.OnLongClick)
        rule.waitForIdle()
    }
    private fun ask() {
        menuOf("src/登录页.tsx")
        rule.onNodeWithText("回滚到这条消息之前").performClick()
        await("回滚到第 2 轮之前？")
    }
    private fun go() = rule.onAllNodesWithText("回滚").onLast()
    /** The preview shown and read: the button takes a tap. */
    private fun ready() { rule.mainClock.advanceTimeBy(1_000); rule.waitForIdle() }
    private fun boxText() = rule.onAllNodes(hasSetTextAction()).onFirst().fetchSemanticsNode().config[SemanticsProperties.EditableText].text
    private fun preview(new: Int = 1, inTheWay: Int = 0) = RollbackPreview(
        token = "t1", turn = 1, changed = listOf(RollbackFile("方案.md", "ROLLBACK_FILE_CHANGE_REVERTED")), changedCount = 1,
        newFiles = List(new) { RollbackFile("笔记 $it.txt", "ROLLBACK_FILE_CHANGE_DELETED", uncommitted = true, inTheWay = it >= new - inTheWay) }, newCount = new, inTheWayCount = inTheWay,
    )

    /** The screen as it is, its sheet and all, when pictures are recorded (-Proborazzi.test.record); nothing otherwise. */
    private fun shot(name: String) = captureScreenRoboImage("build/outputs/roborazzi/$name.png")

    @Test fun rolledBackOnWhatThePreviewSaid() = flow("light")

    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi") fun rolledBackInTheDark() = flow("dark")

    private fun flow(look: String) {
        open()
        menuOf("src/登录页.tsx")
        shot("android-menu-$look")
        rule.onNodeWithText("回滚到这条消息之前").performClick()
        await("会变的文件（2 个）")
        assertEquals(1, count("会丢弃第 2 轮起其后轮次的对话与改动（第 2–2 轮）"))
        assertEquals(1, count("快照里没有的新文件（1 个）"))
        assertEquals(1, count("会留在工作区里，不动它们。"))
        assertEquals(0, count("改动会丢"))
        rule.onNode(isToggleable()).assertIsOff()
        ready()
        shot("android-preview-$look")
        rule.onNode(isToggleable()).performClick()
        rule.onNode(isToggleable()).assertIsOn()
        assertEquals(1, count("会一起删掉，删了找不回来。"))
        shot("android-delete-new-$look")

        // Changed since: nothing is rolled back; the new preview, its switch off again.
        go().performClick()
        await("刚才看过之后，工作区里的文件又变了")
        await("改动会丢")
        assertEquals(1, count("其中 1 个有没提交过的改动"))
        rule.onNode(isToggleable()).assertIsOff()
        ready()
        shot("android-stale-$look")
        assertFalse(rolledBack)

        go().assertIsEnabled().performClick()
        // The page follows by itself: the sheet gone, the note in the conversation, the message back in the box.
        await("已回滚到第 1 轮：上面第 2–2 轮已丢弃。")
        rule.waitUntilMain(10_000) { count("回滚到第 2 轮之前？") == 0 }
        assertEquals("write 方案.md 二\nwrite src/登录页.tsx two\nsay 登录页也改好了。", boxText())
        rule.waitForIdle()
        shot("android-done-$look")
        // Asked as the core of e2e was: by the message's event, each time with the preview shown.
        assertEquals(listOf(13L, 13L), asked.map { it["messageSeq"]!!.jsonPrimitive.long })
        assertEquals(listOf(doc["preview"], doc["again"]).map { it!!.jsonObject["token"] }, rolls.map { it["previewToken"] })
        assertEquals(listOf("true", null), rolls.map { it["deleteNewFiles"]?.toString() })
        // The turn is gone: that message offers no rollback any more, the first one, the last turn now, does.
        menuOf("src/登录页.tsx")
        assertEquals(0, count("回滚到这条消息之前"))
    }

    @Test fun loadingThenAnErrorIsTriedAgain() {
        previews.clear()
        previews += json("{\"code\":\"unavailable\",\"message\":\"\"}").setResponseCode(503).setHeadersDelay(1_500, TimeUnit.MILLISECONDS)
        previews += ok(preview(new = 0))
        open()
        ask()
        assertEquals(1, count("正在查看工作区里哪些文件会变…"))
        ready()
        go().assertIsNotEnabled()
        shot("android-loading-light")
        await("重试")
        assertEquals(0, rule.onAllNodesWithText("回滚").fetchSemanticsNodes().size)
        shot("android-error-light")
        rule.onNodeWithText("重试").performClick()
        await("会变的文件（1 个）")
        assertEquals(0, rule.onAllNodes(isToggleable()).fetchSemanticsNodes().size)
        ready()
        go().assertIsEnabled()
        assertEquals(0, rolls.size)
    }

    @Test fun aMachineOlderThanPreviewsSaysSoAndRollsBack() {
        previews.clear()
        previews += json("{\"code\":\"unimplemented\",\"message\":\"404 Not Found\"}").setResponseCode(501)
        rollbacks.removeFirst()
        open()
        ask()
        await("Aide 版本较旧，看不到哪些文件会变")
        ready()
        shot("android-old-machine-light")
        go().performClick()
        await("已回滚到第 1 轮")
        assertEquals(null, rolls.single()["previewToken"])
        assertEquals(null, rolls.single()["deleteNewFiles"])
    }

    @Test fun aFileInTheWayHoldsItUntilMovedOrDeletedByChoice() {
        previews.clear()
        previews += ok(preview(new = 1, inTheWay = 1))
        previews += ok(preview(new = 2, inTheWay = 1))
        rollbacks.removeFirst()
        open()
        ask()
        await("有 1 个文件占着要恢复的文件的位置")
        ready()
        go().assertIsNotEnabled()
        assertEquals(1, count("占着位置"))
        assertEquals(0, count("会留在工作区里"))
        shot("android-in-the-way-light")
        rule.onNodeWithText("重新查看").performClick()
        await("快照里没有的新文件（2 个）")
        assertEquals(1, count("没占着位置的会留在工作区里，不动它们。"))
        ready()
        go().assertIsNotEnabled()
        rule.onNode(isToggleable()).performClick()
        go().assertIsEnabled().performClick()
        await("已回滚到第 1 轮")
        assertEquals("true", rolls.single()["deleteNewFiles"].toString())
    }

    @Test fun aSecondTapDoesNothing() {
        rollbacks.clear()
        rollbacks += ok(doc["rolledBack"]).setHeadersDelay(500, TimeUnit.MILLISECONDS)
        open()
        ask()
        await("会变的文件（2 个）")
        // Just shown: a tap meant for what was there before is not taken.
        go().assertIsNotEnabled()
        ready()
        val tap = go().fetchSemanticsNode().config[SemanticsActions.OnClick].action!!
        rule.runOnUiThread { tap(); tap() }
        await("正在回滚…")
        rule.onNodeWithText("取消").assertIsNotEnabled()
        await("已回滚到第 1 轮")
        assertEquals(1, rolls.size)
    }

    @Test fun whatIsBeingWrittenAndWhatWaitsToBeSentStay() {
        rollbacks.removeFirst()
        open()
        val (one, failed) = OutboxCodec.enqueue(OutboxState(), session.sessionId, "没送到的一条")
        flow<OutboxState>("_outbox").value = OutboxCodec.markError(one, failed.id, "未送达", transient = false)
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("写到一半")
        ask()
        await("会变的文件（2 个）")
        ready()
        go().performClick()
        await("已回滚到第 1 轮：")
        rule.waitUntilMain(10_000) { model.prefills.value.isEmpty() }
        assertEquals("写到一半", boxText())
        assertEquals(listOf("没送到的一条" to OutboxStatus.FAILED), model.outbox.value.items.map { it.text to it.status })
        assertEquals(1, count("没送到的一条"))
        assertEquals(0, sent.size)
    }

    @Test fun aLongListIsFoldedAndSaysWhatItLeavesOut() {
        previews.clear()
        previews += ok(preview(new = 0).copy(changed = List(200) { RollbackFile("src/f%03d.ts".format(it), "ROLLBACK_FILE_CHANGE_DELETED") }, changedCount = 230))
        open()
        ask()
        await("会变的文件（230 个）")
        assertEquals(1, count("src/f005.ts"))
        assertEquals(0, count("src/f006.ts"))
        rule.onNodeWithText("展开其余 224 个").performClick()
        rule.waitForIdle()
        assertEquals(1, count("src/f199.ts"))
        assertEquals(1, count("还有 30 个没列出来"))
    }

    @Test fun offeredWhereTheDesktopOffersIt() {
        open(session.copy(status = SessionStatus.RUNNING))
        menuOf("src/登录页.tsx")
        assertEquals(1, count("选择文字"))
        assertEquals(0, count("回滚到这条消息之前"))

        fun can(status: String = SessionStatus.IDLE, workspace: String = "WORKSPACE_WORKTREE", m: Machine? = machine) = canRollBack(session.copy(status = status, workspace = workspace), m)
        assertTrue(can())
        assertTrue(can(SessionStatus.CRASHED))
        assertFalse(can(SessionStatus.ARCHIVED))
        assertFalse(can(SessionStatus.WAITING_INPUT))
        assertFalse(can(workspace = "WORKSPACE_IN_PLACE"))
        fun by(c: AgentCapabilities?) = machine.copy(status = MachineStatus(agents = listOf(AgentStatus(name = session.agent, capabilities = c))))
        assertFalse(can(m = by(AgentCapabilities(fork = true))))
        assertTrue(can(m = by(null))) // a machine from before capabilities
        assertTrue(can(m = null))
    }

    @Test fun theFirstMessageOfEachTurnStillThere() {
        fun user(seq: Int, turn: Int) = Item.User("e$seq", "m$seq", turn = turn)
        val items = listOf(user(1, 1), user(2, 2), user(3, 2), user(4, 3), Item.Rollback("e5", 1, 3), user(6, 2), user(7, 3))
        assertEquals(mapOf("e1" to RollbackAsk(1, 0, 3, "m1"), "e6" to RollbackAsk(6, 1, 3, "m6"), "e7" to RollbackAsk(7, 2, 3, "m7")), rollbackAsks(items, 3))
        // The machine behind the page: the turn it does not count yet has none.
        assertEquals(setOf("e1", "e6"), rollbackAsks(items, 2).keys)
        assertEquals("a\\nb\\u0007 c", visiblePath("a\nb\u0007 c"))
    }
}
