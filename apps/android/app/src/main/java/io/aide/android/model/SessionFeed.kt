package io.aide.android.model

import io.aide.android.api.ApiError
import io.aide.android.api.ConnectClient
import io.aide.android.api.SessionEvent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonArray
import java.io.File
import java.time.Instant

/**
 * usedTokens: how full the context is (the latest turn's contextTokens); 0 when no turn says. window: how large the
 * agent says it is (the latest turn's contextWindow, 工单 #287); 0 when no turn says.
 */
data class FeedTelemetry(val usedTokens: Long = 0, val tokPerSec: Double = 0.0, val window: Long = 0)

internal fun measureEventsTelemetry(events: List<SessionEvent>): FeedTelemetry {
    // A turn's input/output add up every model request of it: they are not how full the context is.
    var used = 0L
    var window = 0L
    var rate = 0.0
    var rateDone = false
    for (i in events.indices.reversed()) {
        val tc = events[i].turnCompleted ?: continue
        val u = tc.usage
        val outTok = u?.outputTokens ?: 0L
        if (used == 0L) used = u?.contextTokens ?: 0L
        if (window == 0L) window = u?.contextWindow ?: 0L
        if (!rateDone && outTok > 0L) {
            rateDone = true // the latest turn's rate, or none
            val endMs = runCatching { Instant.parse(events[i].ts).toEpochMilli() }.getOrDefault(0L)
            var startMs = 0L
            for (j in (i - 1) downTo 0) {
                if (events[j].turnStarted != null) {
                    startMs = runCatching { Instant.parse(events[j].ts).toEpochMilli() }.getOrDefault(0L)
                    break
                }
            }
            // No start among the loaded events: no rate.
            val dtSec = if (startMs > 0L && endMs > startMs) (endMs - startMs) / 1000.0 else 0.0
            if (dtSec >= 0.15) rate = outTok / dtSec
        }
        if (used > 0L && rateDone && window > 0L) break
    }
    return FeedTelemetry(usedTokens = used, tokPerSec = rate, window = window)
}

/**
 * A conversation's events as kept on disk: its last [SessionFeed.MAX_CACHED_EVENTS] stored events; whole
 * when nothing before them was left out (the first format, a bare list, never says so).
 */
@Serializable
internal data class CachedFeed(val whole: Boolean = false, val events: List<SessionEvent> = emptyList())

/**
 * A session's conversation while its page is open: its events are restored from
 * local disk cache (surviving process kill), then followed via StreamSessionEvents
 * (with follow and drafts), waking immediately on network reconnect or WiFi/cellular
 * switch so missed chunks catch up without gaps or duplicates (工单 #115). A cache
 * that holds the whole conversation goes on after its last event; one that holds
 * only its last events shows them at once while the conversation is read again from
 * its start, so that no earlier turn goes missing. Reading and writing the cache is
 * off the main thread, writes coalesced.
 */
class SessionFeed(private val model: AppModel, val sessionId: String) {
    private var transcript = Transcript()
    /** The last MAX_CACHED_EVENTS stored events, as kept on disk. */
    private val cachedEvents = ArrayDeque<SessionEvent>()
    /** cachedEvents begin at the conversation's start: nothing before them was left out. */
    private var cacheWhole = true
    /** What was kept of the conversations when the page opened (AppModel.clearLocalConversations). */
    private val epoch = model.conversationsEpoch
    private var saveJob: Job? = null
    private var saveDirty = false
    private val _items = MutableStateFlow<List<Item>>(emptyList())
    val items = _items.asStateFlow()
    /** [items] without the draft being written: changes only when a stored event does (what is worked out from it). */
    private val _stored = MutableStateFlow<List<Item>>(emptyList())
    val stored = _stored.asStateFlow()
    // A draft's pieces shown at most every DRAFT_EVERY_MS, the last one always (a stored event shows at once).
    private var draftShow: Job? = null
    private var shownAtMs = 0L
    private val _telemetry = MutableStateFlow(FeedTelemetry())
    val telemetry = _telemetry.asStateFlow()
    private var draftStartMs = 0L
    private var draftBaseChars = 0
    private var draftChars = 0
    private val _loading = MutableStateFlow(true)
    val loading = _loading.asStateFlow()
    private val _error = MutableStateFlow<String?>(null)
    val error = _error.asStateFlow()

    private val cacheFile: File = File(model.sessionEventsDir, cacheName(sessionId))
    /** The last stored event's seq this page has (shown or read), for what is sent from it (OutboxMessage.afterSeq). */
    var lastSeq: Long = 0
        private set

    private fun loadCachedEvents(): CachedFeed {
        if (!cacheFile.exists()) return CachedFeed()
        return runCatching {
            val el = ConnectClient.json.parseToJsonElement(cacheFile.readText())
            val feed = if (el is JsonArray) {
                CachedFeed(whole = false, events = ConnectClient.json.decodeFromJsonElement(ListSerializer(SessionEvent.serializer()), el))
            } else {
                ConnectClient.json.decodeFromJsonElement(CachedFeed.serializer(), el)
            }
            feed.copy(events = feed.events.sortedBy { it.seq })
        }.getOrDefault(CachedFeed())
    }

    /** Keeps cachedEvents on disk, a moment after the last change, off the main thread. */
    private fun scheduleSave() {
        saveDirty = true
        if (saveJob?.isActive == true) return
        // The app's scope: what came in just before the page closed is kept too.
        saveJob = model.scope.launch {
            while (saveDirty) {
                delay(SAVE_DELAY_MS)
                saveDirty = false
                if (model.conversationsEpoch != epoch) return@launch // forgotten meanwhile (signed out)
                val snapshot = CachedFeed(cacheWhole, cachedEvents.toList())
                withContext(Dispatchers.IO) { persist(snapshot) }
            }
        }
    }

