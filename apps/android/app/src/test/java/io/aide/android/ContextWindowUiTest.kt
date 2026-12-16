package io.aide.android

import androidx.compose.ui.test.onAllNodesWithText
import io.aide.android.api.AgentModel
import io.aide.android.api.AgentStatus
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionUsage
import io.aide.android.api.TurnCompleted
import io.aide.android.model.FeedTelemetry
import io.aide.android.model.measureEventsTelemetry
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ComposerTelemetryBar
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Locale

/**
 * 工单 #287: DSH running the owner's own model group/deepseek-v4.1, set to 1M, which no catalog knows. The agent says
 * its window (ACP usage_update.size, 1048576); the bar under the composer shows that, not a family's usual figure.
 * Not said, the window is unknown: how full the context is shows alone, no number made up.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN")
class ContextWindowUiTest {
    @get:Rule val rule = createMainThreadComposeRule()

    private val dsh = AgentStatus(name = "dsh", models = listOf(AgentModel(id = "group/deepseek-v4.1")))

    private fun session(window: Long) = Session(
        sessionId = "s1", machineId = "m1", agent = "dsh", model = "group/deepseek-v4.1",
        progress = SessionProgress(usage = SessionUsage(contextTokens = 52_000, contextWindow = window)),
    )

    private fun count(text: String) = rule.onAllNodesWithText(text, substring = true, useUnmergedTree = true).fetchSemanticsNodes().size

    @Test fun theWindowTheAgentSaysIsShown() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        rule.setContent { AideTheme { ComposerTelemetryBar(dsh, modelId = "group/deepseek-v4.1", session = session(1_048_576)) } }
        assertEquals(1, count("52K / 1M"))
        assertEquals(0, count("128K"))
    }

    @Test fun theLatestTurnsWordComesFromTheEvents() {
        val events = listOf(
            SessionEvent(seq = 1, ts = "2026-12-16T10:00:00Z", turnCompleted = TurnCompleted(usage = SessionUsage(contextTokens = 40_000, contextWindow = 1_048_576))),
            SessionEvent(seq = 2, ts = "2026-12-16T10:01:00Z", turnCompleted = TurnCompleted(usage = SessionUsage(contextTokens = 52_000))),
        )
        val tel = measureEventsTelemetry(events)
        assertEquals(52_000L, tel.usedTokens)
        assertEquals(1_048_576L, tel.window) // the latest that said it
        rule.setContent { AideTheme { ComposerTelemetryBar(dsh, modelId = "group/deepseek-v4.1", session = session(0), feedTelemetry = tel) } }
        assertEquals(1, count("52K / 1M"))
    }

    @Test fun notSaidIsUnknownNotAGuess() {
        rule.setContent { AideTheme { ComposerTelemetryBar(dsh, modelId = "group/deepseek-v4.1", session = session(0), feedTelemetry = FeedTelemetry()) } }
        assertEquals(1, count("52K tok"))
        assertEquals(0, count("128K"))
        assertEquals(0, count(" / "))
    }

    @Test fun aCatalogModelKeepsItsWindow() {
        val claude = AgentStatus(name = "claude", models = listOf(AgentModel(id = "sonnet", resolved = "claude-sonnet-5-5", contextWindow = 200_000)))
        val s = Session(sessionId = "s2", machineId = "m1", agent = "claude", model = "sonnet", progress = SessionProgress(usage = SessionUsage(contextTokens = 30_000)))
        rule.setContent { AideTheme { ComposerTelemetryBar(claude, modelId = "sonnet", session = s) } }
        assertEquals(1, count("30K / 200K"))
    }
}
