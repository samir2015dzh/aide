package io.aide.android

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollTo
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.junit.Assert.assertSame
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The pages' tests' compose rule: their coroutines go on on the test's thread, and what they queue runs when it idles. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class MainThreadComposeRuleTest {
    @get:Rule val rule = createMainThreadComposeRule()

    // As a page's call to the core: its answer read on Dispatchers.IO, the rest of the effect after it.
    @Test fun anEffectResumedOffTheThreadGoesOnOnTheTestsThread() {
        val answer = CountDownLatch(1)
        val wentOnOn = AtomicReference<Thread>()
        rule.setContent {
            LaunchedEffect(Unit) {
                withContext(Dispatchers.IO) { answer.await() }
                wentOnOn.set(Thread.currentThread())
            }
        }
        answer.countDown()
        val end = System.nanoTime() + 5_000_000_000
        while (wentOnOn.get() == null && System.nanoTime() < end) {
            rule.waitForIdle()
            Thread.sleep(10)
        }
        assertSame(Thread.currentThread(), wentOnOn.get())
    }

    // A scroll's steps are launched on the page's coroutines: each runs before the next is asked for.
    @Test fun aScrollGetsThere() {
        rule.setContent {
            Column(Modifier.verticalScroll(rememberScrollState())) { repeat(200) { Text("row $it") } }
        }
        rule.onNodeWithText("row 199").performScrollTo().assertIsDisplayed()
    }
}
