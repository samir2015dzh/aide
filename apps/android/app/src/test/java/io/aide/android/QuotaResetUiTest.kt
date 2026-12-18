package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.onRoot
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.clockAt
import io.aide.android.model.instantOrNull
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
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
import org.robolectric.annotation.GraphicsMode
import java.io.File
import java.time.Duration
import java.time.Instant
import java.util.Locale

/**
 * 工单 #293, as the desktop's quota293 spec, on what a real core told the phone (e2e TestQuotaResetShown,
 * quota293-recorded.json): a session that stopped on its agent's quota says in its failure card when the quota is back
 * (「额度约 HH:MM 恢复」 when the agent said it; an estimate in other words, 「额度预计 HH:MM 前后恢复（估算）」, said to
 * be one) and whether its machine resumes it by itself (「已安排自动续跑（HH:MM）」 with the owner's policy on,
 * 「未开启自动续跑」 with it off, 「去设置开启」 leading to its switch); a turn waiting to retry after a rate limit says when it
 * retries. The recorded times are replayed as far from now as they were from the recording.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class QuotaResetUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val now = Instant.now()
    private val doc = recorded(now)
    private var events: List<String> = emptyList()

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                if (request.path.orEmpty().endsWith("StreamSessionEvents")) {
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    events.forEach { env(0, it) }
                    env(2, "{}")
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
    }

    @After fun tearDown() = server.shutdown()

    private fun session(key: String) = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc[key]!!)
    private fun machine(key: String) = ConnectClient.json.decodeFromJsonElement(Machine.serializer(), doc[key]!!)
    private fun events(key: String) = (doc[key] as JsonArray).map { it.toString() }

    private fun page(s: Session, m: Machine, eventsOf: List<String>, waitFor: String, openResumeSetting: (String, String) -> Unit = { _, _ -> }): MutableStateFlow<World> {
        events = eventsOf
        val w = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(m),
            projects = listOf(Project(s.machineId, s.projectId, name = s.projectId)),
            sessions = mapOf(s.sessionId to s),
            watched = true,
        )
        val model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        val world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
        world.value = w
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_foreground").apply { isAccessible = true }.get(model) as MutableStateFlow<Boolean>).value = true
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(model, s.sessionId, back = {}, openResumeSetting = openResumeSetting) } } }
        rule.waitForIdle()
        rule.waitUntil(10_000) { count(waitFor) > 0 }
        return world
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun shown(text: String) = assertEquals(text, true, count(text) > 0)
    private fun hidden(text: String) = assertEquals(text, 0, count(text))
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    private fun at(ts: String) = clockAt(instantOrNull(ts)!!, now)

    @Test fun anExactResetWithAutoResumeOff() {
        val s = session("exact")
        var opened: Pair<String, String>? = null
        val world = page(s, machine("offMachine"), events("exactEvents"), waitFor = "额度已用完") { m, a -> opened = m to a }
        shown("额度约 ${at(s.progress!!.lastFailure!!.resetsAt)} 恢复")
        hidden("前后恢复（估算）")
        shown("未开启自动续跑")
        hidden("去电脑端")
        hidden("已安排自动续跑")
        shot("293-android-exact-off")
        // 所有者 2026-12-18 裁定: 「去设置开启」 leads to the switch of this session's machine and agent (BotSettingsPage, AutoResumeSwitchTest).
        rule.onNodeWithText("去设置开启").assertHasClickAction().performClick()
        assertEquals(s.machineId to s.agent, opened)
        // Turned on there: its machine's status says so and the card no longer says it is off. The machine schedules a
        // resume when a turn fails on its quota, so for this session, stopped before, it schedules none.
        world.value = world.value.copy(machines = listOf(machine("onMachine")))
        rule.waitForIdle()
        hidden("未开启自动续跑")
        hidden("去设置开启")
        // A resume the machine schedules reaches the card with the session (Session.quotaResumeAt).
        val resumeAt = Instant.now().plus(Duration.ofHours(2)).toString()
        world.value = world.value.copy(sessions = mapOf(s.sessionId to s.copy(quotaResumeAt = resumeAt)))
        rule.waitUntil(5_000) { count("已安排自动续跑（${at(resumeAt)}）") > 0 }
    }

    @Test fun anEstimateIsToldAsOneAndTheResumeIsScheduled() {
        val s = session("guess")
        page(s, machine("onMachine"), events("guessEvents"), waitFor = "额度已用完")
        shown("额度预计 ${at(s.progress!!.lastFailure!!.resetsAt)} 前后恢复（估算）")
        shown("没说额度何时恢复，这是估算，以实际为准。")
        hidden("额度约")
        shown("已安排自动续跑（${at(s.quotaResumeAt)}）")
        hidden("未开启自动续跑")
        shot("293-android-estimate-on")
    }

    @Test fun aRetryWaitingSaysWhen() {
        val s = session("retry")
        val e = (doc["retryEvents"] as JsonArray).map { it.jsonObject }.first { it["error"] != null }
        val when_ = e["error"]!!.jsonObject["failure"]!!.jsonObject["resetsAt"]!!.jsonPrimitive.content
        page(s, machine("onMachine"), events("retryEvents"), waitFor = "触发了限流")
        shown("${at(when_)} 自动重试")
        hidden("自动续跑")
        shot("293-android-retry")
    }

    companion object {
        /**
         * The phone's reads in e2e TestQuotaResetShown, their resets and resumes moved to as far from now as they were
         * from when the first session's turn ended.
         */
        fun recorded(now: Instant): JsonObject {
            val text = System.getenv("AIDE_ANDROID_QUOTA_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
                ?: QuotaResetUiTest::class.java.getResource("/quota293-recorded.json")!!.readText()
            val doc = ConnectClient.json.parseToJsonElement(text).jsonObject
            val then = instantOrNull(doc["exact"]!!.jsonObject["updatedAt"]!!.jsonPrimitive.content)!!
            val shift = Duration.between(then, now)
            fun move(e: JsonElement): JsonElement = when (e) {
                is JsonObject -> JsonObject(e.mapValues { (k, v) ->
                    if ((k == "resetsAt" || k == "quotaResumeAt") && v is JsonPrimitive) JsonPrimitive(instantOrNull(v.content)!!.plus(shift).toString()) else move(v)
                })
                is JsonArray -> JsonArray(e.map(::move))
                else -> e
            }
            return move(doc).jsonObject
        }
    }
}
