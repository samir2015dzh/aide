package io.aide.android

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertHasNoClickAction
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.ContinueSessionOnProgress
import io.aide.android.api.ContinueTarget
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.SessionMove
import io.aide.android.model.World
import io.aide.android.model.cancellable
import io.aide.android.model.stageText
import io.aide.android.model.stepped
import io.aide.android.model.whyNot
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ContinueSheet
import io.aide.android.ui.ContinueStrip
import io.aide.android.ui.continuable
import kotlinx.coroutines.test.StandardTestDispatcher
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Locale

/**
 * 工单 #250 on the phone, as the desktop's continueon spec: the session page's "在…上继续" lists the owner's other
 * machines, one that can't take it greyed with why; one chosen, the move goes through its stages to the session made
 * there, and the page says where it went on and opens it. A move that failed says so in place, to try again.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class ContinueOnTest {
    // The sheet's coroutines (and the recomposer) run on the test's thread only, as on the phone's main thread: by
    // default they go on on whichever thread resumed them, where the recomposer can take the targets' answer in before
    // the sheet's own composition is known to it, and the sheet stays "looking at your machines" for good.
    @OptIn(ExperimentalTestApi::class)
    @get:Rule val rule = createComposeRule(StandardTestDispatcher())
    private val server = MockWebServer()
    private val asked = mutableListOf<String>()
    private var moveAnswer: List<Pair<Int, String>> = emptyList()
    private lateinit var model: AppModel

    private val s = Session(sessionId = "s_mac_1", machineId = "m_mac", projectId = "demo", agent = "gemini", status = SessionStatus.IDLE, title = "迁移我", createdBy = "owner")
    private val world = World(machines = listOf(Machine("m_mac", "owner-mac", online = true), Machine("m_lab", "lab-mac", online = true), Machine("m_work", "work-mac", online = true)))

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                synchronized(asked) { asked += method + " " + request.body.readUtf8() }
                if (method == "ContinueSessionOn") {
                    val b = okio.Buffer()
                    moveAnswer.forEach { (flags, json) -> val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                val out = if (method == "ListContinueTargets") {
                    """{"targets":[{"machineId":"m_lab","machineName":"lab-mac","reason":"no project of the same repository","code":"continue_no_project"},""" +
                        """{"machineId":"m_work","machineName":"work-mac","available":true}]}"""
                } else "{}"
                return MockResponse().setBody(out).setHeader("Content-Type", "application/json")
            }
        }
        server.start(java.net.InetAddress.getByName("127.0.0.1"), 0)
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun sent() = synchronized(asked) { asked.toList() }

    @Test fun theMachinesListedThenItMovesAndThePagePointsThere() {
        moveAnswer = listOf(
            0 to """{"stage":"preparing"}""",
            0 to """{"stage":"sending","sent":"0","total":"4096"}""",
            0 to """{"stage":"sending","sent":"4096","total":"4096"}""",
            0 to """{"stage":"restoring","sent":"4096","total":"4096"}""",
            0 to """{"stage":"finishing","session":{"sessionId":"s_work_2","machineId":"m_work"}}""",
            0 to """{"stage":"done","session":{"sessionId":"s_work_2","machineId":"m_work","continuedFromSessionId":"s_mac_1","continuedFromMachineId":"m_mac"}}""",
            2 to "{}",
        )
        var sheet = true
        var opened = ""
        rule.setContent {
            AideTheme {
                Column {
                    ContinueStrip(model, s, world) { opened = it }
                    if (sheet) ContinueSheet(model, s) { sheet = false }
                }
            }
        }
        rule.waitUntil(20_000) { count("work-mac") > 0 }
        rule.onNodeWithText("那台机器上没有这个仓库的项目：先在那台机器上添加它。").assertExists()
        rule.onNodeWithText("lab-mac").assertHasNoClickAction()
        rule.onNodeWithText("work-mac").performClick()
        rule.waitUntil(10_000) { count("已在 work-mac 上继续：这里的会话已归档，只读。") > 0 }
        assertTrue(sent().toString(), sent().any { it.startsWith("ContinueSessionOn ") && it.contains("\"sessionId\":\"s_mac_1\"") && it.contains("\"machineId\":\"m_work\"") })
        assertEquals("done", model.moves.value["s_mac_1"]?.stage)
        rule.onNodeWithText("打开").performClick()
        assertEquals("s_work_2", opened)
    }

    @Test fun aFailedMoveSaysSoInPlaceToTryAgain() {
        moveAnswer = listOf(
            0 to """{"stage":"preparing"}""",
            0 to """{"stage":"sending","sent":"0","total":"4096"}""",
            2 to """{"error":{"code":"data_loss","message":"the snapshot came damaged","details":[{"type":"aide.local.v1.ErrorReason","debug":{"reason":"continue_corrupt"}}]}}""",
        )
        rule.setContent { AideTheme { Column { ContinueStrip(model, s, world) {} } } }
        model.continueOn(s, "m_work", "work-mac")
        rule.waitUntil(10_000) { count("没能在 work-mac 上继续：会话仍留在这里。") > 0 }
        rule.onNodeWithText("传过去的内容损坏了：那边什么也没建，请重试。").assertExists()
        rule.onNodeWithText("重试").assertHasClickAction()
        rule.onNodeWithText("关闭").performClick()
        rule.waitUntil(5_000) { count("没能在 work-mac 上继续：会话仍留在这里。") == 0 }
        assertNull(model.moves.value["s_mac_1"])
    }

    @Test fun movedHereItSaysFromWhere() {
        val there = s.copy(sessionId = "s_work_2", machineId = "m_work", continuedFromSessionId = "s_mac_1", continuedFromMachineId = "m_mac")
        rule.setContent { AideTheme { Column { ContinueStrip(model, there, world) {} } } }
        rule.onNodeWithText("从 owner-mac 迁移而来：文件和对话都已带过来。").assertExists()
    }

    @Test fun offeredOnlyWithAnotherMachineAndNotOnceMoved() {
        assertTrue(continuable(world, s))
        assertFalse(continuable(World(machines = world.machines.take(1)), s))
        assertFalse(continuable(world, s.copy(status = SessionStatus.ARCHIVED)))
        assertFalse(continuable(world, s.copy(continuedToSessionId = "s_work_2")))
    }

    @Test fun itsStagesAndWhyAMachineCantTakeIt() {
        var m = SessionMove("s_mac_1", "m_work", "work-mac")
        assertEquals("正在准备迁移到 work-mac…", m.stageText())
        m = m.stepped(ContinueSessionOnProgress(stage = "sending", sent = 3L shl 20, total = 12L shl 20))
        assertEquals("正在发送到 work-mac… 25%，共 12 MB", m.stageText())
        assertTrue(m.cancellable)
        m = m.stepped(ContinueSessionOnProgress(stage = "finishing", session = Session(sessionId = "s_work_2")))
        assertEquals(12L shl 20, m.total)
        assertEquals("s_work_2", m.newSessionId)
        assertFalse(m.cancellable)
        assertEquals("等这一轮结束后迁移到 work-mac…", m.copy(stage = "waiting").stageText())
        assertNull(whyNot(ContinueTarget(machineName = "work-mac", available = true)))
        assertEquals("lab-mac 不在线。", whyNot(ContinueTarget(machineName = "lab-mac", code = "offline")))
        assertEquals("那台机器上没有安装或还没设置好它用的编码 Agent。", whyNot(ContinueTarget(machineName = "lab-mac", code = "continue_no_agent")))
        assertEquals("as it was said", whyNot(ContinueTarget(machineName = "lab-mac", reason = "as it was said", code = "continue_new_reason")))
    }
}
