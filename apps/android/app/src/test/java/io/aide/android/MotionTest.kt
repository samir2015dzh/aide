package io.aide.android

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.view.View
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import io.aide.android.model.SendWay
import io.aide.android.model.SendWays
import io.aide.android.ui.AideTheme
import io.aide.android.ui.Composer
import io.aide.android.ui.ComposerState
import io.aide.android.ui.ComposerWhy
import io.aide.android.ui.LocalReducedMotion
import io.aide.android.ui.RevealOf
import io.aide.android.ui.SendWayChoice
import io.aide.android.ui.Swap
import io.aide.android.ui.WordFade
import io.aide.android.ui.easedFill
import io.aide.android.ui.itemMotion
import io.aide.android.ui.sweepBar
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** What moves (所有者 2026-12-30): what comes and goes is seen to, ends where it should, and is never pressed as it leaves. */
@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, qualifiers = "zh-rCN-w392dp-h850dp")
class MotionTest {
    @get:Rule val rule = createComposeRule()

    private fun change(f: () -> Unit) = rule.runOnUiThread { f(); Snapshot.sendApplyNotifications() }
    private fun texts(s: String) = rule.onAllNodesWithText(s).fetchSemanticsNodes().size
    private fun icons(s: String) = rule.onAllNodesWithContentDescription(s).fetchSemanticsNodes().size

    /** The box's end while a turn starts, a message is written, and it goes: one button changes into the next. */
    @Test fun theBoxsButtonsChangePlaces() {
        rule.mainClock.autoAdvance = false
        var words by mutableStateOf("")
        var running by mutableStateOf(false)
        var stopped = 0
        rule.setContent {
            AideTheme {
                CompositionLocalProvider(LocalReducedMotion provides true) {
                    Composer(
                        words, { words = it }, {}, "说点什么", ComposerState.Idle, agent = "DSH", running = running,
                        way = if (running) SendWayChoice(SendWays.STEER, SendWay.STEER) {} else null,
                        interrupt = if (running) ({ stopped++ }) else null,
                    )
                }
            }
        }
        rule.mainClock.advanceTimeByFrame()
        assertEquals(0, icons("打断"))
        change { running = true }
        rule.mainClock.advanceTimeBy(80)
        assertEquals("on its way in, the arrow on its way out", 1 to 1, icons("打断") to icons("插话发送"))
        rule.mainClock.advanceTimeBy(1_000)
        assertEquals("nothing written: only the square", 1 to 0, icons("打断") to icons("插话发送"))
        change { words = "再跑一次" }
        rule.mainClock.advanceTimeBy(1_000)
        rule.onNodeWithContentDescription("这条消息怎么送：插话").assertExists()
        assertEquals(1 to 1, icons("打断") to icons("插话发送"))
        // The turn ends: the square leaves, and takes no tap as it does; the word folds into the arrow.
        change { running = false }
        rule.mainClock.advanceTimeBy(48)
        rule.onNodeWithContentDescription("打断").performClick()
        rule.mainClock.advanceTimeBy(1_000)
        assertEquals(0, stopped)
        assertEquals(0, icons("打断") + icons("这条消息怎么送：插话"))
        rule.onNodeWithContentDescription("发送").assertExists()
    }

    /** Why it can't be sent folds away still saying it, and is gone after. */
    @Test fun whatFoldsAwayStillSaysTheLast() {
        rule.mainClock.autoAdvance = false
        var why by mutableStateOf<ComposerWhy?>(ComposerWhy("机器离线"))
        rule.setContent { AideTheme { Column { RevealOf(why) { Text(it.text) } } } }
        rule.mainClock.advanceTimeByFrame()
        change { why = null }
        rule.mainClock.advanceTimeBy(48)
        assertEquals(1, texts("机器离线"))
        rule.mainClock.advanceTimeBy(1_000)
        assertEquals(0, texts("机器离线"))
    }

