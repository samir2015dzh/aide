package io.aide.android

import android.webkit.WebSettings
import android.webkit.WebView
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.ReadAttachmentResponse
import io.aide.android.api.Session
import io.aide.android.api.SessionDraft
import io.aide.android.model.AppModel
import io.aide.android.model.DRAFT_SYNC_MAX_BYTES
import io.aide.android.model.DraftCopy
import io.aide.android.model.PREVIEW_POLICY
import io.aide.android.model.World
import io.aide.android.model.draftCopy
import io.aide.android.model.draftToWrite
import io.aide.android.model.followDraft
import io.aide.android.model.previewDocument
import io.aide.android.ui.AideTheme
import io.aide.android.ui.SessionPage
import io.aide.android.ui.lockDown
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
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
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.io.File
import java.util.Locale

/**
 * 工单 #295 条目 2 and #296 条目 2, on what a real core told the phone (e2e TestShareDraftsAndPagePreview,
 * share296-recorded.json): a page a reply handed over has a preview beside its tag, drawn in a WebView locked down to
 * showing it (no scripts, no files, no network); and the session's draft written on the desktop is in the phone's box,
 * a later one taken while nothing of the phone's is unwritten, the phone's own words written to the machine once the
 * typing stops and never replaced while unwritten. Through the app's own session page against a local core that
 * answers with the recorded page and keeps the drafts it is given.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class SharePreviewDraftTest {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val doc = recorded()
    private val written = mutableListOf<String>()
    private lateinit var world: MutableStateFlow<World>

    private fun session(key: String) = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc[key]!!)
    private val page = ConnectClient.json.decodeFromJsonElement(ReadAttachmentResponse.serializer(), doc["page"]!!)

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                if (method == "StreamSessionEvents") {
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    (doc["events"] as JsonArray).forEach { env(0, it.toString()) }
                    env(2, "{}")
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                val body = runCatching { Json.parseToJsonElement(request.body.readUtf8()).jsonObject }.getOrNull()
                val json = when (method) {
                    "ReadAttachment" -> if (body?.get("path")?.jsonPrimitive?.content == "out/report.html") ConnectClient.json.encodeToString(ReadAttachmentResponse.serializer(), page) else null
                    "SetSessionDraft" -> {
                        val text = body?.get("text")?.jsonPrimitive?.content.orEmpty()
                        synchronized(written) { written += text }
                        val kept = session("fromDesktop").copy(draft = SessionDraft(text, "2030-01-01T00:00:00.${"%03d".format(written.size)}Z"))
                        "{\"session\":${ConnectClient.json.encodeToString(Session.serializer(), kept)}}"
                    }
                    else -> "{}"
                }
                return if (json == null) MockResponse().setResponseCode(404).setBody("{\"code\":\"not_found\",\"message\":\"no such file\"}").setHeader("Content-Type", "application/json")
                else MockResponse().setBody(json).setHeader("Content-Type", "application/json")
            }
        }
        server.start()
    }

    @After fun tearDown() = server.shutdown()

    private fun open(s: Session) {
        val m = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(m, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(m) as MutableStateFlow<World>
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(Machine(machineId = s.machineId, machineName = "desk-1", online = true)),
            projects = listOf(Project(s.machineId, s.projectId, name = s.projectId)),
            sessions = mapOf(s.sessionId to s),
            watched = true,
        )
        @Suppress("UNCHECKED_CAST")
        (AppModel::class.java.getDeclaredField("_foreground").apply { isAccessible = true }.get(m) as MutableStateFlow<Boolean>).value = true
        rule.setContent { AideTheme { Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) { SessionPage(m, s.sessionId, back = {}) } } }
        rule.waitUntil(10_000) { rule.onAllNodesWithText("好了：", substring = true).fetchSemanticsNodes().isNotEmpty() }
    }

    /** Another device's later write, as the machine's watch brings it. */
    private fun remote(text: String, at: String) {
        val s = world.value.sessions.values.first()
        world.value = world.value.copy(sessions = mapOf(s.sessionId to s.copy(draft = SessionDraft(text, at))))
        rule.waitForIdle()
    }

    private fun box() = rule.onAllNodes(hasSetTextAction()).onFirst()
    private fun boxText() = box().fetchSemanticsNode().config.let { if (it.contains(SemanticsProperties.EditableText)) it[SemanticsProperties.EditableText].text else "" }

    @Test fun aWebViewForThePreviewIsLockedDown() {
        val w = WebView(ApplicationProvider.getApplicationContext())
        lockDown(w)
        val s = w.settings
        assertFalse(s.javaScriptEnabled)
        assertFalse(s.javaScriptCanOpenWindowsAutomatically)
        assertFalse(s.allowFileAccess)
        assertFalse(s.allowContentAccess)
        assertTrue(s.blockNetworkLoads)
        assertTrue(s.blockNetworkImage)
        assertFalse(s.domStorageEnabled)
        assertFalse(s.databaseEnabled)
        assertEquals(WebSettings.MIXED_CONTENT_NEVER_ALLOW, s.mixedContentMode)
        // Its own policy first in its head, after the doctype: nothing from the network or the app.
        assertEquals("<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"$PREVIEW_POLICY\"><p>x</p>", previewDocument("<!doctype html><p>x</p>"))
        assertTrue(PREVIEW_POLICY.startsWith("default-src 'none'"))
    }

    @Test fun aPageHandedOverOpensRenderedInTheLockedWebView() {
        open(session("fromDesktop"))
        // The tag stays (a tap copies the path); beside it, the preview.
        assertEquals(1, rule.onAllNodesWithText("report.html").fetchSemanticsNodes().size)
        assertEquals(0, rule.onAllNodesWithContentDescription("预览 main.go").fetchSemanticsNodes().size)
        rule.onNodeWithContentDescription("预览 report.html").performClick()
        rule.waitUntil(10_000) { rule.onAllNodesWithTag("page-preview").fetchSemanticsNodes().isNotEmpty() }
        assertEquals(1, rule.onAllNodesWithText("只读预览：页面里的脚本不运行，也不读取网络上的内容").fetchSemanticsNodes().size)
        val webs = mutableListOf<WebView>()
        fun find(v: android.view.View) { if (v is WebView) webs += v else if (v is android.view.ViewGroup) (0 until v.childCount).forEach { find(v.getChildAt(it)) } }
        val global = Class.forName("android.view.WindowManagerGlobal").getMethod("getInstance").invoke(null)
        @Suppress("UNCHECKED_CAST")
        (global.javaClass.getDeclaredField("mViews").apply { isAccessible = true }.get(global) as List<android.view.View>).forEach(::find)
        val web = webs.single()
        assertFalse(web.settings.javaScriptEnabled)
        assertFalse(web.settings.allowFileAccess)
        assertTrue(web.settings.blockNetworkLoads)
        val loaded = shadowOf(web).lastLoadDataWithBaseURL
        assertTrue(loaded.data, loaded.data.contains("<h1>本周周报</h1>"))
        assertTrue(loaded.data.contains("Content-Security-Policy"))
        assertEquals(null, loaded.baseUrl)
    }

    @Test fun theDesktopsDraftIsInTheBoxAndTheLaterOneFollows() {
        open(session("fromDesktop"))
        rule.waitUntil(5_000) { boxText() == "手机上写到一半，桌面接着写" }
        // Sent from the desktop: the words leave the phone's box too.
        val cleared = session("cleared").draft!!
        remote(cleared.text, cleared.updatedAt)
        rule.waitUntil(5_000) { boxText() == "" }
        assertTrue(synchronized(written) { written.isEmpty() })
    }

    @Test fun thePhonesWordsAreWrittenOnceTheTypingStopsAndNeverReplacedWhileUnwritten() {
        open(session("fromDesktop"))
        rule.waitUntil(5_000) { boxText() == "手机上写到一半，桌面接着写" }
        rule.mainClock.autoAdvance = false
        box().performTextReplacement("手机上写到一半，桌面接着写，手机再补一句")
        rule.mainClock.advanceTimeBy(300)
        // Another device writes meanwhile: the words being typed here stay.
        remote("别处的", "2029-01-01T00:00:00Z")
        rule.mainClock.advanceTimeBy(300)
        assertEquals("手机上写到一半，桌面接着写，手机再补一句", boxText())
        assertTrue(synchronized(written) { written.isEmpty() })
        // Once the typing stopped, one write, of what the box holds: the last write.
        rule.mainClock.autoAdvance = true
        rule.waitUntil(5_000) { synchronized(written) { written.isNotEmpty() } }
        rule.waitForIdle()
        assertEquals(listOf("手机上写到一半，桌面接着写，手机再补一句"), synchronized(written) { written.toList() })
        assertEquals("手机上写到一半，桌面接着写，手机再补一句", boxText())
    }

    @Test fun theRuleIsTheDesktops() {
        // Same cases as packages/core drafts.test.ts.
        assertEquals("写到一半", followDraft("写到", DraftCopy("写到", 100), DraftCopy("写到一半", 200)).show)
        assertEquals("手机上写的", followDraft("", null, DraftCopy("手机上写的", 50)).show)
        assertEquals(null, followDraft("写到一半，正在打", DraftCopy("写到一半", 200), DraftCopy("别处的", 300)).show)
        assertEquals(null, followDraft("本机的", null, DraftCopy("别处的", 300)).show)
        assertEquals(null, followDraft("a", DraftCopy("a", 300), DraftCopy("older", 200)).base)
        assertEquals(DraftCopy("ab", 400), followDraft("ab", DraftCopy("a", 300), DraftCopy("ab", 400)).base)
        assertFalse(draftToWrite("", null))
        assertTrue(draftToWrite("", DraftCopy("a", 1)))
        assertFalse(draftToWrite("字".repeat(DRAFT_SYNC_MAX_BYTES / 3 + 1), null))
        assertEquals(DraftCopy("a", 2345), draftCopy(SessionDraft("a", "1970-01-01T00:00:02.345Z")))
    }

    companion object {
        fun recorded(): JsonObject {
            val text = System.getenv("AIDE_ANDROID_DRAFT_RECORD")?.takeIf { it.isNotEmpty() }?.let { File(it).readText() }
                ?: SharePreviewDraftTest::class.java.getResource("/share296-recorded.json")!!.readText()
            return ConnectClient.json.parseToJsonElement(text).jsonObject
        }
    }
}
