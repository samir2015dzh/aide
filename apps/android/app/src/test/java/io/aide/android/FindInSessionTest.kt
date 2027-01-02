package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import com.github.takahirom.roborazzi.captureRoboImage
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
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

/** 「在会话里查找」 on a session's page: the whole conversation, each place in turn, the parts not read yet too. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-notnight-xxhdpi")
open class FindInSessionTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private lateinit var on: SessionOnPage

    @Before fun setUp() { Locale.setDefault(Locale.SIMPLIFIED_CHINESE); on = SessionOnPage() }
    @After fun tearDown() = on.close()

    private fun open() {
        on.world()
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(on.model, "s1", back = {}) } } }
        rule.waitForIdle()
    }

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size
    private fun awaitShown(text: String) = rule.waitUntil(20_000) { rule.waitForIdle(); count(text) > 0 }
    private fun shot(name: String) = rule.onRoot().captureRoboImage("build/outputs/roborazzi/$name.png")
    private fun press(description: String) = rule.onNodeWithContentDescription(description).performClick()
    private fun find(words: String) {
        press("更多操作")
        rule.onNodeWithText("在会话里查找").performClick()
        rule.waitForIdle()
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement(words)
    }

    /** A long conversation, 抖动 said far up, in the middle and at its end. */
    private fun conversation() {
        for (n in 1..400) {
            on.asks(if (n == 3) "重试要加**抖动**吗" else "第 $n 轮：看看第 $n 个模块")
            on.says(
                when (n) {
                    200 -> "## 结论\n\n- 间隔先翻倍\n- 再加上 `抖动`，最多 30 秒\n\n| 项 | 值 |\n|---|---|\n| 抖动 | 20% |"
                    399 -> "抖动已经加好，测试都过了。"
                    else -> "答复 $n：没有问题。"
                },
            )
            on.ends(n)
        }
    }

    private fun looksThrough(name: String) {
        conversation()
        open()
        awaitShown("答复 400")
        find("抖动")
        // The latest at first, as the page is at its end; the earlier ones once they are read.
        awaitShown("4/4")
        assertTrue(on.earlier.isNotEmpty())
        assertEquals(1, count("抖动已经加好"))
        press("上一处")
        awaitShown("3/4")
        rule.onNodeWithText("20%").assertExists()
        shot("find-$name")
        press("上一处")
        press("上一处")
        awaitShown("1/4")
        awaitShown("重试要加")
        shot("find-own-$name")
        // Round the ends.
        press("上一处")
        awaitShown("4/4")
        awaitShown("抖动已经加好")
    }

    @Test fun theWholeConversation() {
        looksThrough("light")
        // Other words from where one is; words not there.
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("没有这个词")
        awaitShown("没有")
        press("关闭查找")
        rule.waitUntil(5_000) { rule.waitForIdle(); count("4/4") == 0 }
        assertEquals(0, count("没有这个词"))
    }

    @Test @Config(qualifiers = "zh-rCN-w392dp-h850dp-port-night-xxhdpi") fun inTheDark() = looksThrough("dark")

    @Test fun aPartThatCantBeReadIsSaidAndReadAgain() {
        conversation()
        on.refuseEarlier = true
        open()
        awaitShown("答复 400")
        find("抖动")
        awaitShown("没读全 · 重试")
        assertEquals(1, count("1/1"))
        on.refuseEarlier = false
        rule.onNodeWithText("没读全 · 重试").performClick()
        awaitShown("4/4")
        assertEquals(0, count("没读全"))
    }

    @Test fun aLongMessageOfOnesOwnOpensForWhatIsInIt() {
        on.asks((1..12).joinToString("\n") { "第 $it 条要求" } + "\n最后一条")
        on.says("好")
        open()
        awaitShown("好")
        find("最后一条")
        awaitShown("1/1")
        rule.onNodeWithText("收起").assertDoesNotExist()
        rule.waitForIdle()
        assertEquals("all of it is in view", 0, count("回到底部"))
        shot("find-folded")
    }
}
