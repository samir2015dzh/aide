package io.aide.android

import io.aide.android.api.Failure
import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionStatus
import io.aide.android.ui.stateWord
import io.aide.android.ui.statusText
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import java.util.Locale

/** UI 普查: one session, one word on every page, as the desktop says it; 「已中断」 is only the owner's own stop. */
class CrashedWordTest {
    @Before
    fun chinese() = Locale.setDefault(Locale.SIMPLIFIED_CHINESE)

    private val crashed = Session(sessionId = "s6", status = SessionStatus.CRASHED, progress = SessionProgress(lastFailure = Failure("FAILURE_KIND_AGENT_CRASHED")))
    private val failed = Session(sessionId = "s7", status = SessionStatus.IDLE, progress = SessionProgress(lastFailure = Failure("FAILURE_KIND_NETWORK")))
    private val interrupted = Session(sessionId = "s8", status = SessionStatus.IDLE, progress = SessionProgress(lastFailure = Failure("FAILURE_KIND_INTERRUPTED")))

    @Test
    fun crashedIsCrashedOnHomeHeaderAndBotPage() {
        assertEquals("已崩溃", statusText(crashed)) // home card and session header
        assertEquals("已崩溃", stateWord(crashed)) // the Bot page's list
    }

    @Test
    fun failedIsChuCuoEverywhere() {
        assertEquals("出错", statusText(failed))
        assertEquals("出错", stateWord(failed))
    }

    @Test
    fun interruptedStaysTheOwnersStop() {
        assertEquals("已中断", statusText(interrupted))
    }
}
