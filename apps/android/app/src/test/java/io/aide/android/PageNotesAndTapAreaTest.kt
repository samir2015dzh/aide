package io.aide.android

import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import io.aide.android.ui.AideTheme
import io.aide.android.ui.PageNote
import io.aide.android.ui.PageNotes
import io.aide.android.ui.tapArea
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Locale

/**
 * 工单 #288 #34: the notes over a conversation fold into one line on a short screen and open on a tap; on a tall one
 * each shows in full. #18: a small button answers taps within 48dp of it while it is drawn, and laid out, at its size.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class PageNotesAndTapAreaTest {
    @get:Rule val rule = createMainThreadComposeRule()

    @Before fun zh() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    private val notes = listOf(
        PageNote("分支自「发版评审」") { Text("分支自「发版评审」全文") },
        PageNote("后台还在跑：verify") { Text("后台还在跑：verify 全文") },
    )

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true).fetchSemanticsNodes().size

    @Test fun onATallScreenEachNoteShows() {
        rule.setContent { AideTheme { androidx.compose.foundation.layout.Column { PageNotes(notes) } } }
        rule.waitForIdle()
        assertEquals(1, count("分支自「发版评审」全文"))
        assertEquals(1, count("后台还在跑：verify 全文"))
        assertEquals(0, count("另有"))
    }

    @Test @Config(qualifiers = "zh-rCN-w800dp-h392dp-land-xxhdpi") fun onAShortScreenTheyFoldIntoOneLine() {
        rule.setContent { AideTheme { androidx.compose.foundation.layout.Column { PageNotes(notes) } } }
        rule.waitForIdle()
        assertEquals(1, count("分支自「发版评审」 · 另有 1 条"))
        assertEquals(0, count("全文"))
        rule.onNodeWithText("展开").performClick()
        rule.waitForIdle()
        assertEquals(2, count("全文"))
        rule.onNodeWithText("收起").performClick()
        rule.waitForIdle()
        assertEquals(0, count("全文"))
    }

    @Test fun aSmallButtonTakesTapsAroundItWithoutGrowing() {
        var taps by mutableIntStateOf(0)
        var rowWidth = 0
        rule.setContent {
            AideTheme {
                Row(Modifier.onGloballyPositioned { rowWidth = it.size.width }) {
                    Spacer(Modifier.width(40.dp))
                    Box(Modifier.testTag("b").tapArea(remember { MutableInteractionSource() }) { taps++ }.size(32.dp).background(Color.Red))
                    Spacer(Modifier.width(40.dp))
                }
            }
        }
        rule.waitForIdle()
        val px = rule.density.run { 112.dp.roundToPx() }
        assertEquals("laid out at its drawn size", px, rowWidth)
        val b = rule.onNodeWithTag("b", useUnmergedTree = true).getUnclippedBoundsInRoot()
        assertTrue("its tap area reaches 48dp: ${b.right - b.left}", b.right - b.left >= 47.dp)
        // 6dp left of the drawn edge.
        rule.onNodeWithTag("b", useUnmergedTree = true).performTouchInput { click(androidx.compose.ui.geometry.Offset(rule.density.run { 2.dp.toPx() }, centerY)) }
        rule.waitForIdle()
        assertEquals(1, taps)
    }
}
