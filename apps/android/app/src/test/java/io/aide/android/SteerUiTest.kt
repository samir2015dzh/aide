package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SteerSupport
import io.aide.android.model.AppModel
import io.aide.android.model.OutboxStatus
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonArray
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
import java.util.Collections
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * 工单 #302, as the desktop's steer302 spec, on what a real core told the phone (e2e TestSteerOrQueueThroughRelay,
 * steer302-recorded.json): over the box of a session whose turn runs, 插话 or 排队 with a sentence saying what each
 * does, 打断 apart from both; what is sent says which; what waits for the next turn is at the conversation's end; an
 * agent that takes nothing mid-turn has 插话 greyed with why; an older machine's session has no choice.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
open class SteerUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private var events: List<String> = emptyList()
    private val sent: MutableList<String> = Collections.synchronizedList(mutableListOf())
    /** Set, the first SendMessage is answered only once it is let go: the next message is sent while it is on its way. */
    @Volatile private var firstReply: CountDownLatch? = null
    private lateinit var model: AppModel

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
                if (path.endsWith("/SendMessage")) {
                    sent += request.body.readUtf8()
                    if (sent.size == 1) firstReply?.await(10, TimeUnit.SECONDS)
                }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
    }

    @After fun tearDown() {
        firstReply?.countDown()
        server.shutdown()
    }

    /** The page of the recorded session key (as change has it), its conversation streamed from the recorded events; once waitFor shows. */
    private fun page(key: String, waitFor: String, change: (Session) -> Session = { it }) {
        events = (SteerTest.recorded()[key + "Events"] as JsonArray).map { it.toString() }
        val s = change(SteerTest.session(key))
        val m = AppModel(ApplicationProvider.getApplicationContext())
        model = m
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(m, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        fun <T> flow(name: String) = AppModel::class.java.getDeclaredField(name).apply { isAccessible = true }.get(m) as MutableStateFlow<T>
        flow<World>("_world").value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(Machine(machineId = s.machineId, machineName = "workstation", online = true)),
            projects = listOf(Project(s.machineId, s.projectId, name = s.projectId)),
            sessions = mapOf(s.sessionId to s),
            watched = true,
        )
        flow<Boolean>("_foreground").value = true
        flow<Boolean>("_online").value = true // what is sent goes at once
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(m, s.sessionId, back = {}) } } }
        rule.waitForIdle()
        rule.waitUntil(10_000) { count(waitFor) > 0 }
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun shown(text: String) = assertEquals(text, true, count(text) > 0)
    private fun hidden(text: String) = assertEquals(text, 0, count(text))
    private fun way(label: String) = rule.onNode(isSelectable() and hasText(label))
    private fun send(text: String, button: String) {
        rule.onNode(hasSetTextAction()).performTextInput(text)
        rule.onNodeWithContentDescription(button).performClick()
    }

    /**
     * Until what was sent reached the server (工单 #311). The outbox (AppModel.scope, on Dispatchers.Main) takes up a
     * reply on the main looper, which rule.waitUntil does not run: a message waiting behind one whose reply came in
     * meanwhile would never go.
     */
    private fun sentUntil(n: Int) = rule.waitUntilMain(10_000) { sent.size == n }

    /** A picture of the page as it is, when pictures are recorded (-Pshots, shots/SteerShots); nothing otherwise. */
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")

    @Test fun steeredUnlessTheOwnerPicksTheQueueAndSentAsPicked() {
        firstReply = CountDownLatch(1)
        page("running", waitFor = "开工了")
        way("插话").assertIsSelected()
        shown("插进正在跑的这一轮，Claude Code 走到下一步就会看到")
        shown("打断")
        shot("302-android-1-steer")
        send("按钮用深蓝", "插话发送")
        sentUntil(1)

        way("排队").performClick()
        way("排队").assertIsSelected()
        way("插话").assertIsNotSelected()
        shown("等这一轮跑完，作为下一轮发出")
        send("移动端也改", "排队发送")
        // The steer not answered yet: the queued one waits behind it (the outbox keeps their order), then goes.
        rule.waitForIdle()
        assertEquals(listOf("按钮用深蓝" to OutboxStatus.SENDING, "移动端也改" to OutboxStatus.PENDING), model.outbox.value.items.map { it.text to it.status })
        assertEquals("the queued message waits for the steer's reply", 1, sent.size)
        firstReply!!.countDown()
        sentUntil(2)
        way("排队").assertIsSelected() // for the turn
        assertTrue(sent[0], "按钮用深蓝" in sent[0] && "\"mode\":\"SEND_MODE_STEER\"" in sent[0])
        assertTrue(sent[1], "移动端也改" in sent[1] && "\"mode\":\"SEND_MODE_QUEUE\"" in sent[1])
    }

    @Test fun whatWaitsIsAtTheEndAndWhatWasSteeredSaysSo() {
        page("queued", waitFor = "say 收到，按钮用深蓝")
        shown("say 移动端也改好了")
        shown("排队中 · 下一轮发出")
        assertEquals("插话 over each message steered in, and in the choice", 3, count("插话") - count("插话发送"))
        way("排队").performClick()
        shot("302-android-2-queue")
    }

    @Test fun onceDoneEachMessageSaysHowItWent() {
        page("done", waitFor = "say 移动端也改好了")
        shown("排队后发出")
        hidden("排队中")
        assertEquals("idle: nothing to choose", 0, rule.onAllNodesWithContentDescription("这条消息怎么送").fetchSemanticsNodes().size)
        rule.onNodeWithContentDescription("发送").assertExists()
        shot("302-android-3-done")
    }

    @Test fun aSteerNotTakenWaitsAndSaysSo() {
        page("failed", waitFor = "say 顺带看测试")
        shown("没能插进这一轮，已改为排队 · 下一轮发出")
        shot("302-android-4-steer-failed")
    }

    @Test fun itsTurnSaysItCouldNotJoinTheOneBefore() {
        page("failedDone", waitFor = "say 顺带看测试")
        shown("没能插进上一轮，改在这一轮发出")
    }

    @Test fun anAgentThatTakesNothingMidTurnSaysWhy() {
        page("cannot", waitFor = "say 目录也更新")
        way("插话").assertIsNotEnabled()
        way("排队").assertIsSelected()
        shown("Gemini CLI 不能在一轮中途收消息，这条会排到下一轮")
        shot("302-android-5-cannot-steer")
        send("还有封面", "排队发送")
        sentUntil(1)
        assertTrue(sent[0], "\"mode\":\"SEND_MODE_QUEUE\"" in sent[0])
    }

    @Test fun anotherAgentsTurnSaysWhy() {
        page("running", waitFor = "开工了") { it.copy(steer = SteerSupport.OTHERS_TURN) }
        way("插话").assertIsNotEnabled()
        shown("这一轮是别的 Agent 发起的，这条会排到下一轮")
    }

    @Test fun anOlderMachinesSessionHasNoChoice() {
        page("running", waitFor = "开工了") { it.copy(steer = "") }
        hidden("排队")
        send("按钮用深蓝", "发送")
        sentUntil(1)
        assertTrue(sent[0], "mode" !in sent[0])
    }
}
