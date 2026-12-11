package io.aide.android

import io.aide.android.api.Session
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionStatus
import io.aide.android.ui.statusText
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import java.util.Locale

/**
 * 所有者 2026-12-11: a session that runs reads 「运行中」, one running a tool 「正在运行 X」 (counts and group headings say
 * 「进行中」); no more 「工作中」.
 */
class RunningWordsTest {
    private lateinit var locale: Locale

    @Before fun chinese() {
        locale = Locale.getDefault()
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
    }

    @After fun restore() = Locale.setDefault(locale)

    private fun running(tool: String = "") =
        Session(sessionId = "s", machineId = "m1", projectId = "aide", agent = "claude", status = SessionStatus.RUNNING, progress = SessionProgress(currentTool = tool))

    @Test fun aRunningSessionSaysSo() {
        assertEquals("运行中", statusText(running()))
        assertEquals("正在运行 Bash", statusText(running("Bash")))
    }
}
