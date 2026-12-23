package io.aide.android

import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.ApiError
import io.aide.android.api.LocalApi
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.reviewFailure
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ChangesSheet
import java.util.Locale
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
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
 * 工单 #314: the changes of a session that works in place, in the repository it really works in; and where they can't be
 * shown, why, in the sheet itself, with 重试 only where asking again could help.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class ChangesSheet314Test {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val session = Session(sessionId = "s1", machineId = "m1", agent = "claude", title = "整理发版说明", workspace = "WORKSPACE_IN_PLACE")
    @Volatile private var answer: () -> MockResponse = { json("{}") }
    private lateinit var model: AppModel

    private fun json(body: String) = MockResponse().setBody(body).setHeader("Content-Type", "application/json")
    private fun refused(code: String, message: String, reason: String = "", args: String = "{}") = json(
        """{"code":"$code","message":"$message"""" +
            (if (reason.isEmpty()) "" else ""","details":[{"type":"aide.local.v1.ErrorReason","value":"","debug":{"reason":"$reason","args":$args}}]""") + "}",
    ).setResponseCode(400)

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse =
                if (request.path.orEmpty().endsWith("/GetDiff")) answer() else json("{}")
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
    }

    @After fun tearDown() = server.shutdown()

    private fun show(until: String) {
        rule.setContent { AideTheme { ChangesSheet(model, session) {} } }
        rule.waitUntil(5_000) { rule.onAllNodesWithText(until, substring = true).fetchSemanticsNodes().isNotEmpty() }
    }

    /** The folder is no repository, nor did the session work in one: said there, with no button that could only fail again. */
    @Test fun whyThereIsNothingToReviewIsSaidInTheSheet() {
        answer = { refused("failed_precondition", "not a git repository", "review_not_git", """{"dir":"/srv/tools"}""") }
        show("/srv/tools 不是 git 仓库")
        rule.onAllNodesWithText("重试").assertCountEquals(0)
        rule.onAllNodesWithText("变更加载失败", substring = true).assertCountEquals(0)
    }

    /** One that could go better: its reason, and 重试, which reads the changes once they can be read. */
    @Test fun aFailureThatMayPassCanBeTriedAgain() {
        answer = { refused("internal", "git status: exit status 128", "review_git_failed", """{"dir":"/srv/app","detail":"index file corrupt"}""") }
        show("git 读不出 /srv/app 的变更：index file corrupt")
        answer = { json("""{"diff":"${diff("a.txt")}","repository":"/srv/app","baseCommit":"b","headCommit":"h"}""") }
        rule.onNodeWithText("重试").performClick()
        rule.waitUntil(5_000) { rule.onAllNodesWithText("a.txt", substring = true).fetchSemanticsNodes().isNotEmpty() }
        rule.onAllNodesWithText("重试").assertCountEquals(0)
    }

    /** Whose changes these are: the repository it works in, outside its project's folder, and any other it edited. */
    @Test fun theRepositoryIsNamed() {
        answer = { json("""{"diff":"${diff("说明.md")}","repository":"/srv/app","otherRepositories":["/srv/docs"],"baseCommit":"b","headCommit":"h"}""") }
        show("仓库 /srv/app 从会话开始以来的全部变更")
        rule.onNodeWithText("它还改过这些仓库，不在这里显示：/srv/docs", substring = true).assertExists()
        assertTrue(rule.onAllNodesWithText("说明.md", substring = true).fetchSemanticsNodes().isNotEmpty())
    }

    /** An Aide of before this refuses every in-place session with no reason: that it is old is what helps. */
    @Test fun anOldMachineIsSaidToBeOld() {
        val old = reviewFailure(ApiError("failed_precondition", "the session works in place"), session)
        assertTrue(old.text, old.text.contains("版本较旧"))
        assertFalse(old.canRetry)
        // Out of reach is another matter: it may be back.
        assertTrue(reviewFailure(ApiError("unavailable", "machine is offline"), session).canRetry)
        // And a worktree session's refusal is never put down to that.
        assertFalse(reviewFailure(ApiError("failed_precondition", "no"), session.copy(workspace = "WORKSPACE_WORKTREE")).text.contains("版本较旧"))
        assertEquals("/x 这个文件夹已经不在了，所以没有可审阅的变更。", reviewFailure(ApiError("failed_precondition", "gone", "review_folder_gone", mapOf("dir" to "/x")), session).text)
    }

    private fun diff(name: String) = """diff --git a/$name b/$name\n--- a/$name\n+++ b/$name\n@@ -1 +1 @@\n-old\n+new\n"""
}
