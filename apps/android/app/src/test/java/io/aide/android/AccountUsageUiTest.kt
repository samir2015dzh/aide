package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onRoot
import androidx.test.core.app.ApplicationProvider
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.AgentAccount
import io.aide.android.api.AgentStatus
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.model.roster
import io.aide.android.ui.AideTheme
import io.aide.android.ui.AgentSettings
import io.aide.android.ui.accountName
import io.aide.android.ui.accountUsage
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File
import java.time.Instant
import java.util.Locale

/**
 * 工单 #294, as the desktop's accounts294 spec, on what a real core told the phone (e2e TestAccountUsageEachAccount,
 * accounts294-recorded.json): Claude Code's page lists every account it has on its machine, the one in use said so,
 * each with the address Claude Code names in its folder and its own plan usage, none of them another's; the system
 * default, signed out, says so and names none. Through the app's own agent page (AgentSettings).
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class AccountUsageUiTest {
    @get:Rule val rule = createMainThreadComposeRule()

    @Before fun setUp() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    private fun claude(): AgentStatus = ConnectClient.json.decodeFromJsonElement(AgentStatus.serializer(), recorded()["claude"]!!)

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun shown(text: String) = assertEquals(text, true, count(text) > 0)

    @Test fun claudeCodesPageListsEveryAccountWithItsOwnNameAndUsage() {
        val a = claude()
        val m = Machine(machineId = "m1", machineName = "workstation", online = true, status = MachineStatus(name = "workstation", agents = listOf(a)))
        val model = AppModel(ApplicationProvider.getApplicationContext())
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>).value =
            World(status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"), machines = listOf(m), watched = true)
        val b = roster(listOf(m), emptyList(), emptyList(), Instant.now()).coding.first { it.agent == "claude" }
        rule.setContent {
            AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background).verticalScroll(rememberScrollState())) { AgentSettings(model, b, m) } }
        }
        rule.waitForIdle()
        shown("各账号用量")
        shown("工作号 · 使用中")
        shown("work@example.com")
        shown("套餐 5h 31% · 周 64%")
        shown("副号")
        shown("side@example.com")
        shown("套餐 5h 77% · 周 12%")
        shown("系统默认")
        shown("未登录")
        // Each its own: none of one account's figures under another.
        assertEquals(1, count("5h 77%"))
        assertEquals(0, count("副号 · 使用中"))
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/294-android-accounts.png")
    }

    @Test fun anAgentThatNamesNoneOrGivesNoUsageSaysSo() {
        val signedIn = AgentAccount(id = "a1", label = "一号", signIn = "AGENT_ACCOUNT_SIGN_IN_SIGNED_IN")
        assertEquals("不报出账号", accountName("antigravity", signedIn))
        assertEquals("未报出账号", accountName("codex", signedIn))
        assertEquals("one@example.com", accountName("codex", signedIn.copy(signedInAs = "one@example.com")))
        assertEquals("", accountName("claude", signedIn.copy(signIn = "AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT", signedInAs = "old@example.com")))
        assertEquals("该 Agent 不提供用量", accountUsage(signedIn.copy(noUsage = true)))
        assertEquals("", accountUsage(signedIn))
        // A read that failed keeps its last reading, with when it was read.
        val kept = claude().accounts.first { it.label == "副号" }.let { it.copy(usage = it.usage!!.copy(stale = true)) }
        assertEquals(true, accountUsage(kept).contains("上次读数"))
    }

    companion object {
        /** The phone's read in e2e TestAccountUsageEachAccount. */
        fun recorded(): JsonObject {
            val text = System.getenv("AIDE_ANDROID_ACCOUNTS_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
                ?: AccountUsageUiTest::class.java.getResource("/accounts294-recorded.json")!!.readText()
            return ConnectClient.json.parseToJsonElement(text).jsonObject
        }
    }
}
