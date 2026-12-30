package io.aide.android

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentStatus
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.MachineStatus
import io.aide.android.api.Persona
import io.aide.android.api.Project
import io.aide.android.api.Room
import io.aide.android.model.AppModel
import io.aide.android.model.OutboxCodec
import io.aide.android.model.World
import io.aide.android.push.roomInView
import io.aide.android.push.roomNotices
import io.aide.android.ui.AideTheme
import io.aide.android.ui.ContactEditPage
import io.aide.android.ui.KeptAttachments
import io.aide.android.ui.MachineProjects
import io.aide.android.ui.SendKey
import io.aide.android.ui.afterSend
import io.aide.android.ui.chosenSaver
import io.aide.android.ui.duplicateGroups
import io.aide.android.ui.projectPathLine
import io.aide.android.ui.refusedUnasked
import io.aide.android.ui.typedSaver
import java.io.File
import java.util.Locale
import javax.xml.parsers.DocumentBuilderFactory
import kotlinx.coroutines.flow.MutableStateFlow
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.w3c.dom.Element

/**
 * 工单 #297 on the phone: a room's news while Aide is in the background, the queue's retries waiting longer, a box keeping
 * what was written during a send and its files through a rotation, a question's answers kept, Android's refusal to
 * notify sent to its settings, a new contact left untouched not asked about, projects that are the same folder said and
 * merged, and the splash's own mark.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class Batch297Test {
    @get:Rule val rule = createMainThreadComposeRule()
    private val server = MockWebServer()
    private val asked = mutableMapOf<String, MutableList<String>>()
    private lateinit var model: AppModel
    private lateinit var world: MutableStateFlow<World>

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val method = request.path.orEmpty().substringAfterLast('/')
                synchronized(asked) { asked.getOrPut(method) { mutableListOf() } += request.body.readUtf8() }
                val body = if (method == "ListPersonas") """{"personas":[]}""" else "{}"
                return MockResponse().setBody(body).setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        @Suppress("UNCHECKED_CAST")
        world = AppModel::class.java.getDeclaredField("_world").apply { isAccessible = true }.get(model) as MutableStateFlow<World>
    }

    @After fun tearDown() = server.shutdown()

    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size

    /** #18: the room whose page is open says nothing new only while Aide is in front; in the background it tells. */
    @Test fun aRoomOpenInTheBackgroundStillTellsOfWhatIsNew() {
        val before = listOf(Room(roomId = "room_1", name = "发版评审", unread = 1))
        val now = listOf(Room(roomId = "room_1", name = "发版评审", unread = 2, lastLine = "Muse：@你 看一下"))
        assertEquals("room_1", roomInView("room_1", foreground = true))
        assertEquals("", roomInView("room_1", foreground = false))
        assertEquals(emptyList<Any>(), roomNotices(before, now, roomInView("room_1", foreground = true)))
        assertEquals(listOf("room_1"), roomNotices(before, now, roomInView("room_1", foreground = false)).map { it.roomId })
    }

    /** #20: 3 s, then twice as long each time, a minute at most. */
    @Test fun theQueueWaitsLongerEachTimeUpToAMinute() {
        assertEquals(listOf(3_000L, 6_000L, 12_000L, 24_000L, 48_000L, 60_000L, 60_000L), (0..5).map(OutboxCodec::retryDelayMs) + OutboxCodec.retryDelayMs(40))
    }

    /** #43: what was sent taken off the box's start; what was written meanwhile stays. */
    @Test fun aSendTakesOnlyWhatWentOffTheBox() {
        assertEquals("", afterSend("hello", "hello"))
        assertEquals("and more", afterSend("hello and more", "hello"))
        assertEquals("", afterSend("", "hello"))
        assertEquals("hi there", afterSend("hi there", "hello"))
        assertEquals("typed while the files went", afterSend("typed while the files went", ""))
    }

    /** A send tried again keeps its id; once the words are others, or it was taken, there is a new one. */
    @Test fun aSendKeepsItsIdUntilItIsTakenOrIsAnother() {
        val key = SendKey()
        val first = key.of("hello", "file-1")
        assertEquals(first, key.of("hello", "file-1"))
        val kept = SendKey.Saver.run { restore(listOf(first, "hello", "file-1"))!! }
        assertEquals("the page made again", first, kept.of("hello", "file-1"))
        val other = key.of("hello there", "file-1")
        assertNotEquals("other words under the old id would be lost", first, other)
        assertNotEquals("a file added", other, key.of("hello there", "file-1", "file-2"))
        val sent = key.of("hello there")
        key.taken()
        assertNotEquals("the same words said again", sent, key.of("hello there"))
    }

    /** #41: a box's files outlive its page made again for a configuration change, not its page left. */
    @Test fun aBoxsFilesOutliveARotationNotThePageLeft() {
        val a = KeptAttachments.of("box-1")
        a.addText("x".repeat(6000))
        KeptAttachments.left("box-1", remade = true)
        assertSame(a, KeptAttachments.of("box-1"))
        assertEquals(1, KeptAttachments.of("box-1").files.size)
        KeptAttachments.left("box-1", remade = false)
        assertNotSame(a, KeptAttachments.of("box-1"))
        assertEquals(0, KeptAttachments.of("box-1").files.size)
        KeptAttachments.left("box-1", remade = false)
    }

    /** #42: a question's picks and typed answers come back from the saved state, but for a secret. */
    @Test fun aQuestionsAnswersAreKeptButNotASecret() {
        val scope = object : SaverScope { override fun canBeSaved(value: Any) = true }
        val chosen = mutableStateMapOf("how" to setOf("在线迁移", "先备份"))
        val back = chosenSaver.restore(with(chosenSaver) { scope.save(chosen) }!!)!!
        assertEquals(mapOf("how" to setOf("在线迁移", "先备份")), back.toMap())
        val saver = typedSaver(setOf("token"))
        val typed = mutableStateMapOf("note" to "晚上再迁", "token" to "s3cret")
        assertEquals(mapOf("note" to "晚上再迁"), saver.restore(with(saver) { scope.save(typed) }!!)!!.toMap())
    }

    /** #44: sent to the settings only when Android refused without asking. */
    @Test fun refusedWithoutAskingOpensTheSettings() {
        assertTrue(refusedUnasked(granted = false, rationaleBefore = false, rationaleAfter = false))
        // Android asked, and the person said no (first time, or again): theirs.
        assertFalse(refusedUnasked(granted = false, rationaleBefore = false, rationaleAfter = true))
        assertFalse(refusedUnasked(granted = false, rationaleBefore = true, rationaleAfter = false))
        assertFalse(refusedUnasked(granted = true, rationaleBefore = false, rationaleAfter = false))
    }

    /** #39: a new contact, its agent and project filled in by itself, goes back without asking; a name typed asks. */
    @Test fun aNewContactNotTouchedGoesBackWithoutAsking() {
        world.value = World(
            status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
            machines = listOf(Machine("m1", "workstation", online = true, status = MachineStatus(agents = listOf(AgentStatus("claude", available = true, loggedIn = true))))),
            projects = listOf(Project("m1", "aide", name = "Aide", path = "/work/aide")),
            watched = true,
        )
        var left = 0
        rule.setContent { AideTheme { ContactEditPage(model, Persona()) { left++ } } }
        rule.waitForIdle()
        rule.onNodeWithContentDescription("返回").performClick()
        rule.waitForIdle()
        assertEquals(0, count("放弃修改？"))
        assertEquals(1, left)
        rule.onAllNodes(hasSetTextAction()).onFirst().performTextReplacement("前端助手")
        rule.onNodeWithContentDescription("返回").performClick()
        rule.waitForIdle()
        assertEquals(1, count("放弃修改？"))
        assertEquals(1, left)
    }

    /** P1: the same folder twice is said once, with the ids to tell them apart, and merged after asking. */
    @Test fun theSameFolderTwiceIsSaidAndMergedAfterAsking() {
        val keep = Project("m1", "acme", path = "D:\\Acme", agents = listOf("claude"))
        val twin = Project("m1", "Acme", path = "D:\\Acme", agents = listOf("antigravity"), duplicateOf = "acme")
        val other = Project("m1", "docs", name = "文档", path = "D:\\docs")
        val projects = listOf(keep, twin, other)
        assertEquals(listOf(keep to listOf(twin)), duplicateGroups(projects))
        // A kept project not listed: nothing to merge into.
        assertEquals(emptyList<Any>(), duplicateGroups(listOf(twin, other)))
        assertEquals("D:\\Acme", projectPathLine(keep))
        assertEquals("D:\\Acme · Acme", projectPathLine(twin))

        world.value = World(machines = listOf(Machine("m1", "work-mac", online = true)), projects = projects, watched = true)
        val m = Machine("m1", "work-mac", online = true)
        rule.setContent { AideTheme { Column { MachineProjects(model, m, projects) } } }
        rule.onNodeWithText("Acme 有 2 个项目是同一个文件夹").assertExists()
        rule.onNodeWithText("D:\\Acme · Acme").assertExists()
        rule.onNodeWithText("合并").performClick()
        rule.waitForIdle()
        rule.onNodeWithText("合并到「Acme」？").assertExists()
        assertEquals(null, synchronized(asked) { asked["MergeProjects"] })
        rule.onNodeWithText("确认合并").performClick()
        rule.waitUntilMain(5_000) { synchronized(asked) { asked["MergeProjects"] != null } }
        val sent = synchronized(asked) { asked["MergeProjects"]!!.single() }
        assertTrue(sent, "\"machineId\":\"m1\"" in sent && "\"keepProjectId\":\"acme\"" in sent && "\"dropProjectIds\":[\"Acme\"]" in sent)
        rule.waitUntilMain(5_000) { model.world.value.projects.none { it.projectId == "Acme" } }
        assertEquals(listOf("acme", "docs"), model.world.value.projects.map { it.projectId })
    }

    /** P2: the splash's own mark, its animation's targets all in it, set on the splash with a round ground and 800 ms. */
    @Test fun theSplashHasItsOwnAnimatedMark() {
        fun xml(path: String): Element = DocumentBuilderFactory.newInstance().apply { isNamespaceAware = true }
            .newDocumentBuilder().parse(File("src/main/res/$path")).documentElement
        val ns = "http://schemas.android.com/apk/res/android"
        val avd = xml("drawable/splash_icon_animated.xml")
        assertEquals("@drawable/splash_icon", avd.getAttributeNS(ns, "drawable"))
        val vector = xml("drawable/splash_icon.xml")
        assertEquals("240dp", vector.getAttributeNS(ns, "width"))
        val named = (0 until vector.getElementsByTagName("*").length).map { vector.getElementsByTagName("*").item(it) as Element }
            .map { it.getAttributeNS(ns, "name") }.filter { it.isNotEmpty() }.toSet()
        val targets = avd.getElementsByTagName("target")
        val animations = (0 until targets.length).map { targets.item(it) as Element }.associate { it.getAttributeNS(ns, "name") to it.getAttributeNS(ns, "animation") }
        assertEquals(setOf("orbit", "dot", "star"), animations.keys)
        assertTrue(named.containsAll(animations.keys))
        animations.values.forEach { a ->
            val anim = xml(a.removePrefix("@") + ".xml")
            assertTrue(a, anim.getAttributeNS(ns, "duration").toInt() <= 800)
        }
        val theme = File("src/main/res/values-v31/themes.xml").readText()
        assertTrue(theme.contains("<item name=\"android:windowSplashScreenAnimatedIcon\">@drawable/splash_icon_animated</item>"))
        assertTrue(theme.contains("<item name=\"android:windowSplashScreenIconBackgroundColor\">"))
        assertTrue(theme.contains("<item name=\"android:windowSplashScreenAnimationDuration\">800</item>"))
        assertFalse(splashExitAnimated(0f))
        assertTrue(splashExitAnimated(1f))
    }
}