    private fun persist(feed: CachedFeed) {
        runCatching {
            val dir = cacheFile.parentFile ?: return
            dir.mkdirs()
            val text = ConnectClient.json.encodeToString(CachedFeed.serializer(), feed)
            val tmp = File(dir, "${cacheFile.name}.tmp")
            tmp.writeText(text)
            if (!tmp.renameTo(cacheFile)) {
                cacheFile.writeText(text)
                tmp.delete()
            }
            prune(dir, cacheFile)
        }
    }

    private fun show(t: Transcript = transcript) {
        draftShow?.cancel()
        draftShow = null
        _stored.value = t.stored()
        _items.value = t.items()
        shownAtMs = System.currentTimeMillis()
    }

    private fun showDraft(scope: CoroutineScope) {
        val wait = DRAFT_EVERY_MS - (System.currentTimeMillis() - shownAtMs)
        if (wait <= 0) show()
        else if (draftShow?.isActive != true) draftShow = scope.launch {
            delay(wait)
            draftShow = null
            show()
        }
    }

    fun start(scope: CoroutineScope): Job = scope.launch {
        val held = withContext(Dispatchers.IO) { loadCachedEvents() }
        // The stream's transcript shows once it gets here: past what was held, read again from the start.
        var showFrom = 0L
        if (held.events.isNotEmpty()) {
            val shown = Transcript()
            for (e in held.events) shown.add(e)
            show(shown)
            _telemetry.value = measureEventsTelemetry(held.events)
            _loading.value = false
            lastSeq = held.events.last().seq
            model.reconcileOutbox(sessionId, held.events)
            if (held.whole) {
                transcript = shown
                cachedEvents.addAll(held.events)
            } else {
                showFrom = held.events.last().seq
            }
        }
        var backoff = 1000L
        while (isActive) {
            model.awaitForegroundActive()
            val api = model.api ?: return@launch
            draftStartMs = 0L
            draftBaseChars = 0
            draftChars = 0
            try {
                api.sessionEvents(sessionId, transcript.lastSeq).collect { e ->
                    backoff = 1000L
                    val prevSeq = transcript.lastSeq
                    transcript.add(e)
                    if (transcript.lastSeq > lastSeq) lastSeq = transcript.lastSeq
                    val caughtUp = transcript.lastSeq >= showFrom
                    if (e.seq > prevSeq && e.agentDraft == null) {
                        cachedEvents.addLast(e)
                        while (cachedEvents.size > MAX_CACHED_EVENTS) {
                            cachedEvents.removeFirst()
                            cacheWhole = false
                        }
                        if (caughtUp) {
                            scheduleSave()
                            val snapEvents = cachedEvents.toList()
                            model.reconcileOutbox(sessionId, snapEvents)
                            _telemetry.value = measureEventsTelemetry(snapEvents)
                            draftStartMs = 0L
                            draftBaseChars = 0
                            draftChars = 0
                        }
                    } else if (e.agentDraft != null && caughtUp) {
                        draftChars = if (e.agentDraft.whole) e.agentDraft.text.length else draftChars + e.agentDraft.text.length
                        val nowMs = System.currentTimeMillis()
                        if (draftStartMs == 0L || draftChars < draftBaseChars) {
                            draftStartMs = nowMs
                            draftBaseChars = draftChars
                        } else {
                            val dtSec = (nowMs - draftStartMs) / 1000.0
                            val delta = draftChars - draftBaseChars
                            if (dtSec >= 0.25 && delta > 0) {
                                _telemetry.value = _telemetry.value.copy(tokPerSec = delta / 3.6 / dtSec)
                            }
                        }
                    }
                    if (caughtUp) {
                        if (e.agentDraft == null) show() else showDraft(scope)
                        _loading.value = false
                    }
                    _error.value = null
                }
            } catch (e: ApiError) {
                _error.value = humanError(e)
                backoff = (backoff * 2).coerceAtMost(8000L)
            }
            _loading.value = false
            // Sleep until backoff expires OR connectivity/reconnect pulse fires.
            val waiter = launch { model.reconnectPulse.first() }
            val timer = launch { delay(backoff) }
            select<Unit> {
                waiter.onJoin { backoff = 1000L }
                timer.onJoin {}
            }
            waiter.cancel()
            timer.cancel()
        }
    }

    companion object {
        const val MAX_CACHED_EVENTS = 250
        /** How often a draft being written shows, at most (about 12 a second): smooth, without redoing the page per piece. */
        const val DRAFT_EVERY_MS = 80L
        /** The conversations kept on disk at most, the ones opened last (as the desktop keeps 10). */
        const val MAX_CACHED_SESSIONS = 10
        private const val SAVE_DELAY_MS = 300L

        fun cacheName(sessionId: String): String = "${sessionId.replace(Regex("[^a-zA-Z0-9._-]"), "_")}.json"

        /** Keeps the MAX_CACHED_SESSIONS conversations written last in dir, current among them. */
        internal fun prune(dir: File, current: File, keep: Int = MAX_CACHED_SESSIONS) {
            val files = dir.listFiles { f -> f.isFile && f.name.endsWith(".json") && f != current }.orEmpty()
                .sortedByDescending { it.lastModified() }
            files.drop(keep - 1).forEach { it.delete() }
        }
    }
}
