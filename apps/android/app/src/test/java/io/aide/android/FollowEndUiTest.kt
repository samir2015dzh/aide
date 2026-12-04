package io.aide.android

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Text
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.unit.dp
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ToBottomPill
import io.aide.android.ui.rememberFollowEnd
import java.util.Locale
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * 工单 #241 on a phone-sized page, as the conversation pages put it together: a long conversation opens at its very
 * end and keeps to it while the last reply grows; scrolled up, nothing pulls the view down while messages come in and
 * the button counts them; one tap reaches the very end again. The button stays above the composer.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w360dp-h640dp-port-xxhdpi")
class FollowEndUiTest {
    @get:Rule val rule = createComposeRule()
    private val before = Locale.getDefault()
    private val msgs = mutableStateOf((1..40).map { "e$it" to "Message $it\nsecond line\nthird line" })
    private lateinit var list: LazyListState

    @Before fun english() = Locale.setDefault(Locale.US)

    @After fun locale() = Locale.setDefault(before)

    private fun page() = rule.setContent {
        AideTheme {
            list = rememberLazyListState()
            val shown = msgs.value
            val follow = rememberFollowEnd(list, shown.map { it.first })
            Column(Modifier.fillMaxSize()) {
                Box(Modifier.weight(1f)) {
                    LazyColumn(Modifier.fillMaxSize().testTag("list"), state = list, contentPadding = PaddingValues(vertical = 10.dp)) {
                        items(shown, key = { it.first }) { Text(it.second, Modifier.fillMaxWidth().padding(8.dp)) }
                    }
                    ToBottomPill(follow, Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp))
                }
                Box(Modifier.fillMaxWidth().height(56.dp).testTag("composer"))
            }
        }
    }

    private fun lines(n: Int) = (1..n).joinToString("\n") { "streamed line $it" }

    private fun grow(n: Int) {
        msgs.value = msgs.value.dropLast(1) + (msgs.value.last().first to lines(n))
        rule.waitForIdle()
    }

    private fun add(vararg keys: String) {
        msgs.value = msgs.value + keys.map { it to "New $it" }
        rule.waitForIdle()
    }

    private val pill get() = rule.onNodeWithContentDescription("Jump to latest", substring = true)

    @Test fun followsToTheVeryEndAndNeverPullsTheReaderDown() {
        page()
        rule.waitForIdle()
        assertFalse("opens at the very end", list.canScrollForward)
        pill.assertDoesNotExist()

        // The last reply streams, longer than the screen: the view keeps to its end, not its top.
        grow(10)
        grow(60)
        grow(90)
        assertFalse("kept at the very end of a growing reply", list.canScrollForward)
        pill.assertDoesNotExist()

        // The owner scrolls up to read.
        rule.onNodeWithTag("list").performTouchInput { swipeDown() }
        rule.waitForIdle()
        assertTrue(list.canScrollForward)
        pill.assertExists()
        val at = list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset

        // Messages come in and the last grows: the view stays; the button counts them.
        add("e41", "e42")
        add("e43")
        grow(120)
        assertEquals("not pulled down", at, list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset)
        rule.onNodeWithContentDescription("Jump to latest, 3 new messages").assertExists()

        // Above the composer, never over it.
        val pillBottom = pill.getUnclippedBoundsInRoot().bottom
        val composerTop = rule.onNodeWithTag("composer").getUnclippedBoundsInRoot().top
        assertTrue("the button ($pillBottom) is above the composer ($composerTop)", pillBottom <= composerTop)

        // One tap: to the very end; the count gone, following again.
        pill.performClick()
        rule.waitForIdle()
        assertFalse("reached the very end", list.canScrollForward)
        pill.assertDoesNotExist()
        add("e44")
        grow(40)
        assertFalse("following again", list.canScrollForward)
        pill.assertDoesNotExist()
    }

    @Test fun scrollingBackDownByHandClearsTheCount() {
        page()
        rule.waitForIdle()
        rule.onNodeWithTag("list").performTouchInput { swipeDown() }
        rule.waitForIdle()
        add("e41")
        rule.onNodeWithContentDescription("Jump to latest, 1 new message").assertExists()
        repeat(6) {
            rule.onNodeWithTag("list").performTouchInput { swipeUp() }
            rule.waitForIdle()
        }
        assertFalse(list.canScrollForward)
        pill.assertDoesNotExist()
        add("e42")
        assertFalse("following again", list.canScrollForward)
        pill.assertDoesNotExist()
    }
}
