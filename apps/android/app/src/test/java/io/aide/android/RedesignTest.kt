package io.aide.android

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import io.aide.android.api.Machine
import io.aide.android.ui.AideTheme
import io.aide.android.ui.HomeLinkCard
import io.aide.android.ui.LocalReducedMotion
import io.aide.android.ui.NavBar
import io.aide.android.ui.StatusPill
import io.aide.android.ui.Tone
import io.aide.android.ui.riseIn
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The Android redesign v1 (安卓重新设计稿 v1, confirmed by the owner 2026-12-11): its top bar, link card and motion. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class RedesignTest {
    @get:Rule val rule = createComposeRule()

    /** The top bar reads from the left: a round back icon said as 返回, then the title, not centred. */
    @Test fun topBarBackIsAnIconAndTheTitleReadsFromTheLeft() {
        var backs = 0
        rule.setContent { AideTheme { NavBar({ backs++ }) { Text("发版评审") } } }
        rule.onNodeWithContentDescription("返回").performClick()
        assertEquals(1, backs)
        assertEquals("no 返回 word beside the icon", 0, rule.onAllNodesWithText("返回").fetchSemanticsNodes().size)
        val title = rule.onNodeWithText("发版评审").getUnclippedBoundsInRoot()
        assertTrue("title begins after the back icon, at the left: $title", title.left < 80.dp)
    }

    /** The link card says, once, how many machines there are and how many are online; its machine names are not read twice. */
    @Test fun linkCardSaysTheMachinesOnlineOnce() {
        val machines = listOf(
            Machine(machineId = "m1", machineName = "workstation-1", online = true),
            Machine(machineId = "m2", machineName = "laptop-1", online = false),
        )
        rule.setContent { AideTheme { HomeLinkCard(io.aide.android.model.roster(machines, emptyList(), emptyList(), java.time.Instant.now()), emptyList()) } }
        // The count is said once, then each machine in its own words (工单 #288 #37), not only the count.
        rule.onNodeWithContentDescription("2 台机器，1 台在线", substring = true).assertIsDisplayed()
        rule.onNodeWithContentDescription("workstation-1，在线", substring = true).assertIsDisplayed()
        rule.onNodeWithContentDescription("laptop-1，离线", substring = true).assertIsDisplayed()
        assertEquals(0, rule.onAllNodesWithText("laptop-1").fetchSemanticsNodes().size)
    }

    /** With the system's animations off, a card that rises in is there at once, and a state still says its word. */
    @Test fun reducedMotionShowsEverythingAtOnce() {
        rule.mainClock.autoAdvance = false
        rule.setContent {
            AideTheme {
                CompositionLocalProvider(LocalReducedMotion provides true) {
                    Column {
                        Text("概览", Modifier.riseIn("tile", 3))
                        StatusPill("运行中", Tone.Live)
                    }
                }
            }
        }
        rule.mainClock.advanceTimeByFrame()
        rule.onNodeWithText("概览").assertIsDisplayed()
        rule.onNodeWithText("运行中").assertIsDisplayed()
    }
}
