package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertHasNoClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.api.DiffStat
import io.aide.android.api.SessionEvent
import io.aide.android.api.TurnCompleted
import io.aide.android.api.TurnStarted
import io.aide.android.api.ToolCall
import io.aide.android.api.ToolResult
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.Instant
import java.util.Locale

/** What a turn came to (#325), on the session page: a quiet line under its reply, and its changes on a tap. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
open class TurnSumUiTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private lateinit var on: SessionOnPage
    private val from = Instant.now().minusSeconds(7_200)

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        on = SessionOnPage()
    }

    @After fun tearDown() {
        rule.mainClock.autoAdvance = false
        on.close()
    }

    /** A turn from..to (seconds), its start said or not, and what it changed. */
    private fun turn(n: Int, ask: String, say: String, start: Long?, end: Long, changed: DiffStat?) {
        start?.let { on.add(SessionEvent(turnId = "$n", turnStarted = TurnStarted(turn = n)), from.plusSeconds(it)) }
        on.asks(ask, from.plusSeconds(start ?: end))
        on.add(SessionEvent(turnId = "$n", toolCall = ToolCall(callId = "c$n", name = "Edit", kind = "edit", title = "src/login.ts")), from.plusSeconds(end))
        on.add(SessionEvent(turnId = "$n", toolResult = ToolResult(callId = "c$n")), from.plusSeconds(end))
        on.says(say, from.plusSeconds(end))
        on.add(SessionEvent(turnId = "$n", turnCompleted = TurnCompleted(turn = n, diffStat = changed)), from.plusSeconds(end))
    }

    private fun page() {
        turn(1, "为什么登录页会闪一下？", "因为样式表比页面晚到了一步。", 0, 4, null)
        turn(2, "把它修好", "样式表现在先到，页面不再闪。加了一个测试，把两种顺序都走了一遍。", 10, 94, DiffStat(3, 48, 7))
        turn(3, "把所有测试跑一遍", "全部通过，没有改动任何文件。", 100, 100 + 3_900, null)
        on.world()
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(on.model, "s1", back = {}) } } }
        rule.waitUntil(10_000) { rule.onAllNodesWithText("改了 3 个文件", substring = true).fetchSemanticsNodes().isNotEmpty() }
        rule.waitForIdle()
    }

    @Test fun aTurnThatChangedFilesOrWentOnSaysSoAndOpensItsChanges() {
        on.answers["ListSessionCheckpoints"] = """{"checkpoints":[{"turn":2,"stat":{"filesChanged":3}}]}"""
        on.answers["GetDiff"] = """{"diff":"diff --git a/src/login.ts b/src/login.ts\n--- a/src/login.ts\n+++ b/src/login.ts\n@@ -1 +1 @@\n-old\n+new\n"}"""
        page()
        // Four seconds and no file: nothing to say. An hour and no file: how long, and nothing to open.
        rule.onAllNodesWithText("用时", substring = true).assertCountEquals(2)
        rule.onNodeWithText("用时 1 小时 5 分").assertIsDisplayed().assertHasNoClickAction()
        rule.onNodeWithText("+48").assertIsDisplayed()
        rule.onNodeWithText("−7").assertIsDisplayed()
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/turn-sum-light.png")
        rule.onNodeWithText("用时 1 分 24 秒 · 改了 3 个文件", substring = true).assertHasClickAction().performClick()
        rule.waitUntil(10_000) { rule.onAllNodesWithText("src/login.ts").fetchSemanticsNodes().isNotEmpty() && on.calls.any { it.first == "GetDiff" } }
        // That turn's own, first and only.
        assertEquals(listOf("2"), on.calls.filter { it.first == "GetDiff" }.map { it.second["turn"].toString() })
        rule.onNodeWithText("T2  3").assertIsSelected()
    }

    @Test fun aTurnWhoseStartIsNotReadSaysNoTime() {
        turn(2, "把它修好", "修好了。", null, 94, DiffStat(1, 2, 0))
        on.world()
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(on.model, "s1", back = {}) } } }
        rule.waitUntil(10_000) { rule.onAllNodesWithText("改了 1 个文件", substring = true).fetchSemanticsNodes().isNotEmpty() }
        rule.onAllNodesWithText("用时", substring = true).assertCountEquals(0)
        rule.onAllNodesWithText("−0").assertCountEquals(0)
    }

    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi")
    fun inTheDark() {
        page()
        rule.onRoot().captureRoboImage("build/outputs/roborazzi/turn-sum-dark.png")
    }
}
