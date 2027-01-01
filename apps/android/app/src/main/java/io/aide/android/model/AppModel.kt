package io.aide.android.model

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.os.Build
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import io.aide.android.api.ApiError
import io.aide.android.api.Answer
import io.aide.android.api.Device
import io.aide.android.api.GetLoginResponse
import io.aide.android.api.LocalApi
import io.aide.android.api.Notice as SessionNotice
import io.aide.android.api.Persona
import io.aide.android.api.QueryWorkRequest
import io.aide.android.api.QueryWorkResponse
import io.aide.android.api.ReadAttachmentResponse
import io.aide.android.api.RollbackPreview
import io.aide.android.api.RollbackSessionRequest
import io.aide.android.api.Session
import io.aide.android.api.SessionSeen
import io.aide.android.api.SessionStatus
import io.aide.android.api.SetLoginRequest
import io.aide.android.api.UpdateAgentResponse
import io.aide.android.api.UpdateMachineResponse
import io.aide.android.api.listWakeRequests
import io.aide.android.api.listWakes
import io.aide.android.connection.ConnectionService
import io.aide.android.connection.Keepalive
import io.aide.android.connection.Link
import io.aide.android.connection.link
import io.aide.android.aidecore.Aidecore
import io.aide.android.push.AnswerState
import io.aide.android.push.LiveNotices
import io.aide.android.push.NoticeTarget
import io.aide.android.push.Push
import io.aide.android.push.Shown
import io.aide.android.push.roomInView
import io.aide.android.push.roomNotices
import io.aide.android.push.show
import io.aide.android.ui.t
import io.aide.android.update.Updater
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.time.Instant

/**
 * The state the screens read, and every action: the owner role in this
 * process (the shared core), followed through one Watch while the app
 * is in front, or while the connection service keeps it in the background
 * (connection/ConnectionService.kt, on unless the person turned it off).
 * Otherwise in the background the core pauses (no relay), as on the
 * iPhone, and the app syncs when it comes back to the front. What the
 * Watch brings that needs the person is notified (push/LiveNotices.kt).
 */
class AppModel(private val context: Context) {
    enum class Phase { Starting, Failed, Onboarding, Ready }

    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    private val _phase = MutableStateFlow(Phase.Starting)
    val phase = _phase.asStateFlow()
    private val _world = MutableStateFlow(World())
    val world = _world.asStateFlow()
    private val _foreground = MutableStateFlow(false)
    val foreground = _foreground.asStateFlow()
    private val _messages = MutableSharedFlow<Notice>(extraBufferCapacity = 8)
    val messages = _messages.asSharedFlow()
    /** Fires on network restore, WiFi/cellular switch, or Watch reconnect so SessionFeed wakes immediately (工单 #115). */
    private val _reconnectPulse = MutableSharedFlow<Unit>(extraBufferCapacity = 4)
    val reconnectPulse = _reconnectPulse.asSharedFlow()
    /** Persistent per-session event cache directory for kill/relaunch catch-up (工单 #115). */
    val sessionEventsDir: File = File(context.filesDir, "session_events")
    private val outboxFile: File = File(context.filesDir, "outbox.json")
    /** Read off the main thread when the app starts (start), before any page can enqueue. */
    private val _outbox = MutableStateFlow(OutboxState())
    val outbox = _outbox.asStateFlow()
    /** The queued messages whose files are in memory only (too large to keep), or null when the queue could not be written at all. */
    private val _outboxMemoryOnly = MutableStateFlow<Set<String>?>(emptySet())
    val outboxMemoryOnly = _outboxMemoryOnly.asStateFlow()
    private val flushingSessions = mutableSetOf<String>()
    private var outboxRetryJob: Job? = null
    private var outboxSaveJob: Job? = null
    private var outboxDirty = false
    private var outboxLoaded = false
    /** One write of the queue at a time, in order. */
    private val outboxWrites = Dispatchers.IO.limitedParallelism(1)
    /** The account the kept queue and conversations belong to (its owner id; "" for none), as last seen. */
    private val conversationsOwnerFile: File = File(context.filesDir, "conversations_owner")
    private var conversationsOwner: String? = null
    /** Changes each time the kept conversations are forgotten: a page opened before writes none of its cache after. */
    @Volatile var conversationsEpoch = 0
        private set
    var startError: String? = null
        private set

    @Volatile var api: LocalApi? = null
        private set
    private var apiPort: Long = 0L
    private var apiToken: String = ""
    private var watching: Job? = null

    val keepalive = Keepalive(context)
    /** The app's own updates, from the latest release (Settings › This phone). */
    val updates = Updater(context, scope)
    /** The connection service holds the core up in the background. */
    private val _kept = MutableStateFlow(false)
    /** Answers on their way from a notification, by question: they hold the core up until they went, and nothing else is told of them. */
    private val answering = mutableSetOf<String>()
    /** Sessions whose notification says its question was taken care of. */
    private val saidGone = mutableSetOf<String>()
    /** The core follows the relay and the Watch runs: in front, or kept, AFTER Aidecore.resume() completes. */
    private val _active = MutableStateFlow(false)
    val active = _active.asStateFlow()
    /** True while UI streams/pollers may talk to the local core: true before start() (unit tests), otherwise foreground AND after Aidecore.resume(). */
    private val _canPoll = MutableStateFlow(true)
    private var wantActive = false
    private val _online = MutableStateFlow(false)
    /** The relay connection as the app shows it. */
    val link = combine(_active, _online, _world) { a, on, w -> link(a, on, w.status.relayConnected) }
        .stateIn(scope, SharingStarted.Eagerly, Link.Disconnected)
    private val live = LiveNotices()
    // Resume and Pause in the order asked: the app's front and the service both ask.
    private val coreCalls = Dispatchers.IO.limitedParallelism(1)

    fun start() {
        _canPoll.value = false
        scope.launch {
            val (loaded, owner) = withContext(Dispatchers.IO) {
                OutboxCodec.recoverOnBoot(OutboxCodec.load(outboxFile)) to
                    runCatching { if (conversationsOwnerFile.exists()) conversationsOwnerFile.readText() else null }.getOrNull()
            }
            _outbox.value = loaded
            conversationsOwner = owner
            outboxLoaded = true
            try {
                val dir = File(context.filesDir, "aide").apply { mkdirs() }
                val info = withContext(Dispatchers.IO) { Aidecore.start(dir.absolutePath) }
                apiPort = info.port
                apiToken = info.token
                api = LocalApi(info.port, info.token)
            } catch (e: Exception) {
                startError = humanError(e)
                _phase.value = Phase.Failed
                return@launch
            }
            refreshStatus()
            ProcessLifecycleOwner.get().lifecycle.addObserver(object : DefaultLifecycleObserver {
                override fun onStart(owner: LifecycleOwner) = foreground()
                override fun onStop(owner: LifecycleOwner) = background()
            })
            watchNetwork()
            follow() // the connection service may have started first (the system restarted it)
            scope.launch { keepConnected() }
            // Persist boot-recovered outbox and flush any messages queued before process kill (工单 #115).
            scheduleOutboxSave()
            flushOutbox()
        }
    }

    private fun foreground() {
        _foreground.value = true
        if (_active.value) _canPoll.value = true
        follow()
    }

    private fun background() {
        _foreground.value = false
        _canPoll.value = false
        follow()
    }

    /** The connection service started (true) or ended (false). */
    fun keep(on: Boolean) {
        _kept.value = on
        follow()
    }

    /** The core runs and the Watch follows it while the app is in front or kept, or an answer goes from a notification; else both pause. */
    private fun follow() {
        if (api == null) return // not started: start() follows once it is
        val want = _foreground.value || _kept.value || answering.isNotEmpty()
        val wasWant = wantActive
        wantActive = want
        if (want) {
            scope.launch {
                withContext(coreCalls) {
                    Aidecore.resume()
                    val p = Aidecore.port()
                    if (p > 0L && p != apiPort && apiToken.isNotEmpty()) {
                        apiPort = p
                        api = LocalApi(p, apiToken)
                    }
                }
                if (!wantActive) return@launch
                _active.value = true
                _canPoll.value = _foreground.value
                _reconnectPulse.tryEmit(Unit)
                flushOutbox()
                if (watching?.isActive != true) watching = scope.launch { watch() }
            }
        } else if (wasWant || _active.value) {
            _active.value = false
            _canPoll.value = false
            watching?.cancel()
            watching = null
            scope.launch(coreCalls) { Aidecore.pause() }
        }
    }

    /**
     * The connection service runs while the owner role is set up and the
     * person keeps it on; it is started from the front (Android 12+ allows
     * it then), and after that the system keeps it or restarts it.
     */
    private suspend fun keepConnected() {
        combine(phase, keepalive.enabled, foreground) { p, on, fg -> Triple(p, on, fg) }.collect { (p, on, fg) ->
            when {
                p == Phase.Ready && on && fg -> ConnectionService.start(context)
                !on || p == Phase.Onboarding || p == Phase.Failed -> ConnectionService.stop(context)
            }
        }
    }

    /** The world while in front or kept: the first message, then each change; again after an error. */
    private suspend fun watch() = coroutineScope {
        if (api == null) return@coroutineScope
        // Doorbells waiting on the owner (工单 #228, #229).
        launch {
            while (true) {
                _active.first { it }
                refreshDoorbells()
                delay(20_000)
            }
        }
        // Notices that fall due with nothing changing (a question held back for a desktop: LiveNotices).
        launch {
            while (true) {
                delay(10_000)
                if (_world.value.watched) notify(live.look(_world.value))
            }
        }
        while (true) {
            _active.first { it }
            val curApi = api ?: return@coroutineScope
            try {
                curApi.watch().collect { r ->
                    val roomsBefore = _world.value.rooms
                    val wasWatched = _world.value.watched
                    val wasRelay = _world.value.status.relayConnected
                    _world.value = _world.value.apply(r)
                    if (!wasRelay && _world.value.status.relayConnected) {
                        doorbellsRetryAtMs = 0L
                        doorbellsDisabledVersion = ""
                        _reconnectPulse.tryEmit(Unit)
                        flushOutbox()
                    }
                    // A room with more the owner has not read tells of it (G2-b/c), as the machines' status brings it;
                    // not what was unread before the first look.
                    if (wasWatched) roomNotices(roomsBefore, _world.value.rooms, roomInView(roomOpen, _foreground.value)).forEach { Push.notify(context, show(it)) }
                    if (r.status != null) {
                        phaseFor(r.status.initialized, r.status.removed, r.status.signedOut)
                        guardLocalConversations(r.status)
                    }
                    if (_world.value.watched) notify(live.look(_world.value))
                }
            } catch (e: ApiError) {
                // The core ended the watch (a profile changed, a watcher behind): watch again.
            }
            delay(500)
        }
    }

    /** A file a session keeps (ReadAttachment, 工单 #156); null when the machine has none, can't be reached, or is too old to say. */
    suspend fun readAttachment(sessionId: String, sha256: String, path: String): ReadAttachmentResponse? {
        val api = api ?: return null
        return try {
            api.readAttachment(sessionId, sha256, path)
        } catch (e: ApiError) {
            null
        }
    }

    /** The work over a range (QueryWork, 工单 #142); null when the core cannot be asked now (the card keeps what it had). */
    suspend fun queryWork(req: QueryWorkRequest): QueryWorkResponse? {
        val api = api ?: return null
        return try {
            api.queryWork(req)
        } catch (e: ApiError) {
            null
        }
    }

