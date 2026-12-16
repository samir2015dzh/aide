package io.aide.android

import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.Machine
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.World
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ForwardMessageSheet
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** UI 统一 (2026-12-11 audit): what the redesign left in the old Material look now uses the design system's pieces. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class UiConsistencyTest {
    @get:Rule val rule = createComposeRule()

    private fun model(): AppModel {
        val model = AppModel(ApplicationProvider.getApplicationContext())
        val sessions = listOf(
            Session(sessionId = "s1", machineId = "m1", agent = "claude", title = "修安卓滑动掉帧", updatedAt = "2026-12-11T06:00:00Z"),
            Session(sessionId = "s2", machineId = "m1", agent = "codex", title = "整理发版说明", updatedAt = "2026-12-11T05:00:00Z"),
            Session(sessionId = "s3", machineId = "m1", agent = "claude", title = "批 G 名册复核", updatedAt = "2026-12-11T04:00:00Z"),
        )
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>).value = World(
            machines = listOf(Machine("m1", "workstation", online = true)),
            sessions = sessions.associateBy { it.sessionId },
            watched = true,
        )
        return model
    }

    /** Forwarding a message picks its target from a grouped list with a tick, and its two options are switches, not checkboxes. */
    @Test fun forwardSheetPicksFromAListAndItsOptionsAreSwitches() {
        val m = model()
        rule.setContent { AideTheme { ForwardMessageSheet(m, m.world.value.sessions.getValue("s1"), emptyList()) {} } }

        // The newest other session is picked first; another, tapped, is picked instead (one at a time, as a radio list).
        rule.onNode(hasText("整理发版说明") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)).assertIsSelected()
        rule.onNodeWithText("批 G 名册复核").performClick()
        rule.onNode(hasText("批 G 名册复核") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)).assertIsSelected()
        rule.onNode(hasText("整理发版说明") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)).assertIsNotSelected()

        // Both options are on at first and are switches the whole row turns.
        val reply = hasText("让目标 Bot 回复") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Switch)
        val files = hasText("包含原消息附件") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Switch)
        rule.onNode(reply).assertIsOn()
        rule.onNode(files).assertIsOn()
        rule.onNodeWithText("让目标 Bot 回复").performClick()
        rule.onNode(reply).assertIsOff()
        assertEquals("no Material checkbox left", 0, rule.onAllNodes(SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Checkbox)).fetchSemanticsNodes().size)
    }

    /** 工单 #288 (#6): another session updating while the sheet is open moves neither the pick nor the words being edited. */
    @Test fun forwardSheetKeepsItsPickWhenTheListMoves() {
        val m = model()
        rule.setContent { AideTheme { ForwardMessageSheet(m, m.world.value.sessions.getValue("s1"), emptyList()) {} } }
        rule.onNodeWithText("批 G 名册复核").performClick()

        @Suppress("UNCHECKED_CAST")
        val flow = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>
        val w = flow.value
        flow.value = w.copy(sessions = w.sessions + ("s4" to Session(sessionId = "s4", machineId = "m1", agent = "claude", title = "刚更新的会话", updatedAt = "2026-12-11T07:00:00Z")))
        rule.waitForIdle()

        rule.onNode(hasText("批 G 名册复核") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)).assertIsSelected()
        rule.onNode(hasText("刚更新的会话") and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.RadioButton)).assertIsNotSelected()
    }
}
