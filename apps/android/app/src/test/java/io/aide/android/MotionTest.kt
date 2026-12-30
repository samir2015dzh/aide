package io.aide.android

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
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
import io.aide.android.ui.WordFade
import io.aide.android.ui.sweepBar
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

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
}