    suspend fun refreshStatus() {
        val api = api ?: return
        try {
            val st = api.status()
            _world.value = _world.value.copy(status = st)
            phaseFor(st.initialized, st.removed, st.signedOut)
            guardLocalConversations(st)
        } catch (e: ApiError) {
            if (_phase.value == Phase.Starting) {
                delay(300)
                refreshStatus()
            }
        }
    }

    private fun phaseFor(initialized: Boolean, removed: Boolean, signedOut: Boolean = false) {
        _phase.value = if (initialized && !removed && !signedOut) Phase.Ready else Phase.Onboarding
    }

    /** Notices from the Watch, shown as notifications. */
    private fun notify(c: LiveNotices.Changes) {
        // One that says its question was taken care of stays: the Watch may hear of that only after.
        (c.withdraw - saidGone).forEach { Push.withdraw(context, it) }
        saidGone -= c.withdraw.toSet()
        c.show.forEach { n ->
            saidGone -= n.sessionId
            if (n.kind != "question") Push.notify(context, show(n))
            else if (n.question?.questionId !in answering) Push.ask(context, n)
        }
    }

    /**
     * Answers n's question from its notification, which says how it goes: on its way; gone from the list, once sent; not
     * sent, and why, its buttons still there. The app's process may have been started for this alone.
     */
    suspend fun answerNotice(n: SessionNotice, answer: Answer) {
        val q = n.question ?: return
        if (!answering.add(q.questionId)) return
        Push.ask(context, n, AnswerState.Sending(answer.selected.firstOrNull() ?: answer.text))
        // Allowed from a notification's button: it keeps the process up after the receiver's time is over, as in front.
        if (!_kept.value && keepalive.enabled.value) ConnectionService.start(context)
        var end: AnswerState? = AnswerState.Failed(t("couldn’t connect", "没连上"))
        try {
            if (!_active.value) follow()
            withTimeoutOrNull(ANSWER_WITHIN_MS) { deliver(n.sessionId, q.questionId, answer) { end = it } }
        } finally {
            answering -= q.questionId
            if (!_foreground.value && !_kept.value) follow()
        }
        if (end == null) return Push.withdraw(context, n.sessionId)
        if (end == AnswerState.Gone) saidGone += n.sessionId
        Push.ask(context, n, end!!)
    }

    /**
     * Sends an answer once connected, and again while the computer can't be reached; state hears how it stands, null
     * once it went. The machine takes it for that very question alone: one answered elsewhere, timed out or replaced by
     * another is refused, with no reason key (the core's own refusals have one).
     */
    private suspend fun deliver(sessionId: String, questionId: String, answer: Answer, state: (AnswerState?) -> Unit) {
        when (_phase.first { it != Phase.Starting }) {
            Phase.Failed -> return state(AnswerState.Failed(startError.orEmpty()))
            Phase.Onboarding -> return state(AnswerState.Failed(t("this phone is not logged in", "这台手机没有登录")))
            else -> _active.first { it }
        }
        while (true) {
            try {
                api!!.answer(sessionId, questionId, listOf(answer), decline = false)?.let { replace(it) }
                return state(null)
            } catch (e: Exception) {
                if (e is ApiError && e.code in setOf("failed_precondition", "not_found") && e.reason.isEmpty()) return state(AnswerState.Gone)
                state(AnswerState.Failed(humanError(e)))
                if (e is ApiError && e.code in setOf("invalid_argument", "permission_denied", "unimplemented")) return
            }
            delay(700)
        }
    }

    /** Wi-Fi to cellular, offline recovery and back: the core connects again at once (serialized on coreCalls). */
    private fun watchNetwork() {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return
        var lastNetwork: Network? = cm.activeNetwork
        var lostNetwork = lastNetwork == null
        _online.value = lastNetwork != null
        cm.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                val switchedOrRecovered = lostNetwork || (lastNetwork != null && lastNetwork != network)
                lastNetwork = network
                lostNetwork = false
                _online.value = true
                if (switchedOrRecovered) {
                    scope.launch(coreCalls) { Aidecore.networkChanged() }
                }
                _reconnectPulse.tryEmit(Unit)
                flushOutbox()
            }

            override fun onLost(network: Network) {
                if (network == lastNetwork) {
                    lostNetwork = true
                    _online.value = false
                }
            }

