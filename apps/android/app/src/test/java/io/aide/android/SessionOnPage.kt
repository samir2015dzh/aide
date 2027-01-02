package io.aide.android

import androidx.test.core.app.ApplicationProvider
import io.aide.android.api.AgentMessage
import io.aide.android.api.ConnectClient
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Machine
import io.aide.android.api.Session
import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionProgress
import io.aide.android.api.SessionSeen
import io.aide.android.api.SessionStatus
import io.aide.android.api.TurnCompleted
import io.aide.android.api.UserMessage
import io.aide.android.model.AppModel
import io.aide.android.model.World
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import java.time.Instant
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList

/** One session ("s1") for its page's tests: its events paged and streamed as a machine does, and the app's model on them. */
class SessionOnPage : AutoCloseable {
    private val server = MockWebServer()
    val log = CopyOnWriteArrayList<SessionEvent>()
    /** The parts asked for before a seq. */
    val earlier = CopyOnWriteArrayList<Long>()
    @Volatile var refuseEarlier = false
    /** Every other call, by its method, with what it asked; and what is answered to one, `{}` when nothing is set. */
    val calls = CopyOnWriteArrayList<Pair<String, JsonObject>>()
    val answers = ConcurrentHashMap<String, String>()
    val model: AppModel

    /** Each event a second after the one before, the last of them a minute ago unless at says when. */
    fun add(e: SessionEvent, at: Instant? = null) { log += e.copy(seq = log.size + 1L, ts = (at ?: Instant.now().minusSeconds(3_600 - log.size.toLong())).toString()) }
    fun asks(text: String, at: Instant? = null) = add(SessionEvent(userMessage = UserMessage(text, from = "owner")), at)
    fun says(text: String, at: Instant? = null) = add(SessionEvent(agentMessage = AgentMessage(text)), at)
    fun ends(turn: Int) = add(SessionEvent(turnCompleted = TurnCompleted(turn = turn)))

    init {
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.path.orEmpty()
                val body = request.body.readByteArray()
                fun field(json: String, name: String) = ConnectClient.json.parseToJsonElement(json).jsonObject[name]?.jsonPrimitive?.long ?: 0L
                fun json(e: SessionEvent) = ConnectClient.json.encodeToString(SessionEvent.serializer(), e)
                if (path.endsWith("ListSessionEvents")) {
                    val before = field(body.decodeToString(), "beforeSeq")
                    if (before > 0) earlier += before
                    if (before > 0 && refuseEarlier) return MockResponse().setResponseCode(503).setBody("""{"code":"unavailable","message":"no answer"}""")
                    val upTo = log.filter { before == 0L || it.seq < before }
                    val page = upTo.takeLast(field(body.decodeToString(), "limit").toInt())
                    return MockResponse().setBody("""{"events":[${page.joinToString(",", transform = ::json)}],"hasMoreBefore":${upTo.size > page.size}}""").setHeader("Content-Type", "application/json")
                }
                if (path.endsWith("StreamSessionEvents")) {
                    val after = field(body.drop(5).toByteArray().decodeToString(), "afterSeq")
                    val b = okio.Buffer()
                    fun env(flags: Int, json: String) { val bytes = json.encodeToByteArray(); b.writeByte(flags); b.writeInt(bytes.size); b.write(bytes) }
                    log.filter { it.seq > after }.forEach { env(0, json(it)) }
                    env(2, "{}")
                    return MockResponse().setBody(b).setHeader("Content-Type", "application/connect+json")
                }
                val method = path.substringAfterLast('/')
                runCatching { ConnectClient.json.parseToJsonElement(body.decodeToString()).jsonObject }.onSuccess { calls += method to it }
                return MockResponse().setBody(answers[method] ?: "{}").setHeader("Content-Type", "application/json")
            }
        }
        server.start()
        model = AppModel(ApplicationProvider.getApplicationContext())
        AppModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(model, LocalApi(server.port.toLong(), "t"))
        set("_foreground", true)
        set("_canPoll", true)
    }

    @Suppress("UNCHECKED_CAST")
    fun <T> set(flow: String, value: T) {
        (AppModel::class.java.getDeclaredField(flow).apply { isAccessible = true }.get(model) as MutableStateFlow<T>).value = value
    }

    /** seen: the turns seen on some device. */
    fun world(createdBy: String = "owner", seen: Int = 0) = set("_world", World(
        status = GetStatusResponse(initialized = true, relayConnected = true, account = "owner"),
        machines = listOf(Machine(machineId = "m1", machineName = "workstation", online = true)),
        sessions = mapOf("s1" to Session(
            sessionId = "s1", machineId = "m1", projectId = "p1", agent = "claude", title = "重构同步层", createdBy = createdBy, status = SessionStatus.IDLE,
            seen = SessionSeen(turns = seen), progress = SessionProgress(lastEventSeq = log.size.toLong()),
        )),
        watched = true,
    ))

    override fun close() = server.shutdown()
}