    /** Words fade into the next; a number counting up in them just changes. */
    @Test fun wordsFadeAndNumbersCount() {
        rule.mainClock.autoAdvance = false
        var line by mutableStateOf("运行中 1 步")
        rule.setContent { AideTheme { WordFade(line) { Text(it) } } }
        rule.mainClock.advanceTimeByFrame()
        change { line = "运行中 2 步" }
        rule.mainClock.advanceTimeBy(32)
        assertEquals(0 to 1, texts("运行中 1 步") to texts("运行中 2 步"))
        change { line = "完成" }
        rule.mainClock.advanceTimeBy(48)
        assertEquals("both, for a moment", 1 to 1, texts("运行中 2 步") to texts("完成"))
        rule.mainClock.advanceTimeBy(1_000)
        assertEquals(0 to 1, texts("运行中 2 步") to texts("完成"))
    }

    /** The run edge fades in and out as it is drawn: what is under it is not composed for it frame by frame. */
    @Test fun theRunEdgeComposesNothing() {
        rule.mainClock.autoAdvance = false
        var running by mutableStateOf(false)
        var composed = 0
        rule.setContent { AideTheme { Box(Modifier.size(100.dp).sweepBar(Color.Blue, running)) { SideEffect { composed++ } } } }
        rule.mainClock.advanceTimeByFrame()
        change { running = true }
        rule.mainClock.advanceTimeBy(1_000)
        change { running = false }
        rule.mainClock.advanceTimeBy(1_000)
        assertTrue("composed $composed times over two fades of 15 frames", composed <= 4)
    }

    /** A state's colour eases to the next without composing anything, and a row used again starts in its own (工单 #55). */
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    @Test fun aFillEasesInTheDrawingAlone() {
        rule.mainClock.autoAdvance = false
        var on by mutableStateOf(false)
        var composed = 0
        lateinit var view: View
        rule.setContent {
            view = LocalView.current
            Box(Modifier.size(20.dp).easedFill(if (on) Color.Blue else Color.Red))
            SideEffect { composed++ }
        }
        fun now() = rule.runOnUiThread { Color(Bitmap.createBitmap(20, 20, Bitmap.Config.ARGB_8888).also { view.draw(Canvas(it)) }.getPixel(8, 8)) }
        rule.mainClock.advanceTimeByFrame()
        assertEquals(Color.Red, now())
        change { on = true }
        rule.mainClock.advanceTimeBy(64)
        val part = now()
        assertTrue("$part: between the two", part.red in 0.05f..0.95f && part.blue in 0.05f..0.95f)
        rule.mainClock.advanceTimeBy(600)
        assertEquals(Color.Blue, now())
        assertEquals("the first time and the change", 2, composed)
    }

    /** A page read, then its rows: each fades in for the other, and only the one that stays can be reached after. */
    @Test fun whatIsReadTakesTheRingsPlace() {
        rule.mainClock.autoAdvance = false
        var loading by mutableStateOf(true)
        rule.setContent { AideTheme { Swap(loading, Modifier.size(200.dp)) { Text(if (it) "正在读取" else "第一行") } } }
        rule.mainClock.advanceTimeByFrame()
        change { loading = false }
        rule.mainClock.advanceTimeBy(64)
        assertEquals(1 to 1, texts("正在读取") to texts("第一行"))
        rule.mainClock.advanceTimeBy(1_000)
        assertEquals(0 to 1, texts("正在读取") to texts("第一行"))
    }

    /** Rows change places by moving there, and end where they should. */
    @Test fun rowsMoveToTheirPlaces() {
        rule.mainClock.autoAdvance = false
        var rows by mutableStateOf(listOf("一", "二", "三"))
        rule.setContent {
            AideTheme { LazyColumn(Modifier.size(200.dp)) { items(rows, key = { it }) { Box(Modifier.itemMotion(this).height(40.dp)) { Text(it) } } } }
        }
        fun top(s: String) = rule.onNodeWithText(s).getUnclippedBoundsInRoot().top.value
        rule.mainClock.advanceTimeByFrame()
        val (first, third) = top("一") to top("三")
        change { rows = listOf("三", "一", "二") }
        rule.mainClock.advanceTimeBy(64)
        assertTrue("on its way", top("三") > first && top("三") < third)
        rule.mainClock.advanceTimeBy(1_500)
        assertEquals(first, top("三"), 0.5f)
        assertEquals(third, top("二"), 0.5f)
    }
}
