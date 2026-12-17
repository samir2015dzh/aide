package io.aide.android

import android.os.Looper
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.espresso.IdlingRegistry
import androidx.test.espresso.IdlingResource
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestDispatcher
import org.junit.runner.Description
import org.junit.runners.model.Statement
import org.robolectric.Shadows.shadowOf

/**
 * A compose rule whose coroutines (a page's effects, and the recomposer) run on the test's thread only, as on the
 * phone's main thread. createComposeRule()'s default lets one go on on whichever thread resumed it (OkHttp's,
 * Dispatchers.IO's), composing alongside the test's thread, which Compose does not support. Here they are queued on a
 * StandardTestDispatcher, and each time the test waits for idle (waitForIdle, an assertion's or action's fetch, each
 * step of a scroll) what is queued runs, as the phone's main looper runs what was posted to it.
 */
@OptIn(ExperimentalTestApi::class)
fun createMainThreadComposeRule(): ComposeContentTestRule = StandardTestDispatcher().let { MainThreadComposeRule(it, createComposeRule(it)) }

private class MainThreadComposeRule(private val effects: TestDispatcher, private val rule: ComposeContentTestRule) : ComposeContentTestRule by rule {
    // Robolectric's Espresso asks it while it idles the main looper, on the test's thread.
    private val queued = object : IdlingResource {
        override fun getName() = "the compose rule's queued coroutines"
        override fun isIdleNow(): Boolean {
            effects.scheduler.runCurrent()
            return true
        }
        override fun registerIdleTransitionCallback(callback: IdlingResource.ResourceCallback?) {}
    }

    override fun apply(base: Statement, description: Description): Statement = rule.apply(object : Statement() {
        override fun evaluate() {
            IdlingRegistry.getInstance().register(queued)
            try {
                base.evaluate()
            } finally {
                IdlingRegistry.getInstance().unregister(queued)
            }
        }
    }, description)
}

/**
 * waitUntil with the main looper run meanwhile (工单 #297): what the app's own scope (AppModel.scope, on
 * Dispatchers.Main) does resumes there, which the rule's clock does not run, as a page's effects are run.
 */
fun ComposeContentTestRule.waitUntilMain(timeoutMillis: Long, condition: () -> Boolean) = waitUntil(timeoutMillis) {
    shadowOf(Looper.getMainLooper()).idle()
    condition()
}
