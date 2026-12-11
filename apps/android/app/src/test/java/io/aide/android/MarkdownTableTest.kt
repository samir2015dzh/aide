package io.aide.android

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import io.aide.android.ui.AideTheme
import io.aide.android.ui.MarkdownText
import io.aide.android.ui.fitTableColumns
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.unit.Constraints
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * 审计 A（#132）：Markdown 表格里一格折行、同行其他格不折行时，旧布局会把矮的格子再测一次以撑满行高，
 * Compose 对同一子项第二次 measure() 抛 IllegalStateException。现在每格只测一次，这里真的渲染一张这样的表
 * （NATIVE 图形模式下文字按真实字宽排版，长格确实折行）。
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE) // real text measurement, so the long cell truly wraps
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class MarkdownTableTest {
    @get:Rule val rule = createComposeRule()

    private val long = "这一格很长很长，" + "超过列宽上限之后一定会折成好几行，".repeat(6) + "结束"
    private val table = """
        | 名称 | 说明 | 状态 |
        | :--- | :--- | ---: |
        | 短 | $long | 好 |
        | 甲 | 乙 | 丙 |
    """.trimIndent()

    @Test fun rendersTableWhereOneCellWrapsAndOthersDoNot() {
        rule.setContent {
            AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { MarkdownText(table) } }
        }
        rule.waitForIdle()
        rule.onNodeWithText("名称").assertIsDisplayed()
        rule.onNodeWithText("丙").assertIsDisplayed()
        val tall = rule.onNodeWithText(long).fetchSemanticsNode().boundsInRoot
        val short = rule.onNodeWithText("短").fetchSemanticsNode().boundsInRoot
        val right = rule.onNodeWithText("好").fetchSemanticsNode().boundsInRoot
        // The long cell really wraps (several lines), its neighbours stay one line, and all three share the row's top.
        assertTrue("long cell wraps: ${tall.height} vs ${short.height}", tall.height > short.height * 2)
        assertTrue("short cells keep one line", right.height < tall.height)
        assertTrue("row-aligned tops", kotlin.math.abs(tall.top - short.top) < 1f && kotlin.math.abs(right.top - short.top) < 1f)
    }

    @Test fun rendersWrappingTableUnselectable() {
        rule.setContent { AideTheme { MarkdownText(table, selectable = false) } }
        rule.waitForIdle()
        rule.onNodeWithText(long).assertIsDisplayed()
    }

    // 工单 #271：所有者真机截图里的那张「出处 / 原文」表——两列都要在屏内，右列不许被切掉，链接只显示文字。
    private val evidence = """
        有出处，而且不止一处，学习资料里现成的：

        | 出处 | 原文 |
        | --- | --- |
        | [安全工作专题学习资料.pdf](D:\\党务\\2026年度\\资料\\安全工作专题学习资料.pdf) 第 9—10 页 | “要坚持全国一盘棋、上下一条心、拧成一股绳，通过抓好一地一域的安全为国家整体安全创造条件，通过及时有效解决一个个具体问题为国家长治久安筑牢根基。” |
        | [学习材料汇编（第一期）](D:\\党务\\2026年度\\资料\\2026年度党支部学习材料汇编（第一期）.pdf) 第 23 页 | “各地区各部门要坚持全国一盘棋，自觉在大局下行动，下好全国一盘棋。要善于‘弹钢琴’，不能忘记整体……防止本位主义、地方保护主义。” |
        | [学习材料汇编（第三期）](D:\\党务\\2026年度\\资料\\2026年度党支部学习材料汇编（第三期）.pdf)（未来产业部分） | “引导各地牢固树立和践行正确政绩观，坚持全国一盘棋，因地制宜、错位发展。” |
        | [形势任务教育宣传提纲](D:\\党务\\2026年度\\资料\\长动集团2026年形式任务教育宣传提纲.pdf) | “形成全院‘一盘棋’的强大合力。” |
    """.trimIndent()

    @Test fun ownersTableFitsTheScreen() {
        rule.setContent {
            AideTheme { Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) { MarkdownText(evidence) } }
        }
        rule.waitForIdle()
        val screen = rule.onRoot().fetchSemanticsNode().boundsInRoot
        val head = rule.onNodeWithText("原文").fetchSemanticsNode().boundsInRoot
        val quote = rule.onNodeWithText("“形成全院‘一盘棋’的强大合力。”").fetchSemanticsNode().boundsInRoot
        assertTrue("right column on screen: ${head.right} / ${screen.right}", head.right <= screen.right && quote.right <= screen.right)
        assertTrue("left column keeps room: ${head.left}", head.left > screen.width * 0.25f)
        rule.onAllNodesWithText("D:", substring = true).assertCountEquals(0)
        rule.onAllNodesWithText("左右滑动", substring = true).assertCountEquals(0)
    }

    @Test fun manyColumnsScrollAndSaySo() {
        val wide = "| " + (1..8).joinToString(" | ") { "第${it}列标题" } + " |\n|" + " --- |".repeat(8) + "\n| " +
            (1..8).joinToString(" | ") { "内容比较长的一格$it" } + " |"
        rule.setContent { AideTheme { Surface(Modifier.fillMaxSize()) { MarkdownText(wide) } } }
        rule.waitForIdle()
        rule.onNodeWithText("左右滑动", substring = true).assertIsDisplayed()
    }

    @Test fun columnWidthsFitTheViewport() {
        // Both want more than half: each gets its narrowest plus an equal share, filling 360.
        assertArrayEquals(intArrayOf(180, 180), fitTableColumns(intArrayOf(300, 300), intArrayOf(72, 72), 360, 160))
        // Fits naturally: widened in proportion to fill the viewport.
        val wide = fitTableColumns(intArrayOf(100, 60), intArrayOf(72, 60), 320, 160)
        assertEquals(320, wide.sum()); assertEquals(200, wide[0])
        // A short column keeps what it needs, the long one takes the rest.
        val mixed = fitTableColumns(intArrayOf(80, 500), intArrayOf(80, 72), 360, 160)
        assertEquals(360, mixed.sum()); assertEquals(80, mixed[0])
        // Even the narrowest overflow: comfortable widths, wider than the viewport.
        val many = fitTableColumns(IntArray(8) { 300 }, IntArray(8) { 72 }, 360, 160)
        assertArrayEquals(IntArray(8) { 160 }, many)
        // Unbounded: natural widths.
        assertArrayEquals(intArrayOf(90, 120), fitTableColumns(intArrayOf(90, 120), intArrayOf(72, 72), Constraints.Infinity, 160))
    }
}
