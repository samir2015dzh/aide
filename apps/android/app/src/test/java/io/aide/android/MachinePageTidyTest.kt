package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.LocalApi
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.shots.MachinePageShots
import io.aide.android.ui.AideTheme
import io.aide.android.ui.BotSettingsPage
import io.aide.android.ui.DevicesTab
import java.util.Locale
import kotlinx.coroutines.flow.MutableStateFlow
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

/**
 * The machine page tidied (工单 #286 and the machine card added to it, 2026-12-16), on the world the owner's
 * screenshots show: the projects say no file name and keep what is set on them in a sheet, the agent's name under its
 * machine is said without the machine, its version once, and the filter's counts all count the same thing.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h2400dp-port-xxhdpi")
class MachinePageTidyTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += request.body.readUtf8() }
                return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>).value = MachinePageShots.world()
    }

    private fun show(content: @androidx.compose.runtime.Composable () -> Unit) {
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { content() } } }
        rule.waitForIdle()
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String, substring: Boolean = false) = rule.onAllNodesWithText(text, substring = substring).fetchSemanticsNodes().size

    @Test fun theMachineCardListsItsAgentsARowEach() {
        show { DevicesTab(model) {} }
        // The capsules count coding agents, "全部" too: 3 in all, 3 on work-pc, none on home-pc.
        rule.onNodeWithText("全部  3").assertIsDisplayed()
        rule.onNodeWithText("work-pc  3").assertIsDisplayed()
        rule.onNodeWithText("home-pc  0").assertIsDisplayed()
        // Under work-pc's head, each agent is a row: its name without the machine, its version, an update out said on it.
        rule.onNodeWithText("Claude Code").assertIsDisplayed()
        rule.onNodeWithText("Antigravity").assertIsDisplayed()
        rule.onNodeWithText("DSH").assertIsDisplayed()
        // Said without the machine (the banner above names it once: "Claude Code · work-pc").
        assertEquals(1, count("Claude Code"))
        assertEquals(1, count("v2.1.333"))
        rule.onNodeWithText("新版 2.1.348").assertIsDisplayed()
        rule.onNodeWithText("有 1 项可以更新").assertIsDisplayed()
        // Its parts, its account and signing in are on its page, not on the card.
        for (gone in listOf("命令行", "Claude Desktop", "账号", "owner@example.com", "切换账号", "怎么换号", "Aide 插件", "刚刚检测")) {
            assertEquals(gone, 0, count(gone, substring = true))
        }
        // An idle machine with no limit doesn't say "0 个进行中".
        assertEquals(0, count("0 个进行中"))
        // Online is said by the face, once; no tile counts none of something.
        assertEquals(0, count("在线"))
        assertEquals(0, count("进行中"))
    }

    @Test fun anAgentsPageKeepsItsConnection() {
        show { BotSettingsPage(model, "m:m1/claude", edit = {}) {} }
        rule.onNodeWithText("连接").assertIsDisplayed()
        rule.onNodeWithText("2.1.333", substring = true).assertIsDisplayed() // once: the 命令行 line says it, no 版本 row too
        assertEquals(1, rule.onAllNodesWithText("2.1.333", substring = true).fetchSemanticsNodes().size)
        rule.onNodeWithText("有新版 2.1.348").assertIsDisplayed()
        rule.onNodeWithText("更新").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["UpdateMachineAgent"] != null } }
        assertEquals(1, count("owner@example.com"))
    }

    @Test fun projectsShowNoFileNameAndKeepTheirSettingsInASheet() {
        show { DevicesTab(model) {} }
        rule.onNodeWithText("展开全部").performClick()
        rule.waitForIdle()
        assertEquals(0, count(".antigravityignore", substring = true))
        assertEquals(0, count("忽略", substring = true))
        // Only what is not the default is said on the list: aide's auto-allow.
        assertEquals(1, count("自动放行：", substring = true))
        rule.onNodeWithText("自动放行：本会话同类").assertIsDisplayed()

        // Its sheet: its ignore rules said in words, and its auto-allow chosen there.
        rule.onNodeWithText("workspace").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("忽略规则").assertIsDisplayed()
        rule.onNodeWithText("已设置：部分路径不进它的上下文").assertIsDisplayed()
        rule.onNodeWithText("单次只读").performClick()
        rule.waitUntil(5_000) { synchronized(asked) { asked["SetProjectAutoAllow"] != null } }
        val body = synchronized(asked) { asked.getValue("SetProjectAutoAllow").single() }
        assertTrue(body, body.contains("\"projectId\":\"workspace\"") && body.contains("\"acpAutoAllow\":\"once\""))
    }
}
