package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotSettingsPage
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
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
import java.util.Locale

/**
 * 工单 #293 跟进 (所有者 2026-12-18 裁定「293 加」): an agent's auto-resume after its quota resets, switched on the phone, on
 * its settings page, in the desktop's words. Opened from a failure card's 「去设置开启」 (focus "quota") it shows at the
 * switch. The policy is what a real machine gave the phone's core (e2e TestAndroidAutoResumeSwitch,
 * autoresume293-recorded.json: the desktop set fallback agents, handing off and switching accounts); turned on, only
 * autoResumeOnReset changes in what goes back. Not read (not the owner's, or offline), the switch does nothing.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class AutoResumeSwitchTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private val doc = ConnectClient.json.parseToJsonElement(
        System.getenv("AIDE_ANDROID_AUTORESUME_RECORD")?.takeIf { it.isNotEmpty() }?.let { java.io.File(it).readText() }
            ?: AutoResumeSwitchTest::class.java.getResource("/autoresume293-recorded.json")!!.readText(),
    ).jsonObject
    private val read = (doc["read"]!!.jsonObject["policies"] as JsonArray)[0].jsonObject
    private var refuse = false
    @Volatile private var current: JsonObject = doc["read"]!!.jsonObject
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                val body = request.body.readUtf8()
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += body }
                val json = { b: String -> MockResponse().setBody(b).setHeader("Content-Type", "application/json") }
                if (refuse && method.endsWith("QuotaRecoveryPolicy")) return json("""{"code":"permission_denied","message":"owner only"}""").setResponseCode(403)
                return when (method) {
                    "GetQuotaRecoveryPolicy" -> json(current.toString())
                    // The machine keeps what it is given, and gives it when asked again.
                    "SetQuotaRecoveryPolicy" -> {
                        val kept = ConnectClient.json.parseToJsonElement(body).jsonObject["policy"]!!
                        current = JsonObject(mapOf("policies" to JsonArray(listOf(kept))))
                        json(JsonObject(mapOf("policy" to kept)).toString())
                    }
                    else -> json("{}")
                }
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
    }

    @After fun tearDown() = server.shutdown()

    private val machine = ConnectClient.json.decodeFromJsonElement(Machine.serializer(), doc["offMachine"]!!)
    private val key = "m:${machine.machineId}/claude"

    private fun show(m: Machine = machine, focus: String = "quota") {
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(m),
            projects = listOf(Project(m.machineId, "demo", name = "demo")),
            watched = true,
        )
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { BotSettingsPage(model, key, edit = {}, focus = focus) {} } } }
        rule.waitForIdle()
    }

    private val switch get() = rule.onNode(isToggleable() and hasText("等待配额重置后自动恢复"))
    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    /** The answers come back off the UI's thread: waited for on the page, not by the request. */
    private fun until(what: () -> Unit) = rule.waitUntil(5_000) { runCatching { what() }.isSuccess }
    private fun calls(method: String) = synchronized(asked) { asked[method].orEmpty().toList() }

    @Test fun openedAtTheSwitchAndOnlyAutoResumeIsSet() {
        show()
        until { switch.assertIsEnabled() }
        // Brought into view from the failure card: no scrolling.
        switch.assertIsDisplayed().assertIsEnabled().assertIsOff()
        rule.onNode(hasText("因配额中断的会话在窗口重置后自动续跑。")).assertIsDisplayed()
        assertEquals(1, count("配额耗尽恢复策略"))
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/293-android-autoresume-switch.png")
        assertEquals(JsonObject(mapOf("machineId" to JsonPrimitive(machine.machineId), "agent" to JsonPrimitive("claude"))), ConnectClient.json.parseToJsonElement(calls("GetQuotaRecoveryPolicy").first()))

        switch.performClick()
        until { switch.assertIsOn().assertIsEnabled() }
        rule.onNode(hasText("配额恢复策略已保存")).assertIsDisplayed()
        val sent = ConnectClient.json.parseToJsonElement(calls("SetQuotaRecoveryPolicy").single()).jsonObject
        assertEquals(JsonPrimitive(machine.machineId), sent["machineId"])
        // Exactly the policy read, fallback agents, handing off and switching accounts (its risk, when it was turned on) kept.
        assertEquals(read + ("autoResumeOnReset" to JsonPrimitive(true)), sent["policy"])
        // The machine's status as the phone has it says it at once: a failure card stops saying it is off.
        assertEquals(true, world.value.machines.single().status!!.agents.first { it.name == "claude" }.quotaRecovery!!.autoResumeOnReset)

        // And off again, the same way.
        switch.performClick()
        until { switch.assertIsOff().assertIsEnabled() }
        assertEquals(read + ("autoResumeOnReset" to JsonPrimitive(false)), ConnectClient.json.parseToJsonElement(calls("SetQuotaRecoveryPolicy")[1]).jsonObject["policy"])
    }

    // Turned on elsewhere (the desktop): the machine's status says so, and the switch reads the policy again.
    @Test fun turnedOnElsewhereReadAgain() {
        show(focus = "")
        until { switch.assertIsOff().assertIsEnabled() }
        current = JsonObject(mapOf("policies" to JsonArray(listOf(JsonObject(read + ("autoResumeOnReset" to JsonPrimitive(true)))))))
        world.value = world.value.copy(machines = listOf(ConnectClient.json.decodeFromJsonElement(Machine.serializer(), doc["onMachine"]!!)))
        until { switch.assertIsOn().assertIsEnabled() }
        assertEquals(2, calls("GetQuotaRecoveryPolicy").size)
    }

    @Test fun notTheOwnersToSetTheSwitchDoesNothing() {
        refuse = true
        show()
        rule.waitUntil(5_000) { count("读不到它的恢复策略") > 0 }
        switch.assertIsDisplayed().assertIsNotEnabled()
        switch.performClick()
        rule.waitForIdle()
        assertTrue(calls("SetQuotaRecoveryPolicy").isEmpty())
    }

    @Test fun offlineNotAsked() {
        show(machine.copy(online = false))
        rule.waitForIdle()
        switch.assertIsNotEnabled()
        assertTrue(calls("GetQuotaRecoveryPolicy").isEmpty())
    }
}