            override fun onLinkPropertiesChanged(network: Network, lp: LinkProperties) {
                if (network == lastNetwork) {
                    scope.launch(coreCalls) { Aidecore.pathChanged() }
                    _reconnectPulse.tryEmit(Unit)
                    flushOutbox()
                }
            }
        })
    }

    // Doorbells (工单 #228, #229): the ones the owner's agents asked for and the owner's own, asked of the core every
    // 20 s while the app is in front (the watch doesn't carry them); an Unimplemented answer backs off and retries
    // once the relay reconnects or the version changes. A new request is told once as a notification.
    private val _doorbells = MutableStateFlow(Doorbells())
    val doorbells = _doorbells.asStateFlow()
    private var doorbellsRetryAtMs = 0L
    private var doorbellsDisabledVersion = ""
    private val wakeTold = mutableSetOf<String>()
    /** What the Claude app's session pages read (工单 #251), the last few opened, by machine and session. */
    private val claudeReads = object : LinkedHashMap<String, ClaudeRead>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ClaudeRead>) = size > 8
    }

    /** What was read of one of the Claude app's sessions while the app runs: opened again, it reads on from there. */
    fun claudeRead(machineId: String, sessionId: String): ClaudeRead =
        synchronized(claudeReads) { claudeReads.getOrPut("$machineId/$sessionId") { ClaudeRead() } }

    /** A doorbell's approval, open: from a link (aide://wake?code=…), a notification, or Needs You. */
    data class WakeOpen(val code: String = "", val requestId: String = "")
    private val _wakeOpen = MutableStateFlow<WakeOpen?>(null)
    val wakeOpen = _wakeOpen.asStateFlow()

    fun openWake(code: String = "", requestId: String = "") {
        _wakeOpen.value = WakeOpen(code, requestId)
    }

    fun closeWake() {
        _wakeOpen.value = null
        doorbellsRetryAtMs = 0L
        scope.launch { refreshDoorbells() }
    }

    suspend fun refreshDoorbells() {
        val api = api ?: return
        val status = _world.value.status
        if (!status.initialized || status.signedOut || status.removed) return
        if (doorbellsRetryAtMs > 0L && System.currentTimeMillis() < doorbellsRetryAtMs && status.version == doorbellsDisabledVersion) return
        try {
            val d = Doorbells(api.listWakeRequests().requests, api.listWakes().wakes)
            doorbellsRetryAtMs = 0L
            doorbellsDisabledVersion = ""
            _doorbells.value = d
            for (r in d.requests) {
                if (!wakeTold.add(r.requestId)) continue
                Push.notify(context, Shown(
                    t("${wakeWho(_world.value.clients, r.clientId, r.name)} asks for a doorbell", "${wakeWho(_world.value.clients, r.clientId, r.name)} 请求设置门铃"),
                    t("Check its webhook and approve it, so Aide wakes it when messages arrive.", "核对它的 webhook 并批准，有消息时 Aide 就会叫醒它。"),
                    "wake-${r.requestId}", NoticeTarget(wake = r.requestId), urgent = true,
                ))
            }
        } catch (e: ApiError) {
            if (e.code == "unimplemented") {
                doorbellsDisabledVersion = status.version
                doorbellsRetryAtMs = System.currentTimeMillis() + 5 * 60_000L
            }
        }
    }

    private val _opening = MutableStateFlow<NoticeTarget?>(null)
    /** What a notification tapped opens, until the screens took it (opened). */
    val opening = _opening.asStateFlow()

    fun open(target: NoticeTarget) {
        if (target.wake.isNotEmpty()) {
            openWake(requestId = target.wake)
            return
        }
        _opening.value = target
    }

    fun opened() {
        _opening.value = null
    }

    private val _toSettings = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    /** The Settings tab asked for, as a notice's action does (工单 #288: a new version's Update). */
    val toSettings = _toSettings.asSharedFlow()

    fun openSettings() {
        _toSettings.tryEmit(Unit)
    }

    /**
     * Where what is said goes (工单 #61, the owner's rule: "a message shows on the screen whose action made it"): the
     * page open on top has its own place to say it (PageFeedback), registered while it shows; with none, the tabs'.
     */
    private val sinks = mutableListOf<(Notice) -> Unit>()

    fun pushSink(f: (Notice) -> Unit) {
        sinks += f
    }

    fun popSink(f: (Notice) -> Unit) {
        sinks.remove(f)
    }

    fun say(text: String) = say(Notice(text))

    fun say(n: Notice) {
        sinks.lastOrNull()?.invoke(n) ?: _messages.tryEmit(n)
    }

    private inline fun <T> report(block: () -> T): T? = try {
        block()
    } catch (e: Exception) {
        say(humanError(e))
        null
    }

    // Logging in and setting up (docs/accounts.md): the server signs this
    // phone in at once; nothing is approved elsewhere, compared or signed here.

    val deviceLabel: String get() = listOf(Build.MANUFACTURER.replaceFirstChar { it.uppercase() }, Build.MODEL).distinct().joinToString(" ")

    /** What this device logs in as, for its face on the owner's devices (工单 #100): a tablet says so. */
    val devicePlatform: String get() = devicePlatform(context.resources.configuration.smallestScreenWidthDp)

    /** Logs in to the owner's server with the account and password. Returns what went wrong, or null. */
    suspend fun logIn(server: String, account: String, password: String): String? = onboard {
        it.logIn(server, account.trim(), password, deviceLabel, devicePlatform)
    }

    /** Sets a new server up with the setup code it printed, keeping this account and password, and logs in to it. */
    suspend fun setUp(server: String, setupCode: String, account: String, password: String): String? = onboard {
        it.setup(server, setupCode.trim(), account.trim(), password, deviceLabel, devicePlatform)
    }

    /** Signs a previously signed-out profile back in using its kept device key (or transitions to removed). */
    suspend fun signIn(): String? {
        val api = api ?: return t("Aide’s core is not running.", "Aide 的核心没有运行。")
        return try {
            api.signIn()
            refreshStatus()
            null
        } catch (e: ApiError) {
            loginError(e)
        }
    }

    /** Switches to a fresh empty profile so the user can sign in to another account. */
    suspend fun addProfile(): String? {
        val api = api ?: return t("Aide’s core is not running.", "Aide 的核心没有运行。")
        return try {
            api.addProfile()
            refreshStatus()
            null
        } catch (e: ApiError) {
            humanError(e)
        }
    }

    private suspend fun onboard(call: suspend (LocalApi) -> Unit): String? {
        val api = api ?: return t("Aide’s core is not running.", "Aide 的核心没有运行。")
        return try {
            // Signed out by another device: forget that owner first, so that this phone can log in again.
            if (_world.value.status.removed) api.leave()
            call(api)
            refreshStatus()
            null
        } catch (e: ApiError) {
            loginError(e)
        }
    }

    // The account and the devices (Settings).

    /** The account as the server keeps it; null when it can't be read now (said). */
    suspend fun login(): GetLoginResponse? = report { api!!.getLogin() }

    /**
     * Changes the account's name or password, or turns logging in off or
     * on, with the current password. Returns how many devices and agents a
     * new password signed out, or null when it failed (failed says why).
     */
    suspend fun setLogin(req: SetLoginRequest, failed: (String) -> Unit): Int? {
        val api = api ?: return null
        return try {
            api.setLogin(req).signedOut.also { refreshStatus() }
        } catch (e: ApiError) {
            failed(loginError(e))
            null
        }
    }

    /** Signs another device out; its own machine goes with it, Her's data there erased first if asked. */
    suspend fun removeDevice(d: Device, eraseHer: Boolean): Boolean = report {
        api!!.removeDevice(d.keyId, eraseHer)
        val w = _world.value
        _world.value = w.copy(devices = w.devices.filter { it.keyId != d.keyId })
        true
    } ?: false

    /** The devices again, from the server (the Watch brings their changes too). */
    suspend fun refreshDevices() {
        val api = api ?: return
        runCatching { api.listDevices() }.getOrNull()?.let { _world.value = _world.value.copy(devices = it.devices) }
    }

    // Sessions.

    /** goOn: asked once it is answered whether the page goes on to another session, which then says so itself. */
    suspend fun answer(s: Session, answers: List<Answer>, decline: Boolean, goOn: () -> Boolean = { false }): Boolean {
        val q = s.progress?.pendingQuestion ?: return false
        return report {
            api!!.answer(s.sessionId, q.questionId, answers, decline)?.let { replace(it) }
            if (!goOn()) say(if (decline) t("Told it to decide by itself", "已让它自己决定") else t("Answered; ${agentTitle(s.agent)} is working again", "已回答，${agentTitle(s.agent)} 继续工作"))
            true
        } ?: false
    }

    /** The owner opened a session's page: every device hears of it through its machine (docs/session-states.md §7). */
    suspend fun markSeen(s: Session) {
        val api = api ?: return
        runCatching { api.markSeen(s.sessionId) }.getOrNull()?.let { replace(it) }
    }

    /** The last event of a session its page showed on this phone while in front of the owner; 0 when it never was. */
    fun readUpTo(sessionId: String): Long = conversations.getLong("read:$sessionId", 0L)
    fun readUpTo(sessionId: String, seq: Long) { if (seq != readUpTo(sessionId)) conversations.edit().putLong("read:$sessionId", seq).apply() }

    /** Keeps a session's draft on its machine (工单 #296): the session as it kept it, or null (offline, or a machine that keeps none). */
    suspend fun setSessionDraft(sessionId: String, text: String): Session? {
        val api = api ?: return null
        return runCatching { api.setSessionDraft(sessionId, text) }.getOrNull()?.also { replace(it) }
    }

    suspend fun interrupt(s: Session) {
        report { api!!.interrupt(s.sessionId)?.let { replace(it) } }
    }

    /** Stops a background session by ID (e.g. from SilentBurnAlert, 工单 #215), clearing its burn alert once stopped. */
    suspend fun interruptSessionId(sessionId: String): Boolean = report {
        api!!.interruptSession(sessionId)?.let { replace(it) }
        val w = _world.value
        _world.value = w.copy(
            machines = w.machines.map { m ->
                val st = m.status ?: return@map m
                if (st.silentBurns.none { it.sessionId == sessionId }) m
                else m.copy(status = st.copy(silentBurns = st.silentBurns.filterNot { it.sessionId == sessionId }))
            },
        )
        true
    } ?: false

    /**
     * Signs Claude Code in on that machine (工单 #51); with code, gives the sign-in under way the code its address's page
     * showed (工单 #118: the address is opened on any device, this phone too).
     */
    suspend fun startAgentLogin(machineId: String, agent: String, cancel: Boolean = false, code: String = "", relogin: Boolean = false) {
        report { api!!.startAgentLogin(machineId, agent, cancel, code, relogin) }
    }

    suspend fun recheck(machineId: String) {
        report { api!!.checkAgents(machineId = machineId, rescanHidden = true, onPurpose = true) }
    }

    /** Refreshes a single coding agent synchronously on purpose (工单 #217); returns null on success, or the failure detail. */
    suspend fun refreshAgentUsage(machineId: String, agent: String): String? = try {
        api!!.checkAgents(machineId = machineId, onPurpose = true, agent = agent)
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /** Toggles the startup workspace snapshot & behavior guidance pack for an agent (工单 #209). */
    /**
     * What a coding agent's new sessions on a machine run with when none is chosen (工单 #220): the same record the
     * desktop's settings set, kept on the machine. Once aided has it, the page shows it at once (read back from the
     * world, which the next status confirms). True once set.
     */
    suspend fun setAgentDefaults(machineId: String, defaults: io.aide.android.api.AgentDefaults): Boolean = report {
        api!!.setAgentDefaults(machineId, defaults)
        val w = _world.value
        _world.value = w.copy(
            machines = w.machines.map { m ->
                if (m.machineId != machineId || m.status == null) m
                else m.copy(status = m.status.copy(agents = m.status.agents.map { a -> if (a.name == defaults.agent) a.copy(defaults = defaults) else a }))
            },
        )
        true
    } ?: false

    /**
     * A coding agent's automatic quota warm-up on a machine (工单 #222), as the desktop's settings set it, shown at once;
     * how it then stands there (waiting for a reading, the next reset) comes with the machine's next status. Null once
     * set; else why not, said where it was set.
     */
    suspend fun setAgentQuotaWarmup(machineId: String, agent: String, enabled: Boolean, onReset: Boolean, dailyTimes: List<String>): String? = try {
        api!!.setAgentQuotaWarmup(io.aide.android.api.SetAgentQuotaWarmupRequest(machineId, agent, enabled, onReset, dailyTimes))
        val w = _world.value
        _world.value = w.copy(
            machines = w.machines.map { m ->
                if (m.machineId != machineId || m.status == null) m
                else m.copy(status = m.status.copy(agents = m.status.agents.map { a ->
                    if (a.name != agent) a
                    else a.copy(quotaWarmup = (a.quotaWarmup ?: io.aide.android.api.QuotaWarmup()).copy(enabled = enabled, onReset = onReset, dailyTimes = dailyTimes.sorted()))
                }))
            },
        )
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /**
     * An agent's quota recovery policy on a machine, read for its switch (工单 #293 跟进): as its machine has it, every
     * field; fails with why it can't be read (offline, or not the owner's to read).
     */
    suspend fun quotaRecoveryPolicy(machineId: String, agent: String): Result<kotlinx.serialization.json.JsonObject> = try {
        Result.success(api!!.quotaRecoveryPolicy(machineId, agent) ?: kotlinx.serialization.json.JsonObject(emptyMap()))
    } catch (e: Exception) {
        if (e is kotlinx.coroutines.CancellationException) throw e
        Result.failure(e)
    }

    /**
     * Turns an agent's auto-resume after its quota resets on or off (工单 #293 跟进), the policy read (read) going back
     * with only that changed, as the desktop's settings set it; the machine's status says it at once, so a failure card
     * stops saying it is off. The policy as the machine then keeps it, or why it wasn't set.
     */
    suspend fun setAutoResume(machineId: String, agent: String, read: kotlinx.serialization.json.JsonObject, on: Boolean): Result<kotlinx.serialization.json.JsonObject> = try {
        val asked = withAutoResume(read, agent, on)
        val kept = api!!.setQuotaRecoveryPolicy(machineId, asked) ?: asked
        val w = _world.value
        _world.value = w.copy(
            machines = w.machines.map { m ->
                if (m.machineId != machineId || m.status == null) m
                else m.copy(status = m.status.copy(agents = m.status.agents.map { a ->
                    if (a.name != agent) a else a.copy(quotaRecovery = (a.quotaRecovery ?: io.aide.android.api.QuotaRecoveryPolicy()).copy(autoResumeOnReset = autoResumeOf(kept)))
                }))
            },
        )
        Result.success(kept)
    } catch (e: Exception) {
        if (e is kotlinx.coroutines.CancellationException) throw e
        Result.failure(e)
    }

    suspend fun setAgentKickoffPack(machineId: String, agent: String, enabled: Boolean): Boolean = report {
        api!!.setAgentKickoffPack(machineId, agent, enabled)
        val w = _world.value
        _world.value = w.copy(
            machines = w.machines.map { m ->
                if (m.machineId != machineId || m.status == null) m
                else m.copy(status = m.status.copy(agents = m.status.agents.map { a -> if (a.name == agent) a.copy(kickoffPack = enabled) else a }))
            },
        )
        true
    } ?: false

    /** What waits at the post office for an away host, by room id; empty when it can't be read now. */
    suspend fun roomWaiting(machineId: String): Map<String, Int> = runCatching { api!!.listRoomWaiting(machineId).rooms.associate { it.roomId to it.messages } }.getOrDefault(emptyMap())

    /** The conversation chosen for each bot on this phone (工单 #67 rule 1): a session id, or "new". */
    private val conversations = context.getSharedPreferences("conversations", Context.MODE_PRIVATE)

    fun chosenConversation(botKey: String): String? = conversations.getString(botKey, null)

    fun chooseConversation(botKey: String, v: String) {
        conversations.edit().putString(botKey, v).apply()
    }

    /** Whether its own sessions are folded open on a bot's page, kept on this phone. */
    fun ownShown(botKey: String): Boolean = conversations.getBoolean("own:$botKey", false)
    fun showOwn(botKey: String, open: Boolean) = conversations.edit().putBoolean("own:$botKey", open).apply()

    /** The direct room with a personal agent; null when it can't be had, why given to failed, for its own page to say (工单 #61). */
    suspend fun openDirectRoomOr(clientId: String, failed: (String) -> Unit): io.aide.android.api.Room? = try {
        api!!.openDirectRoom(clientId).room
    } catch (e: Exception) {
        failed(humanError(e))
        null
    }

    /** Says something in a room; null when it failed, why given to failed (said in the box it was written in, 工单 #61). */
    suspend fun postRoomMessageOr(room: io.aide.android.api.Room, text: String, key: String, failed: (String) -> Unit, mentions: List<String> = emptyList(), lightChat: Boolean = false): io.aide.android.api.RoomMessage? = try {
        api!!.postRoomMessage(room.hostMachineId, room.roomId, text, key, mentions, lightChat)
    } catch (e: Exception) {
        failed(humanError(e))
        null
    }

    private val resendKeys = mutableMapOf<String, String>()

    /**
     * The owner's message that did not reach someone, sent again in its place (工单 #233): the same message back (or, from
     * a machine before that, a new one with its words); null when it could not be asked, why given to failed.
     */
    suspend fun resendRoomMessageOr(room: io.aide.android.api.Room, m: io.aide.android.api.RoomMessage, failed: (String) -> Unit): io.aide.android.api.RoomMessage? {
        val rkKey = "${room.roomId}:${m.messageId}"
        val key = resendKeys.getOrPut(rkKey) { java.util.UUID.randomUUID().toString() }
        return try {
            val res = api!!.resendRoomMessage(room.hostMachineId, room.roomId, m, key)
            resendKeys.remove(rkKey)
            res
        } catch (e: Exception) {
            failed(humanError(e))
            null
        }
    }

    /** Takes back the owner's message that reached nobody (工单 #233); null, or why not. */
    suspend fun deleteRoomMessage(room: io.aide.android.api.Room, messageId: String): String? = try {
        api!!.deleteRoomMessage(room.hostMachineId, room.roomId, messageId)
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /** The direct room with a personal agent (ROOMS-DESIGN, G2-a); null, said, when it can't be had. */
    suspend fun openDirectRoom(clientId: String): io.aide.android.api.Room? = report { api!!.openDirectRoom(clientId).room }
    /** A room's messages, quietly: null when they can't be read now. */
    suspend fun roomMessages(room: io.aide.android.api.Room): List<io.aide.android.api.RoomMessage>? = runCatching { api!!.listRoomMessages(room.hostMachineId, room.roomId).messages }.getOrNull()
    suspend fun postRoomMessage(room: io.aide.android.api.Room, text: String, key: String, mentions: List<String> = emptyList(), lightChat: Boolean = false): io.aide.android.api.RoomMessage? = report { api!!.postRoomMessage(room.hostMachineId, room.roomId, text, key, mentions, lightChat) }

    /** The room whose page is open: what comes in there is read, not told of. */
    var roomOpen: String = ""
    /** A room as its host has it now, with its messages; null when it can't be read now. */
    suspend fun readRoom(machineId: String, roomId: String): io.aide.android.api.ListRoomMessagesResponse? = runCatching { api!!.listRoomMessages(machineId, roomId) }.getOrNull()
    suspend fun createRoom(req: io.aide.android.api.CreateRoomRequest): io.aide.android.api.Room? = report { api!!.createRoom(req) }
    /** Whether the members picked for a room can be reached now, asked for real (工单 #159); null when it couldn't be asked (said so). */
    suspend fun checkRoomMembers(members: List<io.aide.android.api.CreateRoomMember>): List<io.aide.android.api.RoomMemberCheck>? = report { api!!.checkRoomMembers(members).members }
    suspend fun updateRoom(machineId: String, patch: io.aide.android.api.RoomPatch): io.aide.android.api.Room? = report { api!!.updateRoom(machineId, patch) }
    suspend fun stopRoom(machineId: String, roomId: String): io.aide.android.api.Room? = report { api!!.stopRoom(machineId, roomId) }
    suspend fun pauseRoom(machineId: String, roomId: String): io.aide.android.api.Room? = report { api!!.pauseRoom(machineId, roomId) }
    suspend fun resumeRoom(machineId: String, roomId: String): io.aide.android.api.Room? = report { api!!.resumeRoom(machineId, roomId) }
    suspend fun revealIndependentRound(machineId: String, roomId: String): io.aide.android.api.Room? = report { api!!.revealIndependentRound(machineId, roomId) }
    suspend fun markRoomSeen(machineId: String, roomId: String) {
        runCatching { api!!.markRoomSeen(machineId, roomId) }
    }
    suspend fun restartSession(sessionId: String): io.aide.android.api.RestartSessionResponse? = report { api!!.restartSession(sessionId) }
    suspend fun forwardSessionMessage(req: io.aide.android.api.ForwardSessionMessageRequest): io.aide.android.api.ForwardSessionMessageResponse? = report { api!!.forwardSessionMessage(req) }

    /** Forwarding, why it failed handed back (工单 #288): said in its sheet, where the page's notices would be under the scrim. */
    suspend fun forwardSessionMessageOrWhy(req: io.aide.android.api.ForwardSessionMessageRequest): Pair<io.aide.android.api.ForwardSessionMessageResponse?, String?> = try {
        api!!.forwardSessionMessage(req) to null
    } catch (e: Exception) {
        null to humanError(e)
    }
    /** A session's changes, or why they can't be read (工单 #314): said in their sheet, where the page's notices would be under the scrim. */
    suspend fun getDiffOrWhy(s: Session, turn: Int = 0, offset: Long = 0): Pair<io.aide.android.api.GetDiffResponse?, ReviewFailure?> = try {
        api!!.getDiff(s.sessionId, turn, offset) to null
    } catch (e: Exception) {
        null to reviewFailure(e, s)
    }
    suspend fun listSessionCheckpoints(sessionId: String): List<io.aide.android.api.SessionCheckpoint> =
        runCatching { api!!.listSessionCheckpoints(sessionId).checkpoints }.getOrDefault(emptyList())

    /** Hands installing the DSH bridge plugin to DSH there (工单 #59); the bridge's row follows by itself. */
    suspend fun installDSHBridge(machineId: String): Boolean = report { api!!.installDSHBridge(machineId) } != null

    /** Updates a built-in agent's CLI on machineId (工单 #178); null when it could not be asked (said). */
    suspend fun updateAgent(machineId: String, name: String): UpdateAgentResponse? = report { api!!.updateAgent(machineId, name) }

    /** Updates Aide on machineId (工单 #250); null when it could not be asked (said). */
    suspend fun updateMachine(machineId: String, now: Boolean): UpdateMachineResponse? = report { api!!.updateMachine(machineId, now) }

    /** "Update all" (工单 #297 #8): see UpdateRun. */
    private val _updateRun = MutableStateFlow(UpdateRun())
    val updateRun = _updateRun.asStateFlow()

    /** Updates ups one at a time, named by names (as the banner says them), in the app's scope; said when it ends. */
    fun updateAll(ups: List<PendingUpdate>, names: List<String>) {
        if (_updateRun.value.busy || ups.isEmpty()) return
        _updateRun.value = UpdateRun(busy = true)
        scope.launch {
            // One at a time: each is its own request to its machine, said done or not by what it answers.
            val missed = mutableListOf<String>()
            for ((i, u) in ups.withIndex()) {
                _updateRun.value = UpdateRun(busy = true, doing = Triple(i + 1, ups.size, names[i]))
                val ok = when (u.kind) {
                    UpdateKind.AGENT -> updateAgent(u.machine.machineId, u.agent)?.succeeded == true
                    UpdateKind.DSH_PLUGIN -> installDSHBridge(u.machine.machineId)
                    UpdateKind.AIDE -> updateMachine(u.machine.machineId, false) != null
                }
                if (!ok) missed += names[i]
            }
            _updateRun.value = UpdateRun(busy = true, failed = missed)
            // Said when it ends, as the banner may be gone by then (all updated).
            say(
                if (missed.isEmpty()) t("Updated ${ups.size}", "已更新 ${ups.size} 项")
                else t("${ups.size - missed.size} of ${ups.size} updated; didn't update: ${missed.joinToString(", ")}", "更新了 ${ups.size - missed.size}/${ups.size} 项，没成功：${missed.joinToString("、")}"),
            )
            // Its agents looked at again, so what is out now shows at once (Aide's own comes back on its own).
            ups.filter { it.kind != UpdateKind.AIDE }.map { it.machine.machineId }.distinct().forEach { recheck(it) }
            _updateRun.value = UpdateRun(failed = missed)
        }
    }

    /** Aide updated on a machine from its row (工单 #297 #8), by machine id. */
    private val _machineUpdates = MutableStateFlow<Map<String, Asked<UpdateMachineResponse>>>(emptyMap())
    val machineUpdates = _machineUpdates.asStateFlow()

    fun askMachineUpdate(machineId: String, now: Boolean) {
        val was = _machineUpdates.value[machineId]
        if (was?.busy == true) return
        _machineUpdates.value += machineId to Asked(true, was?.answer)
        scope.launch { _machineUpdates.value += machineId to Asked(false, updateMachine(machineId, now) ?: was?.answer) }
    }

    /** A coding agent's command line updated from its row (工单 #297 #8), by "machine/agent". */
    private val _agentUpdates = MutableStateFlow<Map<String, Asked<UpdateAgentResponse>>>(emptyMap())
    val agentUpdates = _agentUpdates.asStateFlow()

    fun askAgentUpdate(machineId: String, name: String) {
        val k = "$machineId/$name"
        if (_agentUpdates.value[k]?.busy == true) return
        _agentUpdates.value += k to Asked(true, _agentUpdates.value[k]?.answer)
        scope.launch { _agentUpdates.value += k to Asked(false, updateAgent(machineId, name)) }
    }

    /** Asks each machine whose findings are old to check its agents again, quietly: nothing is said if one can't. */
    suspend fun checkStaleAgents(now: java.time.Instant) {
        val api = api ?: return
        coroutineScope { world.value.machines.filter { needsCheck(it, now) }.forEach { m -> launch { runCatching { api.checkAgents(m.machineId, onPurpose = false) } } } }
    }

    /** Files a coding agent of a machine as a kind (工单 #93): "" told from what it is, "local", "personal". */
    suspend fun setAgentCategory(machineId: String, agent: String, category: String): Boolean =
        report { api!!.setAgentCategory(machineId, agent, category) } != null

    /** Hides a coding agent a machine lists (one the owner doesn't trust, as on the desktop), or shows it again. */
    suspend fun setAgentHidden(machineId: String, agent: String, hidden: Boolean) {
        report { api!!.setAgentHidden(machineId, agent, hidden) }
    }

    /**
     * Deletes a bot from the roster (工单 #82), as the desktop does: a coding agent its machine found is hidden there (the
     * devices tab shows it again); an agent with a grant of its own has it revoked, and the server forgets it. True once done.
     */
    suspend fun removeBot(b: Bot): Boolean = report {
        if (b.key.startsWith("m:")) api!!.setAgentHidden(b.machineId, b.agent, true) else api!!.revokeClient(b.client!!.grantId)
        say(if (b.key.startsWith("m:")) t("Removed ${b.name} from the roster", "已把 ${b.name} 移出名册") else t("Deleted ${b.name}", "已删除 ${b.name}"))
    } != null

    /** Pauses a coding agent on a machine, or resumes it; resumeAt (RFC 3339), with paused: when it resumes by itself. */
    suspend fun setAgentPaused(machineId: String, agent: String, paused: Boolean, resumeAt: String? = null) {
        report { api!!.setAgentPaused(machineId, agent, paused, resumeAt) }
    }

    /**
     * Pulled down: the status and the latest page of sessions read again now, merged into what the Watch
     * holds; the Watch keeps them current after.
     */
    suspend fun refresh() {
        refreshStatus()
        report {
            val page = api!!.listSessions()
            val w = _world.value
            _world.value = w.copy(sessions = mergeSessions(w.sessions, page.sessions), next = w.next ?: page.next)
        }
    }

    /** The next older page of sessions. */
    suspend fun loadOlder() {
        val cursor = _world.value.next ?: return
        report {
            val page = api!!.listSessions(cursor)
            val w = _world.value
            _world.value = w.copy(sessions = mergeSessions(w.sessions, page.sessions), next = page.next)
        }
    }

    // Contacts (docs/personas.md), kept on the owner's server.

    private val _personas = MutableStateFlow<List<Persona>?>(null)
    val personas = _personas.asStateFlow()

    private val _personasError = MutableStateFlow<String?>(null)
    /** Why the contacts could not be read, in words (工单 #42); the agents are listed all the same. */
    val personasError = _personasError.asStateFlow()

    /** Contacts are extras: failing to read them is said on the page, never as a raw error that pops up later. */
    suspend fun loadPersonas() {
        try {
            _personas.value = api!!.listPersonas()
            _personasError.value = null
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e // the page that asked was left: no failure, and the names known stay
        } catch (e: Exception) {
            _personas.value = emptyList()
            _personasError.value = humanError(e)
        }
    }

    /**
     * A bot's next message (工单 #67): on in its conversation (unarchived first, rule 6), or a new one with the
     * composer's choices. What became of it is the caller's to say, in its box (工单 #61): a failure comes back as
     * the error's words, never said elsewhere.
     */
    suspend fun converse(machineId: String, agent: String, to: Session?, p: ConvParams, text: String, key: String, files: List<io.aide.android.api.AttachmentIn> = emptyList(), way: SendWay? = null): Result<Session> = try {
        val api = api!!
        val s = if (to != null) {
            if (to.status == io.aide.android.api.SessionStatus.ARCHIVED) api.archive(to.sessionId, false)
            api.sendMessage(to.sessionId, text, files, clientMessageId = key, mode = sendMode(way))
        } else {
            api.startSession(machineId, p.projectId, agent, text, key, p.model, p.effort, p.mode, files)
        }
        s?.let { replace(it) }
        if (s == null) Result.failure(ApiError("internal", "")) else Result.success(s)
    } catch (e: Exception) {
        Result.failure(UserError(humanError(e)))
    }

    /** Suspends until UI polling is allowed (in foreground and after Aidecore.resume() once started). */
    suspend fun awaitForegroundActive() {
        _canPoll.first { it }
    }

    /** Runs work until it is done, or the app is no longer in front (as awaitForegroundActive tells it). */
    suspend fun whileForegroundActive(work: suspend () -> Unit) = coroutineScope {
        val running = launch { work() }
        val away = launch { _canPoll.first { !it }; running.cancel() }
        running.join()
        away.cancel()
    }

    private fun updateOutbox(next: OutboxState) {
        if (next === _outbox.value) return
        _outbox.value = next
        scheduleOutboxSave()
    }

    /**
     * Writes the queue off the main thread, a moment after the last change: a burst of changes (sending, sent,
     * the next one) is one write, and the write after it always takes the newest queue.
     */
    private fun scheduleOutboxSave() {
        if (!outboxLoaded) return // nothing read yet: writing now would lose what is on disk
        outboxDirty = true
        if (outboxSaveJob?.isActive == true) return
        outboxSaveJob = scope.launch {
            while (outboxDirty) {
                delay(OUTBOX_SAVE_DELAY_MS)
                outboxDirty = false
                val snapshot = _outbox.value
                val kept = withContext(outboxWrites) { OutboxCodec.save(outboxFile, snapshot) }
                _outboxMemoryOnly.value = kept
            }
        }
    }

    /**
     * The queue and the conversations kept on this phone are the signed-in account's (工单 #115): signing out,
     * this phone being removed, or another account signing in forgets them.
     */
    private fun guardLocalConversations(st: io.aide.android.api.GetStatusResponse) {
        val member = st.initialized && !st.signedOut && !st.removed && st.ownerId.isNotEmpty()
        val owner = if (member) st.ownerId else ""
        val kept = conversationsOwner
        if (kept == owner) return
        // Kept for no account known yet (a first start after an update): it is this account's.
        if (kept != null || !member) clearLocalConversations()
        conversationsOwner = owner
        scope.launch(outboxWrites) { runCatching { conversationsOwnerFile.writeText(owner) } }
    }

    /** Forgets the queue, cached events, and all per-account in-memory/pref caches on sign-out or account switch. */
    fun clearLocalConversations() {
        conversationsEpoch++
        outboxRetryJob?.cancel()
        _outbox.value = OutboxState()
        scheduleOutboxSave()
        SentPictures.clear()
        conversations.edit().clear().apply()
        resendKeys.clear()
        _doorbells.value = Doorbells()
        doorbellsRetryAtMs = 0L
        doorbellsDisabledVersion = ""
        wakeTold.clear()
        synchronized(claudeReads) { claudeReads.clear() }
        _personas.value = null
        _personasError.value = null
        _wakeOpen.value = null
        _opening.value = null
        scope.launch(outboxWrites) { runCatching { sessionEventsDir.deleteRecursively() } }
    }

    /** Enqueues a message locally first with monotonic clientSeq, then flushes in order (工单 #115). */
    fun enqueueMessage(sessionId: String, text: String, files: List<io.aide.android.api.AttachmentIn> = emptyList(), afterSeq: Long? = null, way: SendWay? = null): OutboxMessage {
        val (next, item) = OutboxCodec.enqueue(_outbox.value, sessionId, text, files, afterSeq = afterSeq, way = way)
        updateOutbox(next)
        flushOutbox(sessionId)
        return item
    }

    fun retryOutbox(id: String) {
        val sid = _outbox.value.items.firstOrNull { it.id == id }?.sessionId
        updateOutbox(OutboxCodec.retry(_outbox.value, id))
        if (sid != null) flushOutbox(sid)
    }

    fun removeOutbox(id: String) {
        val sid = _outbox.value.items.firstOrNull { it.id == id }?.sessionId
        updateOutbox(OutboxCodec.remove(_outbox.value, id))
        if (sid != null) flushOutbox(sid)
    }

    fun reconcileOutbox(sessionId: String, events: List<io.aide.android.api.SessionEvent>) {
        updateOutbox(OutboxCodec.reconcileWithEvents(_outbox.value, sessionId, events))
    }

    fun reconcileOutboxIdle(sessionId: String, idleAndEmpty: Boolean, error: String, graceMs: Long = 5000L) {
        updateOutbox(OutboxCodec.degradeStaleSent(_outbox.value, sessionId, idleAndEmpty, error, graceMs))
    }

    fun flushOutbox(sessionId: String? = null) {
        scope.launch {
            val ready = OutboxCodec.nextReady(_outbox.value, sessionId)
            for (item in ready) {
                flushOutboxSession(item.sessionId)
            }
        }
    }

    private fun flushOutboxSession(sessionId: String) {
        if (!flushingSessions.add(sessionId)) return
        scope.launch {
            try {
                while (true) {
                    val head = OutboxCodec.nextReady(_outbox.value, sessionId).firstOrNull() ?: break
                    val localApi = api
                    if (localApi == null || !_online.value) {
                        updateOutbox(OutboxCodec.markError(_outbox.value, head.id, t("Offline — waiting to reconnect", "离线中，等待重连自动补发"), transient = true))
                        scheduleOutboxRetry()
                        break
                    }
                    updateOutbox(OutboxCodec.markSending(_outbox.value, head.id))
                    try {
                        localApi.sendMessage(head.sessionId, head.text, head.attachments, head.id, head.clientSeq, sendMode(head.way))?.let { replace(it) }
                        updateOutbox(OutboxCodec.markSent(_outbox.value, head.id))
                        outboxRetries = 0
                    } catch (e: kotlinx.coroutines.CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        val transient = OutboxCodec.isTransientError(e) || !_online.value
                        updateOutbox(OutboxCodec.markError(_outbox.value, head.id, humanError(e), transient))
                        if (transient) scheduleOutboxRetry()
                        break
                    }
                }
            } finally {
                flushingSessions.remove(sessionId)
            }
        }
    }

    /** Retries since the last message went (工单 #297 #20): each waits longer, up to a minute. */
    private var outboxRetries = 0

    private fun scheduleOutboxRetry() {
        if (outboxRetryJob?.isActive == true) return
        val wait = OutboxCodec.retryDelayMs(outboxRetries++)
        outboxRetryJob = scope.launch {
            delay(wait)
            // Only while the core runs (in front, or kept): paused, nothing is tried, and the queue isn't written over
            // and over; it goes once the core is back (follow flushes it then too).
            _active.first { it }
            outboxRetryJob = null
            flushOutbox()
        }
    }
    /**
     * Archives a conversation from a list (工单 #165): it leaves the list at once, and what is said undoes it for a few
     * seconds; one its machine would not archive comes back, and why is said.
     */
    fun archiveFromList(s: Session) {
        if (!isArchivable(s)) return
        replace(s.copy(status = SessionStatus.ARCHIVED))
        scope.launch {
            val why = archive(s, true)
            if (why != null) {
                replace(s)
                say(why)
            } else {
                say(Notice(t("Archived “${displayTitle(s)}”", "已归档「${displayTitle(s)}」"), t("Undo", "撤销")) { archive(s, false)?.let(::say) })
            }
        }
    }

    /**
     * 全部标为已读 (工单 #242): what finished well and is not read yet is read at once here (its count goes to nothing
     * there and then), then on its machine; one its machine would not mark comes back, and how many is said. A machine
     * older than #242 takes no read: the session is opened then.
     */
    fun markAllRead(list: List<Session>) {
        val targets = list.filter(::readable)
        if (targets.isEmpty()) return
        targets.forEach { replace(it.copy(seen = (it.seen ?: SessionSeen()).copy(turns = it.progress?.turnCount ?: 0))) }
        scope.launch {
            val api = api ?: return@launch
            var failed = 0
            var why: String? = null
            targets.chunked(6).forEach { chunk ->
                chunk.map { s ->
                    async {
                        try {
                            var got = api.markRead(s.sessionId)
                            if (got != null && unseen(got)) got = api.markSeen(s.sessionId)
                            got?.let(::replace)
                        } catch (e: Exception) {
                            failed++
                            why = why ?: humanError(e)
                            replace(s)
                        }
                    }
                }.awaitAll()
            }
            val ok = targets.size - failed
            say(if (failed == 0) t("Marked $ok finished sessions read", "已将 $ok 个完成未看的会话标为已读")
                else t("Marked $ok read; $failed didn't go: $why", "已标为已读 $ok 个，$failed 个没成：$why"))
        }
    }

    /**
     * 归档全部已完成 (工单 #242): what finished (well, or stopped on purpose) leaves the list at once, archived on its
     * machine; the line says how many and where they are found again, and undoes it for a few seconds. A turn at work,
     * a question waiting or a failure is never taken.
     */
    fun archiveAllDone(list: List<Session>) {
        val targets = list.filter { finished(it, world.value.unfinishedIds) }
        if (targets.isEmpty()) return
        targets.forEach { replace(it.copy(status = SessionStatus.ARCHIVED)) }
        scope.launch {
            val done = mutableListOf<Session>()
            var why: String? = null
            targets.chunked(6).forEach { chunk ->
                chunk.map { s -> async { s to archive(s, true) } }.awaitAll().forEach { (s, err) ->
                    if (err == null) done += s else { replace(s); why = why ?: err }
                }
            }
            val failed = targets.size - done.size
            val text = if (failed == 0) t("Archived ${done.size} finished sessions; Archived at the end of Home brings them back", "已归档 ${done.size} 个已完成的会话；首页底部「已归档」可找回")
                else t("Archived ${done.size}; $failed didn't go: $why", "已归档 ${done.size} 个，$failed 个没成：$why")
            say(if (done.isEmpty()) Notice(text) else Notice(text, t("Undo", "撤销")) { unarchiveAll(done) })
        }
    }

    private suspend fun unarchiveAll(list: List<Session>) = coroutineScope {
        list.chunked(6).forEach { chunk -> chunk.map { s -> async { archive(s, false) } }.awaitAll().filterNotNull().firstOrNull()?.let(::say) }
    }

    /** A session's pin on its way: what its machine last took, and how many changes were asked for, sent one by one. */
    private class Pinning(var held: Boolean) {
        var asked = 0
        val inOrder = Mutex()
    }
    private val pinning = mutableMapOf<String, Pinning>()

    /**
     * 置顶 / 取消置顶 from a row's long press (工单 #295): moved there at once, kept by its machine so every device has it;
     * put back, and said why, when the machine did not take it. Pressed again before the machine answered, the changes
     * go in order and only the last one's answer counts: an earlier one would undo it here (工单 #316).
     */
    fun togglePinned(s: Session) {
        if (s.status == SessionStatus.ARCHIVED) return
        val p = pinning.getOrPut(s.sessionId) { Pinning(s.pinned) }
        val mine = ++p.asked
        replace(s.copy(pinned = !s.pinned))
        scope.launch {
            p.inOrder.withLock {
                var kept: Session? = null
                try {
                    kept = api!!.setPinned(s.sessionId, !s.pinned)
                    p.held = !s.pinned
                } catch (e: Exception) {
                    say(humanError(e))
                }
                if (mine == p.asked) {
                    pinning.remove(s.sessionId)
                    (kept ?: _world.value.sessions[s.sessionId]?.copy(pinned = p.held))?.let { replace(it) }
                }
            }
        }
    }

    /**
     * 稍后再看: puts a session off until a time, kept by its machine, or, null, takes that back. Said with an undo, as it
     * leaves the lists; or why it could not be.
     */
    fun setLater(s: Session, until: Instant?) {
        scope.launch {
            try {
                val now = api!!.setSessionLater(s.sessionId, until) ?: return@launch
                replace(now)
                if (until != null) say(Notice(laterDone(now), t("Undo", "撤销")) { setLater(s, null) })
            } catch (e: Exception) {
                say(humanError(e))
            }
        }
    }

    private val _interruptionActs = MutableStateFlow(InterruptionActs())
    /** What is under way on 未完成's rows, and why it failed (工单 #306): said in the row, which stays. */
    val interruptionActs: StateFlow<InterruptionActs> = _interruptionActs

    /**
     * 「继续」 (工单 #306): the message that goes on with s in the same session, by the call the composer's queue ends in,
     * but not queued: one its machine can't take now is not sent later behind the owner's back.
     */
    fun continueInterrupted(s: Session) = actOnInterruption(s, Notice(t("“${displayTitle(s)}” is going on", "已让「${displayTitle(s)}」接着做"))) {
        api!!.sendMessage(s.sessionId, continuePrompt(), clientMessageId = continueMessageId(s))
    }

    /** 「忽略」: put away on its machine, for every device, with an undo; back by itself when it breaks off again. */
    fun dismissInterruption(s: Session, dismissed: Boolean = true): Unit = actOnInterruption(
        s, if (dismissed) Notice(t("Dismissed “${displayTitle(s)}”", "已忽略「${displayTitle(s)}」"), t("Undo", "撤销")) { dismissInterruption(s, false) } else null,
    ) { api!!.setInterruptionDismissed(s.sessionId, dismissed) }

    private fun actOnInterruption(s: Session, done: Notice?, run: suspend () -> Session?) {
        val key = continueMessageId(s)
        if (s.sessionId in _interruptionActs.value.busy) return
        _interruptionActs.update { it.copy(busy = it.busy + s.sessionId, errors = it.errors - key) }
        scope.launch {
            try {
                run()?.let { replace(it) }
                done?.let(::say)
            } catch (e: Exception) {
                val away = e is ApiError && e.code == "unavailable" && e.reason.isEmpty() && _world.value.machines.any { it.machineId == s.machineId && !it.local }
                val why = if (away) _world.value.machineName(s.machineId).let { t("$it couldn’t be reached; try again once it is back", "连不上 $it，这次没有做成，等它连上再试") } else humanError(e)
                _interruptionActs.update { it.copy(errors = it.errors + (key to why)) }
            } finally {
                _interruptionActs.update { it.copy(busy = it.busy - s.sessionId) }
            }
        }
    }

    /** Brings an archived conversation back from a list (工单 #242: the archive is where 归档全部已完成 puts them). */
    fun unarchiveFromList(s: Session) {
        if (s.status != SessionStatus.ARCHIVED) return
        scope.launch { archive(s, false)?.let(::say) }
    }

    /** Archives a conversation on its machine, or unarchives it; null when it worked, else why. */
    suspend fun archive(s: Session, on: Boolean): String? = try {
        api!!.archive(s.sessionId, on)?.let { replace(it) }
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /**
     * Deletes an archived conversation for good (工单 #199): on its machine its record, events and turns go, and it
     * leaves the list here at once (the watch says so too); null when it worked, else why.
     */
    suspend fun deleteConversation(s: Session): String? = try {
        api!!.deleteSession(s.sessionId)
        val w = _world.value
        _world.value = w.copy(sessions = mergeSessions(w.sessions, emptyList(), listOf(s.sessionId)))
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /** Changes a session's mode while it runs (工单 #170); null when it worked, else why. */
    suspend fun setMode(s: Session, mode: String): String? = try {
        api!!.setSessionMode(s.sessionId, mode)?.let { replace(it) }
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /** A session's model and effort changed in place (工单 #296): null, or why not. */
    suspend fun setModel(s: Session, model: String, effort: String): String? = try {
        api!!.setSessionModel(s.sessionId, model, effort)?.let { replace(it) }
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /** Continue On moves this device asked for (工单 #250), by session: the stage last heard, or how it failed. */
    private val _moves = MutableStateFlow<Map<String, SessionMove>>(emptyMap())
    val moves = _moves.asStateFlow()
    private val moveJobs = mutableMapOf<String, Job>()

    private fun putMove(id: String, m: SessionMove?) {
        _moves.value = if (m == null) _moves.value - id else _moves.value + (id to m)
    }

    /** The owner's other machines, each whether it can take session s (工单 #250). */
    suspend fun continueTargets(s: Session): Result<io.aide.android.api.ListContinueTargetsResponse> = try {
        Result.success(api!!.listContinueTargets(s.sessionId))
    } catch (e: Exception) {
        Result.failure(UserError(humanError(e)))
    }

    /**
     * Moves session s to machine to (工单 #250): its stages heard as they come; a failure stays on its page to retry.
     * Once made there, s is archived on its machine, pointing to it, and its page says so.
     */
    fun continueOn(s: Session, machineId: String, machineName: String) {
        val was = _moves.value[s.sessionId]
        if (was != null && was.error == null && was.stage != "done") return
        var m = SessionMove(s.sessionId, machineId, machineName)
        putMove(s.sessionId, m)
        moveJobs[s.sessionId] = scope.launch {
            try {
                api!!.continueSessionOn(s.sessionId, machineId).collect { p ->
                    m = m.stepped(p)
                    p.session?.takeIf { p.stage == "done" }?.let { replace(it) }
                    putMove(s.sessionId, m)
                }
                putMove(s.sessionId, m.copy(stage = "done"))
                say(t("Continued on $machineName", "已在 $machineName 上继续"))
            } catch (e: kotlinx.coroutines.CancellationException) {
                putMove(s.sessionId, null)
                throw e
            } catch (e: Exception) {
                putMove(s.sessionId, m.copy(error = humanError(e)))
            }
        }
    }

    /** Calls the move off, before the other machine made its session: both undo what they began. */
    fun cancelMove(id: String) {
        moveJobs.remove(id)?.cancel()
    }

    /** A failed move put away. */
    fun dismissMove(id: String) = putMove(id, null)

    /** Branches a session from turn (0: base) with optional prompt and shared workspace (工单 #206). */
    suspend fun forkSession(
        s: Session,
        turn: Int,
        prompt: String,
        shareWorkspace: Boolean = s.agent == "antigravity" || s.workspace == "WORKSPACE_IN_PLACE",
        key: String = java.util.UUID.randomUUID().toString(),
    ): Result<Session> = try {
        val forked = api!!.forkSession(
            sessionId = s.sessionId,
            turn = turn,
            prompt = prompt,
            idempotencyKey = key,
            shareWorkspace = shareWorkspace,
        )
        if (forked == null) Result.failure(ApiError("internal", ""))
        else {
            replace(forked)
            Result.success(forked)
        }
    } catch (e: Exception) {
        Result.failure(UserError(humanError(e)))
    }

    /** What rolling the session back to before the message of event seq does to its files (工单 #310); the core's error as it is. */
    suspend fun previewRollback(sessionId: String, seq: Long): RollbackPreview = api!!.previewRollback(sessionId, seq)

    /** Rolls the session back; the core's error as it is (rollback_preview_stale: look again). */
    suspend fun rollbackSession(req: RollbackSessionRequest) {
        api!!.rollbackSession(req)?.let(::replace)
    }

    // Words put in a session's message box from elsewhere on its page (the desktop's prefill.ts): held until it takes them.
    private val _prefills = MutableStateFlow<Map<String, String>>(emptyMap())
    val prefills = _prefills.asStateFlow()
    fun prefill(sessionId: String, text: String) { _prefills.value += sessionId to text }
    fun prefilled(sessionId: String) { _prefills.value -= sessionId }

    /** Rescues a failed/interrupted session into a new reconstructed session (工单 #211). */
    suspend fun rescueSession(
        s: Session,
        prompt: String = "",
        model: String = "",
        key: String = java.util.UUID.randomUUID().toString(),
    ): Result<Session> = try {
        val rescued = api!!.rescueSession(
            sessionId = s.sessionId,
            prompt = prompt,
            model = model,
            idempotencyKey = key,
        )
        if (rescued == null) Result.failure(ApiError("internal", ""))
        else {
            replace(rescued)
            Result.success(rescued)
        }
    } catch (e: Exception) {
        Result.failure(UserError(humanError(e)))
    }

    /** Updates scoped read-only auto-allow on a session (工单 #210). */
    suspend fun setSessionAutoAllow(s: Session, value: String): String? = try {
        val updated = api!!.setSessionAutoAllow(s.sessionId, value) ?: s.copy(acpAutoAllow = value)
        replace(updated)
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /**
     * Folds projects of a machine that are the same folder into keep (工单 #297): on success they leave the list at once
     * (the Watch says so too).
     */
    suspend fun mergeProjects(machineId: String, keep: String, drop: List<String>): Boolean = report {
        api!!.mergeProjects(machineId, keep, drop)
        val w = _world.value
        _world.value = w.copy(projects = w.projects.filterNot { it.machineId == machineId && it.projectId in drop })
        true
    } ?: false

    /** Updates project-level default scoped read-only auto-allow (工单 #210). */
    suspend fun setProjectAutoAllow(machineId: String, projectId: String, value: String): Boolean = report {
        api!!.setProjectAutoAllow(machineId, projectId, value)
        val w = _world.value
        _world.value = w.copy(
            projects = w.projects.map { p ->
                if (p.machineId == machineId && p.projectId == projectId) p.copy(acpAutoAllow = value) else p
            },
        )
        true
    } ?: false

    /** Triggers a manual prompt cache keepalive turn (工单 #214). */
    suspend fun warmSessionCache(s: Session): String? = try {
        api!!.warmSessionCache(s.sessionId)?.let { replace(it) }
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /** Toggles automatic prompt cache keepalive near expiry (工单 #214). */
    suspend fun setSessionAutoWarmup(s: Session, autoWarmup: Boolean): String? = try {
        val updated = api!!.setSessionAutoWarmup(s.sessionId, autoWarmup)
            ?: s.copy(cacheStatus = (s.cacheStatus ?: io.aide.android.api.SessionCacheStatus()).copy(autoWarmup = autoWarmup))
        replace(updated)
        null
    } catch (e: Exception) {
        humanError(e)
    }

    /** Reads or saves a project's .antigravityignore context rules (工单 #216). */
    suspend fun getProjectIgnore(machineId: String, projectId: String): io.aide.android.api.GetProjectIgnoreResponse? =
        report { api!!.getProjectIgnore(machineId, projectId) }

    suspend fun setProjectIgnore(machineId: String, projectId: String, content: String): io.aide.android.api.SetProjectIgnoreResponse? = report {
        val res = api!!.setProjectIgnore(machineId, projectId, content)
        val hasRules = res.exists && content.lines().any { it.trim().let { l -> l.isNotEmpty() && !l.startsWith("#") } }
        val w = _world.value
        _world.value = w.copy(
            projects = w.projects.map { p ->
                if (p.machineId == machineId && p.projectId == projectId) p.copy(hasAntigravityIgnore = hasRules || res.exists) else p
            },
        )
        res
    }

    /** Archives a personal agent's conversation, or brings it back (工单 #202); null when it worked, else why. */
    suspend fun archiveRoom(r: io.aide.android.api.Room, on: Boolean): String? = try {
        val got = api!!.updateRoom(r.hostMachineId, io.aide.android.api.RoomPatch(r.roomId, archived = on))
        // A host from before 工单 #202 leaves it as it was.
        if (got.archived != on) t("The machine that keeps this conversation runs an older Aide that can't archive it yet: update it first.", "保存这条对话的机器上 Aide 版本较旧，还不能归档：先更新它。") else null
    } catch (e: Exception) {
        humanError(e)
    }

    /** Deletes a room on its host, and with sessions its members' sessions made for it (工单 #73); null, or why not. */
    suspend fun deleteRoom(machineId: String, roomId: String, sessions: List<String>): String? = try {
        api!!.deleteRoom(machineId, roomId)
        val kept = sessions.filter { id -> runCatching { api!!.deleteSession(id) }.isFailure }
        if (kept.isEmpty()) null else t("The room is gone; ${kept.size} of its sessions could not be deleted.", "房间已删除；有 ${kept.size} 个成员会话没删掉。")
    } catch (e: Exception) {
        humanError(e)
    }

    /** Keeps a contact; returns it as kept, or null with why given to failed, for its page to say there (工单 #61). */
    suspend fun savePersonaOr(p: Persona, failed: (String) -> Unit): Persona? = try {
        api!!.savePersona(p)?.also { loadPersonas() }
    } catch (e: Exception) {
        failed(humanError(e))
        null
    }

    /** Forgets a contact; its sessions stay. */
    suspend fun deletePersona(p: Persona): Boolean = report {
        api!!.deletePersona(p.personaId)
        _personas.value = _personas.value?.filter { it.personaId != p.personaId }
        true
    } ?: false

    private fun replace(s: Session) {
        val w = _world.value
        _world.value = w.copy(sessions = mergeSessions(w.sessions, listOf(s)))
    }
}

/** 未完成's rows at work (busy, by session) and why one's action failed (errors, by its interruption: continueMessageId). */
data class InterruptionActs(val busy: Set<String> = emptySet(), val errors: Map<String, String> = emptyMap())

/**
 * An error as the person reads it (工单 #42): never a raw status like "404 Not Found". The owner's server without
 * contacts yet (an older relay) says so; a call the other side doesn't know says an update is due; else what it said.
 *
 * Never an internal exception's own text either (工单 #223): what the core worded for people (an ApiError) and what
 * this app worded (a UserError) are said; the core out of reach is said so; anything else — a slip of the app's own
 * code — is a plain sentence, its detail only logged. A cancellation is no failure at all (the page that asked left,
 * its coroutine scope with it): it is thrown on, never said.
 */
fun humanError(e: Throwable): String {
    if (e is kotlinx.coroutines.CancellationException) throw e
    if (e is UserError) return e.message.orEmpty()
    if (e !is ApiError) {
        if (e is java.io.IOException) return unreachableText()
        runCatching { android.util.Log.w("aide", "unexpected error", e) }
        return unexpectedText()
    }
    val code = e.code
    val msg = e.message
    // What the core gave a reason key for (工单 #60), in the person's words.
    reasonText(e.reason, e.args, msg)?.let { return it }
    return when {
        code == "unimplemented" && msg.startsWith("contacts_unavailable") ->
            t("Contacts need a newer server: your relay doesn't keep them yet. Work can still go to the agents listed here.", "联系人功能待中继升级：你的服务器（中继）还不支持保存联系人。下面列出的 Agent 照样可以直接派活。")
        code == "unimplemented" || Regex("""^(HTTP )?\d{3}( [A-Za-z ]+)?$""").matches(msg.trim()) ->
            t("The other side's Aide is older and doesn't know this yet: update Aide there (the server or the computer).", "对方的 Aide 版本较旧，还不支持这个操作：请更新那边（服务器或电脑）上的 Aide。")
        // The phone's own connection to the core failing: its words are OkHttp's, not the core's.
        code == "unavailable" && transportRE.containsMatchIn(msg) -> unreachableText()
        msg.isEmpty() -> unexpectedText()
        // The core's own words not for people (工单 #235): said as an error, the detail logged.
        looksInternal(msg) -> {
            runCatching { android.util.Log.w("aide", "core error: $code $msg") }
            unexpectedText()
        }
        else -> msg
    }
}

/** Why a session's changes can't be shown (工单 #314), and whether asking again could help. */
data class ReviewFailure(val text: String, val canRetry: Boolean)

fun reviewFailure(e: Throwable, s: Session): ReviewFailure {
    val refused = e is ApiError && (e.code == "failed_precondition" || e.code == "unimplemented")
    // Refused with no reason given: an Aide of before 工单 #314, which shows none of an in-place session's changes.
    val old = refused && (e as ApiError).reason.isEmpty() && s.workspace == "WORKSPACE_IN_PLACE"
    val text = if (old) t("This session works in place in its project’s folder, and Aide on that computer is too old to show the changes of one. Update Aide there, then look again.", "这个会话直接在项目目录里工作，那台电脑上的 Aide 版本较旧，还看不了这种会话的变更。在那台电脑上更新 Aide 后再看。")
    else humanError(e)
    return ReviewFailure(text, canRetry = !refused)
}

private val internalIdRE = Regex("""(?i)\b[cmgs]_[0-9a-z_]{10,}\b""")
private val systemRE = Regex("""(?i)dial tcp|i/o timeout|\bEOF\b|context deadline exceeded|context canceled|rpc error|panic:|goroutine \d|exit status \d|no such file or directory|connection refused|connection reset""")

/**
 * The core's own words that are not for people (工单 #235), as the desktop's looksInternal: an internal id (a client's,
 * machine's, grant's, session's), a transport's or the system's error, a chain of wrapped errors.
 */
fun looksInternal(text: String): Boolean = internalIdRE.containsMatchIn(text) || systemRE.containsMatchIn(text) || text.split(": ").size > 3

/** A failure this app words itself, for people (工单 #223): said as it is. */
class UserError(message: String) : Exception(message)

private val transportRE = Regex("""(?i)failed to connect|connection refused|connection reset|unable to resolve host|timeout|timed out|socket closed|broken pipe|unexpected end of stream""")

private fun unreachableText() = t("Aide's core can't be reached right now. Try again shortly.", "暂时连不上 Aide 的后台服务，稍后再试。")

private fun unexpectedText() = t("Something went wrong and this didn't go through. Try again.", "出了点问题，这一步没做成，可以再试一次。")

/** What logging in, setting up or changing the account failed with, as the person reads it. */
fun loginError(e: ApiError): String = when (e.code) {
    "permission_denied" -> when {
        e.message.contains("setup code") -> t("Wrong setup code.", "设置码不对。")
        e.message.contains("current password") -> t("The current password is wrong.", "当前密码不对。")
        else -> t("Wrong account or password.", "账号或密码不对。")
    }
    "resource_exhausted" -> t("Too many tries. Wait a few minutes and try again.", "尝试次数太多，请过几分钟再试。")
    "already_exists" -> if (e.message.contains("set up already")) {
        t("This server is set up already: log in with its account instead.", "这台服务器已经设置过了，请改用它的账号登录。")
    } else {
        humanError(e)
    }
    "failed_precondition" -> when {
        e.message.contains("not set up") -> t("This server is not set up yet: set it up with the setup code it printed.", "这台服务器还没有设置，请用它显示的设置码来设置。")
        e.message.contains("turned off") -> t("Logging in is turned off for this account. Turn it on from a device that is logged in.", "这个账号的登录已关闭，请在已登录的设备上重新打开。")
        else -> humanError(e)
    }
    else -> humanError(e)
}

/**
 * An error's reason key (工单 #60, rust/crates/aide-peer/src/reason.rs: ErrorReason on the error) in the person's language, as the
 * desktop's common:errors; null for one with no key, or a key this app has no words for (said as the core worded it).
 */
fun reasonText(reason: String, args: Map<String, String>, raw: String): String? {
    val a = { k: String -> args[k].orEmpty() }
    return when (reason) {
        "not_execution_machine" -> t("This device cannot be an execution machine.", "这台设备不能作为执行机器。")
        "not_set_up" -> t("Aide is not set up yet.", "Aide 还没有设置好。")
        "no_default_project" -> t(
            "No workspace named, and ${agentTitle(a("agent"))} has no default workspace on this machine: pick one, or set one of its workspaces as its default in its settings (add one first if it has none).",
            "没有指定工作区，${agentTitle(a("agent"))} 在这台机器上也没有默认工作区：请选一个，或在它的设置里把某个工作区设为默认（一个都没有就先添加）。",
        )
        "signed_out" -> t("This account is signed out on this device: sign in again.", "这台设备上的账号已经登出：请重新登录。")
        "no_relay" -> t("No server (relay) is set up yet.", "还没有配置服务器（中继）。")
        "relay_busy" -> t("The server (relay) has too many connections open for this device: quit Aide and open it again, then retry.", "这台设备在服务器（中继）上打开的连接太多了：退出 Aide 再打开，然后重试。")
        "relay_too_big" -> t("This is too large for the server (relay): make it shorter, then try again.", "内容太大，服务器（中继）不收：删短一些再试。")
        "machine_older" -> t("Aide on that machine is older and doesn’t know this yet: update it there, then try again.", "那台机器上的 Aide 版本较旧，还不认识这个操作：先在那台机器上更新 Aide，再试一次。")
        "no_host_online" -> t("No machine of yours is online to keep the conversation: start Aide on one.", "没有在线的机器能负责这场对话：先在一台机器上打开 Aide。")
        "no_room_host_online" -> t("No machine of yours is online to keep the room: start Aide on one.", "没有在线的机器能负责这个房间：先在一台机器上打开 Aide。")
        "cannot_sign_charter" -> t("This device can’t give this room its permissions: it is not one of your devices.", "这台设备不能给这个房间发许可：它不是你的设备。")
        "her_access_whole" -> t("Her’s access is whole and doesn’t expire: turn Her off to end it.", "Her 的授权是完整且不过期的：要结束它，请关掉 Her。")
        "name_length" -> t("A name is 1 to 64 bytes.", "名字要在 1 到 64 个字节之间。")
        "icon_needs_picture" -> t("The “picture” icon needs a picture.", "选了「图片」做图标，需要先选一张图片。")
        "bad_session_id" -> t("That session id is not right.", "会话编号不对。")
        "session_no_machine" -> t("No machine keeps this session.", "找不到保存这个会话的机器。")
        "claude_not_set_up" -> t("Claude Code is not set up on this machine.", "这台机器上还没有设置 Claude Code。")
        "claude_cli_missing" -> t("Claude Code’s command line is not installed on this machine.", "这台机器上没有安装 Claude Code 命令行。")
        "claude_no_project" -> t("No project on this machine holds ${a("folder")}, the folder it worked in: add that folder as a project to go on with it in Aide.", "这台机器上没有哪个项目包含它工作的文件夹 ${a("folder")}：把这个文件夹加为项目，就能在 Aide 里接着聊。")
        "claude_folder_gone" -> t("${a("folder")}, the folder it worked in, is no longer on this machine, so it can’t go on there: go on in Claude, or start a new task in Aide.", "它工作的文件夹 ${a("folder")} 已经不在这台机器上了，没法在原处接着聊：回 Claude 里继续，或在 Aide 里新派一个任务。")
        "claude_no_transcript" -> t("Claude Code’s record of this conversation isn’t on this machine, so it can’t go on here: go on in Claude, or start a new task in Aide.", "这台机器上没有 Claude Code 对这段对话的记录，没法在这里接着聊：回 Claude 里继续，或在 Aide 里新派一个任务。")
        "machine_paused" -> t("You paused this machine: resume it to hand it work.", "这台机器已被你暂停：恢复后才能派活。")
        "agent_paused" -> t("You paused ${a("agent")} on this machine: resume it to start new work with it.", "${a("agent")} 在这台机器上已被你暂停：恢复后才能给它派新任务。")
        "agent_paused_until" -> t("You paused ${a("agent")} on this machine until ${a("until")}.", "${a("agent")} 在这台机器上已被你暂停，到 ${a("until")} 自动恢复。")
        "agent_unavailable" -> t("${a("agent")} can’t be used on this machine now: $raw", "${a("agent")} 在这台机器上现在用不了：$raw")
        "project_missing" -> t("There is no project “${a("project")}” on this machine.", "这台机器上没有项目「${a("project")}」。")
        "project_gone" -> t("The project “${a("project")}” is gone.", "项目「${a("project")}」已经不在了。")
        "session_archived" -> t("This conversation is archived (read-only): unarchive it to go on.", "这条对话已归档（只读）：先取消归档再续聊。")
        "turn_in_progress" -> t("It is still busy with the last turn: wait, or interrupt it first.", "它还在忙上一轮：等它做完，或先打断它。")
        "room_no_grant" -> t("This agent’s grant hasn’t reached the machine keeping this room yet: try again in a moment.", "这个 Agent 的授权还没到负责这个房间的机器：等一会儿再试。")
        "room_needs_name" -> t("A room needs a name.", "房间要有个名字。")
        "room_members_count" -> t("A room has 1 to ${a("max")} members.", "一个房间要有 1 到 ${a("max")} 个成员。")
        "room_not_in_charter" -> t("${a("agent")} (project ${a("project")}) is not on this room’s member list.", "${a("agent")}（项目 ${a("project")}）不在这个房间的成员名单里。")
        "room_not_found" -> t("The machine keeping this room no longer has it.", "负责这个房间的机器上找不到它了。")
        "room_read_only" -> t("This shadow conversation between agents is read-only.", "这是 Agent 之间的只读影子对话，不能在这里发送或修改。")
        "room_message_not_found" -> t("That message is no longer in this conversation.", "这条消息已经不在对话里了。")
        "room_nothing_to_resend" -> t("Nobody this message failed to reach is in the conversation any more.", "这条消息没送到的成员已经不在对话里了，没法重发。")
        "room_message_delivered" -> t("This message reached someone, so it stays: only one that reached nobody can be deleted.", "这条消息已经送到了人，留在对话里；只有谁都没送到的消息才能删除。")
        "room_message_not_owners" -> t("Only your own message can be sent again.", "只有你自己发的消息能重发。")
        "nothing_to_say" -> t("Nothing written yet.", "还没写内容。")
        "send_in_progress" -> t("The same message is still being delivered: wait a moment and try again.", "同一条消息还在投递中：请稍等片刻再试。")
        "conversation_rollback_unsupported" -> t("This agent does not support rolling back the conversation.", "这个 Agent 不支持回退对话。")
        "mode_fixed" -> t("This agent keeps its permission mode for the whole session: start a new session in the mode you want.", "这个 Agent 在会话开始时固定权限模式，运行中无法切换：请用想要的模式新开会话。")
        "mode_above_project" -> t("Project “${a("project")}” limits sessions to ${a("ceiling")}, and mode “${a("mode")}” exceeds it: pick a mode within that limit or raise the project’s permission.", "项目「${a("project")}」的权限上限为 ${a("ceiling")}，模式「${a("mode")}」超出了上限：请选更低权限的模式，或先调高项目权限。")
        "warmup_in_progress" -> t("A prompt cache warmup is already running.", "提示词缓存预热已在运行中。")
        "fork_in_place" -> t("This session works directly in the project’s folder without per-turn snapshots, so it cannot be forked.", "这个会话直接在项目目录里工作，没有按轮次保存快照，无法分叉。")
        "fork_turn_not_completed" -> t("That turn has not completed yet, so it cannot be forked from.", "那一轮还没有完成，无法从这里分叉。")
        "fork_snapshot_missing" -> t("The snapshot for that turn is no longer in the project’s repository, so it cannot be forked from.", "那一轮的快照已经不在项目仓库里，无法分叉。")
        "checkpoint_read_canceled" -> t("Reading the snapshot was cancelled before it finished: nothing was changed, and the snapshot is still there. Try again.", "读取快照时被取消了：什么都没改，快照还在，可以再试一次。")
        "checkpoint_not_found" -> t("That snapshot is no longer in the project’s repository.", "这个快照已经不在项目仓库里了。")
        "rollback_preview_stale" -> t("Files in the worktree changed after you looked: nothing was rolled back. Please look again.", "刚才看过之后，工作区里的文件又变了：什么都没回滚，请再看一遍。")
        "rollback_files_in_the_way" -> t("${a("path")} is where a file has to be put back, and no snapshot holds it as it is now: nothing was rolled back. Move it out of the worktree first.", "${a("path")} 占着要恢复的文件的位置，任何快照里都没有它现在的内容：什么都没回滚。请先把它移出工作区。")
        "rollback_repository_in_the_way" -> t("${a("path")} is a git repository of its own, where a file has to be put back. Rolling back would delete it whole, so nothing was rolled back. Move it out of the worktree first.", "${a("path")} 是一个单独的 git 仓库，占着要恢复的文件的位置：回滚会把它整个删掉，所以没有回滚。请先把它移出工作区。")
        "checkpoint_unavailable" -> t("That snapshot is still in the project’s repository, but its files can’t be read on this machine: some of its objects are missing and could not be fetched.", "这个快照还在项目仓库里，但这台机器上读不到它的文件：部分对象缺失，也没能取回。")
        "dsh_attachments_unsupported" -> t("The plugin is too old to send files: install the new Aide plugin and restart DSH Desktop, then send again.", "插件版本过旧，发不了附件：装上新版的 Aide 插件并重启 DSH Desktop，再发一次。")
        "dsh_queue_unsupported" -> t("The Aide plugin in DSH Desktop is too old to change what waits: install the new one and restart DSH Desktop.", "DSH Desktop 里的 Aide 插件版本过旧，管不了排队的消息：装上新版并重启 DSH Desktop。")
        "dsh_queue_item_gone" -> t("DSH has already taken this message, so it can’t be changed or taken back any more.", "DSH 已经开始处理这条消息，改不了也撤不回了。")
        "review_not_git" -> t("${a("dir")} is not a git repository, and the session worked in no other, so there are no changes to review.", "${a("dir")} 不是 git 仓库，这个会话也没在别的 git 仓库里干活，所以没有可审阅的变更。")
        "review_folder_gone" -> t("The folder ${a("dir")} is not there any more, so there are no changes to review.", "${a("dir")} 这个文件夹已经不在了，所以没有可审阅的变更。")
        "review_git_failed" -> t("git can’t read the changes in ${a("dir")}: ${a("detail")}", "git 读不出 ${a("dir")} 的变更：${a("detail")}")
        "login_no_url" -> t("Claude Code’s sign-in has not printed its link yet: wait a moment and try again.", "Claude Code 的登录链接还没出来：稍等片刻再试。")
        "login_bad_code" -> t("That is not a valid sign-in code.", "这不是有效的登录码。")
        "login_no_code" -> t("This sign-in finishes in the browser and does not take a code.", "这个登录在浏览器里完成，不需要输入登录码。")
        "login_not_waiting" -> t("No sign-in is in progress on this machine.", "这台机器上当前没有进行中的登录。")
        "login_agent_missing" -> t("This agent is not installed on this machine: install it first.", "这台机器上还没有安装这个 Agent：请先安装。")
        "account_agent" -> t("This coding agent does not manage accounts in Aide: only Claude Code, Codex and Antigravity do.", "这个编码 Agent 不在 Aide 里管理账号：只有 Claude Code、Codex 和 Antigravity 支持。")
        "account_label" -> t("An account’s name is one line of 1 to 40 characters.", "账号名称必须是 1 到 40 个字符的单行文字。")
        "account_missing" -> t("No such account of this agent is on this machine.", "这台机器上找不到这个 Agent 的该账号。")
        "account_login_waiting" -> t("A sign-in for this agent is already in progress: finish or cancel it first.", "这个 Agent 正在登录中：请先完成或取消登录。")
        "account_in_use" -> t("A session, check or sign-in is using this account: wait for it or stop it first.", "有会话、检测或登录正在使用这个账号：请先等它结束或停止。")
        "account_active" -> t("This is the account currently in use: select another account first.", "这是当前正在使用的账号：请先切换到其他账号。")
        // Continue On (工单 #250), as the desktop words them.
        "continue_in_place" -> t("It works right in its project’s folder, with no worktree of its own: it can’t move.", "它直接在项目目录里工作，没有自己的工作区：不能迁移。")
        "continue_conflict" -> t("Git is in the middle of a merge, rebase, cherry-pick or revert, or has unresolved conflicts there: finish that first.", "那里的 Git 正处在合并、变基、拣选或还原中，或有未解决的冲突：先处理完再迁移。")
        "continue_submodule" -> t("It changed a submodule: Continue On doesn’t carry submodules.", "它改动了子模块：迁移不带子模块。")
        "continue_lfs" -> t("It changed a Git LFS file: Continue On doesn’t carry LFS contents.", "它改动了 Git LFS 文件：迁移不带 LFS 内容。")
        "continue_archived" -> t("It’s archived: unarchive it to move it.", "它已归档：先取消归档再迁移。")
        "continue_not_started" -> t("It hasn’t started yet: nothing to move.", "它还没开始：没有可迁移的内容。")
        "continue_under_way" -> t("It’s already moving to another machine.", "它正在迁移到另一台机器。")
        "continue_no_project" -> t("No project of this repository there: add it on that machine first.", "那台机器上没有这个仓库的项目：先在那台机器上添加它。")
        "continue_no_agent" -> t("Its coding agent isn’t installed or set up there.", "那台机器上没有安装或还没设置好它用的编码 Agent。")
        "continue_too_big" -> t("Its changes are too big to move (over 1 GB).", "它的改动太大（超过 1 GB），无法迁移。")
        "continue_corrupt" -> t("What arrived there was damaged: nothing was made, try again.", "传过去的内容损坏了：那边什么也没建，请重试。")
        "continue_unknown" -> t("That move isn’t under way any more.", "这次迁移已经不在进行了。")
        "continue_same_machine" -> t("It’s on that machine already.", "它已经在那台机器上了。")
        "continue_no_owner" -> t("Move sessions from one of your own devices.", "请在你自己的设备上迁移会话。")
        "session_continuing" -> t("It’s moving to another machine: send this there once it has moved.", "它正在迁移到另一台机器：等迁移完成后到那边发送。")
        else -> null
    }
}

/** The queue is written this long after its last change, so that a burst of changes is one write. */
private const val OUTBOX_SAVE_DELAY_MS = 100L

/** How long an answer from a notification may take to go: Android ends a receiver's work soon after. */
private const val ANSWER_WITHIN_MS = 25_000L

/** Something said at the foot of the page (工单 #61); with an action (工单 #165: undoing what was just done), for a few seconds. */
class Notice(val text: String, val action: String? = null, val run: (suspend () -> Unit)? = null)
