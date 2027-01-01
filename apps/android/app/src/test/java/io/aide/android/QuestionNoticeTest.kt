package io.aide.android

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.app.RemoteInput
import android.content.Intent
import android.os.Bundle
import android.os.Looper
import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.Answer
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Notice
import io.aide.android.api.Question
import io.aide.android.api.QuestionItem
import io.aide.android.api.QuestionOption
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.AppModel.Phase
import io.aide.android.model.World
import io.aide.android.push.LiveNotices
import io.aide.android.push.Push
import io.aide.android.push.noticeChoices
import io.aide.android.push.notificationId
import io.aide.android.push.pressed
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.serialization.json.jsonObject
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.time.Instant
import java.util.Locale
import java.util.concurrent.CopyOnWriteArrayList

/** An agent's question answered from its notification: what it offers, and what it says while the answer goes. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "zh-rCN")
class QuestionNoticeTest {
    private val app: Application = ApplicationProvider.getApplicationContext()
    private val nm = app.getSystemService(NotificationManager::class.java)
    private val server = MockWebServer()
    private val sent = CopyOnWriteArrayList<String>()
    /** What the core answers, each in turn; the last one from then on. */
    private val replies = mutableListOf<MockResponse>()
    private lateinit var model: AppModel

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        shadowOf(app).grantPermissions(Manifest.permission.POST_NOTIFICATIONS)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                if (!request.path.orEmpty().endsWith("AnswerQuestion")) return MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
                sent += request.body.readUtf8()
                return synchronized(replies) { if (replies.size > 1) replies.removeAt(0) else replies.first() }
            }
        }
        server.start()
        model = AppModel(app)
        set("_foreground", true) // the core stays as it is: this runs without it
    }

    @After fun tearDown() = server.shutdown()

    @Suppress("UNCHECKED_CAST")
    private fun <T> set(flow: String, value: T) {
        (AppModel::class.java.getDeclaredField(flow).apply { isAccessible = true }.get(model) as MutableStateFlow<T>).value = value
    }

    private fun started() {
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        set("_phase", Phase.Ready)
        set("_active", true)
    }

    private fun ok() = MockResponse().setBody("{}").setHeader("Content-Type", "application/json")
    private fun refused(code: String, message: String) = MockResponse().setResponseCode(400).setBody("""{"code":"$code","message":"$message"}""").setHeader("Content-Type", "application/json")

    private fun item(vararg options: String, other: Boolean = false, multi: Boolean = false, secret: Boolean = false) =
        QuestionItem(id = "i1", text = "要合并吗？", options = options.map { QuestionOption(it) }, allowOther = other, multiSelect = multi, secret = secret)
    private fun notice(vararg items: QuestionItem) = Notice(kind = "question", sessionId = "s_1", title = "发版前检查", agent = "claude", question = Question("q1", items.toList()))

    private fun shown(): Notification? = shadowOf(nm).getNotification(notificationId("s_1"))
    private fun text(n: Notification?) = n?.extras?.getCharSequence(Notification.EXTRA_BIG_TEXT)?.toString()
    private fun buttons(n: Notification?) = n?.actions.orEmpty().map { it.title.toString() }

    /** What pressing a button sends the receiver, the system's typed words with it. */
    private fun press(a: Notification.Action, typed: String? = null): Intent {
        val i = Intent(shadowOf(a.actionIntent).savedIntent)
        if (typed != null) RemoteInput.addResultsToIntent(a.remoteInputs, i, Bundle().apply { putCharSequence(a.remoteInputs[0].resultKey, typed) })
        return i
    }

    private fun waitFor(what: String, done: () -> Boolean) {
        val until = System.currentTimeMillis() + 10_000
        while (!done()) {
            assertTrue("waited for $what; shown: ${text(shown())}", System.currentTimeMillis() < until)
            shadowOf(Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(100))
            Thread.sleep(10)
        }
    }

    @Test fun whatAQuestionOffers() {
        fun of(vararg i: QuestionItem) = noticeChoices(Question("q", i.toList()))
        assertEquals(listOf("甲", "乙", "丙"), of(item("甲", "乙", "丙"))!!.options)
        // Three buttons at most: with more, two and the reply, or its page.
        of(item("甲", "乙", "丙", other = true))!!.let { assertEquals(listOf("甲", "乙"), it.options); assertTrue(it.typed && it.more) }
        of(item("甲", "乙", other = true))!!.let { assertEquals(listOf("甲", "乙"), it.options); assertTrue(it.typed && !it.more) }
        of(item("甲", "乙", "丙", "丁"))!!.let { assertEquals(listOf("甲", "乙"), it.options); assertTrue(!it.typed && it.more) }
        of(item())!!.let { assertTrue(it.options.isEmpty() && it.typed) }
        assertNull(of(item("甲", "乙"), item("丙")))
        assertNull(of(item("甲", "乙", multi = true)))
        assertNull(of(item(secret = true)))
    }

    @Test fun itsButtonsAskForTheLockAndTheLockedScreenSaysNothing() {
        Push.ask(app, notice(item("合并", "先不", "再等等", other = true)))
        val n = shown()!!
        assertEquals("要合并吗？", text(n))
        assertEquals(listOf("合并", "先不", "回复"), buttons(n))
        assertTrue(n.actions.all { it.isAuthenticationRequired })
        assertEquals(1, n.actions.count { !it.remoteInputs.isNullOrEmpty() })
        // Only the one the system writes the words into can be written to.
        assertEquals(listOf(true, true, false), n.actions.map { it.actionIntent.isImmutable })
        assertEquals("有事需要你处理，打开 Aide 查看。", n.publicVersion.extras.getCharSequence(Notification.EXTRA_TEXT).toString())
        assertTrue(n.publicVersion.actions.isNullOrEmpty())

        assertEquals(Answer("i1", selected = listOf("合并")), pressed(press(n.actions[0]))!!.second)
        assertEquals(Answer("i1", selected = listOf("先不")), pressed(press(n.actions[1]))!!.second)
        pressed(press(n.actions[2], " 先跑一遍测试 "))!!.let { (asked, answer) ->
            assertEquals(notice(item("合并", "先不", "再等等", other = true)), asked)
            assertEquals(Answer("i1", text = "先跑一遍测试"), answer)
        }
        assertNull(pressed(press(n.actions[2], " "))!!.second)

        // More options than buttons and no words taken: the rest are on its page.
        Push.ask(app, notice(item("甲", "乙", "丙", "丁")))
        assertEquals(listOf("甲", "乙", "更多选项"), buttons(shown()))
        assertEquals("s_1", Push.target(shadowOf(shown()!!.actions[2].actionIntent).savedIntent)!!.session)
        Push.ask(app, notice(item("甲"), item("乙")))
        assertTrue(buttons(shown()).isEmpty())
    }

    @Test fun anAnswerWaitsForTheCoreThenGoes() {
        replies += refused("unavailable", "workstation is unreachable")
        replies += ok()
        val n = notice(item("合并", "先不"))
        Push.ask(app, n)
        // The process has just been started for it: no core yet.
        model.scope.launch { model.answerNotice(n, Answer("i1", selected = listOf("合并"))) }
        assertEquals("正在发送「合并」…", text(shown()))
        assertTrue(buttons(shown()).isEmpty())
        // Pressed again meanwhile, or told of by the Watch: nothing more.
        model.scope.launch { model.answerNotice(n, Answer("i1", selected = listOf("先不"))) }
        watchBrings(LiveNotices.Changes(listOf(n), emptyList()))
        assertEquals("正在发送「合并」…", text(shown()))
        started()
        waitFor("the answer sent") { shown() == null }
        assertEquals(2, sent.size) // the computer could not be reached at first
        assertTrue(sent[1], "\"q1\"" in sent[1] && "\"合并\"" in sent[1])
    }

    @Test fun oneNoLongerWaitingSaysSoInPlace() {
        replies += refused("failed_precondition", "question q1 is not waiting for an answer (answered, timed out, or its turn ended)")
        started()
        val n = notice(item("合并", "先不"))
        model.scope.launch { model.answerNotice(n, Answer("i1", selected = listOf("合并"))) }
        waitFor("its words") { text(shown()) == "这个问题已经处理过了" }
        assertTrue(buttons(shown()).isEmpty())
        // The Watch hears of it only now: what was just said stays.
        watchBrings(LiveNotices.Changes(emptyList(), listOf("s_1")))
        assertNotNull(shown())
        // The session's next question is told of, and taken back, as any.
        watchBrings(LiveNotices.Changes(listOf(n.copy(question = n.question!!.copy(questionId = "q2"))), emptyList()))
        assertEquals("要合并吗？", text(shown()))
        watchBrings(LiveNotices.Changes(emptyList(), listOf("s_1")))
        assertNull(shown())
    }

    /**
     * The same as a real core and machine have it (the e2e test TestAndroidAnswerFromNotice, recorded with
     * AIDE_ANDROID_NOTICE_RECORD): the session asking, and what answering once more is refused with.
     */
    @Test fun asTheCoreHasIt() {
        val text = System.getenv("AIDE_ANDROID_NOTICE_RECORD")?.let { java.io.File(it).readText() }
            ?: javaClass.classLoader!!.getResource("notice-answer-recorded.json")!!.readText()
        val doc = ConnectClient.json.parseToJsonElement(text).jsonObject
        val s = ConnectClient.json.decodeFromJsonElement(Session.serializer(), doc.getValue("asking"))
        val world = World(status = GetStatusResponse(initialized = true, relayConnected = true), sessions = mapOf(s.sessionId to s), watched = true)
        val n = LiveNotices().look(world, Instant.now()).show.single { it.kind == "question" }
        Push.ask(app, n)
        val id = notificationId(n.sessionId)
        assertEquals(listOf("red", "blue"), buttons(shadowOf(nm).getNotification(id)).take(2))
        val (asked, answer) = pressed(press(shadowOf(nm).getNotification(id).actions[1]))!!
        assertEquals(n, asked)
        assertEquals(listOf("blue"), answer!!.selected)

        replies += MockResponse().setResponseCode(400).setBody(doc.getValue("again").toString()).setHeader("Content-Type", "application/json")
        started()
        model.scope.launch { model.answerNotice(asked, answer) }
        waitFor("its words") { this.text(shadowOf(nm).getNotification(id)) == "这个问题已经处理过了" }
        assertEquals(1, sent.size)
    }

    @Test fun oneNotSentSaysWhyAndKeepsItsButtons() {
        replies += refused("permission_denied", "不归你回答")
        started()
        val n = notice(item("合并", "先不"))
        model.scope.launch { model.answerNotice(n, Answer("i1", selected = listOf("合并"))) }
        waitFor("its words") { text(shown()).orEmpty().startsWith("没发出去") }
        assertEquals("没发出去：不归你回答\n要合并吗？", text(shown()))
        assertEquals(listOf("合并", "先不"), buttons(shown()))
        assertFalse(sent.size > 1)
    }

    @Test fun aPhoneLoggedOutSaysSo() {
        val n = notice(item("合并", "先不"))
        set("_phase", Phase.Onboarding)
        model.scope.launch { model.answerNotice(n, Answer("i1", selected = listOf("合并"))) }
        waitFor("its words") { text(shown()).orEmpty().startsWith("没发出去：这台手机没有登录") }
        assertEquals(0, sent.size)
    }

    private fun watchBrings(c: LiveNotices.Changes) {
        AppModel::class.java.getDeclaredMethod("notify", LiveNotices.Changes::class.java).apply { isAccessible = true }.invoke(model, c)
    }
}
