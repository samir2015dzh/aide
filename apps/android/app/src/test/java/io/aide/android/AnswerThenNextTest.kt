package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.click
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.ConnectClient
import io.aide.android.api.Failure
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Question
import io.aide.android.api.QuestionItem
import io.aide.android.api.QuestionOption
import io.aide.android.api.Session
import io.aide.android.api.SessionDraft
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.nextAsking
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import kotlinx.coroutines.flow.MutableStateFlow
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.util.Locale
import java.util.concurrent.CopyOnWriteArrayList

/** A question answered on a session's page goes on to the next session asking by itself, and says so there. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
open class AnswerThenNextTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>
    private val answered = CopyOnWriteArrayList<String>()
    @Volatile private var refuse = false

    /** The session shown, and the one answered before it. */
    private var at by mutableStateOf("s1" to "")

    private fun asking(id: String, title: String, text: String, updated: String, vararg options: String) = Session(
        sessionId = id, machineId = "m1", projectId = "p1", agent = "claude", title = title, createdBy = "owner", status = SessionStatus.WAITING_INPUT,
        createdAt = "2026-12-30T07:00:00Z", updatedAt = updated,
        progress = SessionProgress(pendingQuestion = Question("q-$id", listOf(QuestionItem(id = "i", text = text, options = options.map { QuestionOption(it) })))),
    )
    private val one = asking("s1", "发版前检查", "现在合并吗？", "2026-12-30T08:03:00Z", "合并", "先不合")
    private val two = asking("s2", "迁移数据库", "怎么迁移？", "2026-12-30T08:02:00Z", "在线迁移", "停机迁移")
    private val failed = Session(sessionId = "s3", machineId = "m1", projectId = "p1", agent = "claude", title = "跑坏的", createdBy = "owner", status = SessionStatus.IDLE,
        updatedAt = "2026-12-30T08:04:00Z", progress = SessionProgress(lastFailure = Failure(kind = "FAILURE_KIND_RATE_LIMIT")))

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val json = MockResponse().setHeader("Content-Type", "application/json")
                if (!request.path.orEmpty().endsWith("AnswerQuestion")) return json.setBody("{}")
                if (refuse) return json.setResponseCode(503).setBody("""{"code":"unavailable","message":"那台电脑不在线"}""")
                val body = request.body.readUtf8()
                answered += body
                val s = listOf(one, two).first { "\"${it.sessionId}\"" in body }
                val after = world.value.sessions.getValue(s.sessionId).copy(status = SessionStatus.RUNNING, updatedAt = "2026-12-30T08:05:00Z", progress = SessionProgress())
                return json.setBody("""{"session":${ConnectClient.json.encodeToString(Session.serializer(), after)}}""")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
    }

    @After fun tearDown() = server.shutdown()

    private fun show(vararg sessions: Session) {
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(Machine(machineId = "m1", machineName = "workstation", online = true)),
            sessions = sessions.associateBy { it.sessionId }, watched = true,
        )
        rule.setContent {
            AideTheme {
                Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
                    val (id, after) = at
                    key(id) { SessionPage(model, id, back = {}, open = { at = it to "" }, after = after, goOn = { at = it to id }) }
                }
            }
        }
        rule.waitForIdle()
    }

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size
    private fun press(text: String) = rule.onNodeWithText(text).performClick()
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")

    @Test fun itGoesOnAndTakesNoTapMeantForTheLast() {
        show(one, two, failed)
        press("合并")
        rule.mainClock.autoAdvance = false
        press("回答")
        rule.waitUntil(5_000) { rule.mainClock.advanceTimeByFrame(); at.first == "s2" && count("停机迁移") > 0 }
        // Still tapping where the last one's options were: nothing of this one is chosen.
        rule.onNodeWithText("在线迁移").performTouchInput { click() }
        rule.mainClock.advanceTimeBy(1_500)
        rule.mainClock.autoAdvance = true
        rule.waitForIdle()
        press("回答")
        rule.waitForIdle()
        assertEquals(1, answered.size)
        assertEquals(1, count("已回答，这是下一个"))
        assertEquals(0, count("已回答，Claude Code 继续工作"))
        shot("answer-next")
        // Settled, it takes them.
        rule.onNodeWithText("在线迁移").performTouchInput { click() }
        press("回答")
        // None asks any more (the one that failed does not): it stays, and says so as before.
        rule.waitUntilMain(5_000) { answered.size == 2 && count("已回答，Claude Code 继续工作") > 0 }
        assertEquals("s2", at.first)
        // And back.
        press("回到上一个")
        rule.waitForIdle()
        assertEquals("s1" to "", at)
    }

    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi") fun leftToDecideItGoesOnToo() {
        show(one, two)
        press("让它自己决定")
        rule.waitUntilMain(5_000) { at == "s2" to "s1" }
        rule.waitForIdle()
        shot("answer-next-dark")
    }

    @Test fun itStaysWithWordsNotSent() {
        show(one.copy(draft = SessionDraft("顺便把文档也", "2026-12-30T08:02:30Z")), two)
        press("合并")
        press("回答")
        rule.waitUntilMain(5_000) { count("已回答，Claude Code 继续工作") > 0 }
        assertEquals("s1", at.first)
    }

    @Test fun itStaysWhenTheAnswerFailed() {
        refuse = true
        show(one, two)
        press("合并")
        press("回答")
        rule.waitUntilMain(5_000) { count("那台电脑不在线") > 0 }
        assertEquals("s1", at.first)
        assertEquals(1, count("先不合"))
    }

    @Test fun theNextAskingNotOneThatFailed() {
        assertEquals("s2", nextAsking(listOf(failed, one, two), "s1")?.sessionId)
        assertEquals("s1", nextAsking(listOf(failed, one, two), "s2")?.sessionId)
        assertNull(nextAsking(listOf(failed, one), "s1"))
    }
}
