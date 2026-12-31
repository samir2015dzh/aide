package io.aide.android

import android.app.Application
import android.content.Context
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.window.Dialog
import androidx.test.core.app.ApplicationProvider
import io.aide.android.ui.AideTheme
import io.aide.android.ui.MotionRow
import io.aide.android.ui.MotionSetting
import io.aide.android.ui.Reveal
import io.aide.android.ui.reducedMotion
import io.aide.android.ui.setAideContent
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The switch 动态效果 (所有者 2026-12-30): on or off, kept on the phone, one place that decides, at once. */
@OptIn(ExperimentalTestApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, qualifiers = "zh-rCN-w392dp-h850dp")
class MotionSettingTest {
    /** The page's composition runs on the setting's scale, as the app's window does. */
    @get:Rule val rule = createComposeRule(MotionSetting.scale)

    private val context: Context get() = ApplicationProvider.getApplicationContext()

    private fun fresh(system: Float) {
        context.getSharedPreferences("motion", Context.MODE_PRIVATE).edit().clear().commit()
        Settings.Global.putFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, system)
        MotionSetting.load(context)
    }

    @Before fun setUp() = fresh(1f)
    @After fun tearDown() = fresh(1f)

    @Test fun onUntilTheSystemOrTheOwnerSaysOtherwise() {
        assertTrue(MotionSetting.on)
        assertEquals(null, MotionSetting.chosen)
        // The system's "remove animations" counts as off while nothing was chosen here.
        fresh(0f)
        assertFalse(MotionSetting.on)
        assertEquals(0f, MotionSetting.scale.scaleFactor)
        // Chosen, the choice rules, and is still there after the app starts again.
        MotionSetting.choose(true)
        assertTrue(MotionSetting.on)
        assertEquals(1f, MotionSetting.scale.scaleFactor)
        MotionSetting.load(context)
        assertTrue(MotionSetting.on)
        MotionSetting.choose(false)
        Settings.Global.putFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        MotionSetting.load(context)
        assertFalse(MotionSetting.on)
    }

    /** A phone set to half speed keeps it. */
    @Test fun theSystemsSpeedIsKept() {
        fresh(0.5f)
        assertEquals(0.5f, MotionSetting.scale.scaleFactor)
    }

    @Test fun theSwitchSaysWhatItDoesAndActsAtOnce() {
        var still: Boolean? = null
        rule.setContent { AideTheme { Column { MotionRow(); still = reducedMotion() } } }
        rule.onNode(isToggleable()).assertIsOn()
        assertEquals(false, still)
        rule.onNodeWithText("动态效果").performClick()
        rule.onNode(isToggleable()).assertIsOff()
        rule.onNodeWithText("已关闭：一切直接切换，没有动画。", useUnmergedTree = true).assertExists()
        assertEquals("what loops stops with no restart", true, still)
    }

    @Test fun theSystemsRemovedAnimationsAreSaid() {
        fresh(0f)
        rule.setContent { AideTheme { Column { MotionRow() } } }
        rule.onNode(isToggleable()).assertIsOff()
        rule.onNodeWithText("这台手机的系统设置移除了动画", substring = true, useUnmergedTree = true).assertExists()
        rule.onNodeWithText("动态效果").performClick()
        rule.onNode(isToggleable()).assertIsOn()
    }

    /** What ends arrives in its first frame with motion off, in the same composition that animated a moment ago. */
    @Test fun offWhatEndsArrivesAtOnce() {
        rule.mainClock.autoAdvance = false
        var to by mutableStateOf(0f)
        lateinit var a: Animatable<Float, *>
        rule.setContent {
            val x = remember { Animatable(0f) }
            a = x
            LaunchedEffect(to) { x.animateTo(to, tween(200)) }
            Reveal(to >= 1f) { Text("open") }
        }
        rule.mainClock.advanceTimeByFrame()
        rule.runOnUiThread { to = 1f }
        rule.mainClock.advanceTimeBy(80)
        rule.runOnUiThread { assertTrue("on its way: ${a.value}", a.value > 0f && a.value < 1f) }
        rule.mainClock.advanceTimeBy(1_000)
        rule.runOnUiThread { MotionSetting.choose(false); to = 2f; Snapshot.sendApplyNotifications() }
        rule.mainClock.advanceTimeBy(80)
        rule.runOnUiThread { assertEquals(2f, a.value) }
        rule.runOnUiThread { to = 0f; Snapshot.sendApplyNotifications() }
        rule.mainClock.advanceTimeBy(80)
        rule.onNodeWithText("open").assertDoesNotExist()
    }

    /** The app's window runs on the setting's scale. */
    @Test fun theWindowRunsOnIt() {
        var scale: MotionDurationScale? = null
        val activity = Robolectric.buildActivity(ComponentActivity::class.java).setup().get()
        activity.setAideContent { scale = rememberCoroutineScope().coroutineContext[MotionDurationScale] }
        assertSame(MotionSetting.scale, scale)
        activity.finish()
    }

    /**
     * So do the dialogs, sheets and menus over it: each takes the scale of the page it opens from. Asked on the rule's
     * page: the window's own opens a dialog by Compose's one dispatcher of the process, which an earlier test's end can
     * leave waiting for a message Robolectric has dropped.
     */
    @Test fun aDialogRunsOnItsPagesScale() {
        var scale: MotionDurationScale? = null
        rule.setContent { Dialog({}) { scale = rememberCoroutineScope().coroutineContext[MotionDurationScale] } }
        rule.waitForIdle()
        assertSame(MotionSetting.scale, scale)
    }
}
