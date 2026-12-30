package io.aide.android.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.aide.android.api.AgentMode
import io.aide.android.api.ApiError
import io.aide.android.api.DSHBridge
import io.aide.android.api.DSHModel
import io.aide.android.api.DSHSession
import io.aide.android.api.DSHSessionEntry
import io.aide.android.api.DSHSessionOptionsResponse
import io.aide.android.api.DSHSessionQueueResponse
import io.aide.android.api.SessionEvent
import io.aide.android.model.humanError
import io.aide.android.model.AppModel
import io.aide.android.model.BridgeView
import io.aide.android.model.DSH_AGENT
import io.aide.android.model.SendWay
import io.aide.android.model.SendWays
import io.aide.android.model.Transcript
import io.aide.android.model.bridgeRow
import io.aide.android.model.bridgeSilentText
import io.aide.android.model.bridgeView
import io.aide.android.model.durationText
import io.aide.android.model.effortLabel
import io.aide.android.model.instantOrNull
import io.aide.android.model.modeLabel
import io.aide.android.model.modelMaker
import io.aide.android.model.modelTag
import java.time.Duration
import java.time.Instant
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

// DeepSeek Harness's own sessions on the owner's machines: those opened in DSH, or by another tool, which
// Aide did not start, listed on DSH's bot page (工单 #76, OwnSessions.kt), and here what DSH wrote of each. Read only until the owner
// takes one over (docs/dsh-takeover.md): then their messages go to it through the Aide plugin in DSH
// Desktop, into the turn that runs or queued after it, as DSH queues its own; what waits is shown under
// what was written (DSHWaiting.kt). A machine that can't be reached keeps
// its sessions here as last read, lost: their state last known, never shown as now (docs/session-states.md).

/** What the page says of the bridge plugin, or null when messages can go: why it does not answer where its machine says (工单 #307). */
fun dshBridgeProblem(b: DSHBridge?): String? = when (b?.offline) {
    "DSH_BRIDGE_OFFLINE_DSH_CLOSED" -> t("DSH Desktop isn’t open, so messages can’t go: just open it, nothing is wrong with the plugin.", "DSH Desktop 没开，发不了消息：打开它就行，插件没问题。")
    "DSH_BRIDGE_OFFLINE_RESTART" -> t("The Aide plugin is installed, but DSH Desktop hasn’t restarted yet, so messages can’t go: it takes effect once DSH Desktop restarts.", "Aide 插件装好了，但 DSH Desktop 还没重启，发不了消息：重启 DSH Desktop 后生效。")
    "DSH_BRIDGE_OFFLINE_STARTING" -> t("The Aide plugin in DSH Desktop isn’t online yet, so messages can’t go for now: it usually takes a minute or two.", "DSH Desktop 里的 Aide 插件还没上线，暂时发不了消息：一般一两分钟内就好。")
    "DSH_BRIDGE_OFFLINE_SILENT" -> bridgeSilentText(b)
    "DSH_BRIDGE_OFFLINE_UNKNOWN" -> t("The Aide plugin in DSH Desktop doesn’t answer, so messages can’t go. Open DSH Desktop if it isn’t open; if it is, reinstall the plugin.", "DSH Desktop 里的 Aide 插件没有响应，发不了消息。DSH Desktop 没开就先打开它；开着还这样，就重新安装插件。")
    else -> bridgeStateProblem(b)
}

private fun bridgeStateProblem(b: DSHBridge?): String? = when (b?.state) {
    "DSH_BRIDGE_STATE_RUNNING" -> null
    "DSH_BRIDGE_STATE_NOT_INSTALLED" -> t("DSH Desktop doesn't have the Aide plugin yet, so messages can't go.", "DSH Desktop 里还没有 Aide 插件，发不了消息。")
    "DSH_BRIDGE_STATE_NOT_RUNNING" -> t("The Aide plugin in DSH Desktop doesn't answer, so messages can't go.", "DSH Desktop 里的 Aide 插件没有响应，发不了消息。")
    "DSH_BRIDGE_STATE_INCOMPATIBLE" -> t("The Aide plugin in DSH Desktop can't be used.", "DSH Desktop 里的 Aide 插件用不了。")
    else -> t("Not known yet whether the Aide plugin in DSH Desktop runs.", "还不知道 DSH Desktop 里的 Aide 插件是否在运行。")
}

/** A message's id for DSH ("aide-" + 26 lowercase letters and digits), which drops a second one with it. */
fun newDSHRequestId(): String {
    val alphabet = "0123456789abcdefghijklmnopqrstuvwxyz"
    val r = java.security.SecureRandom()
    return "aide-" + (1..26).map { alphabet[r.nextInt(alphabet.length)] }.joinToString("")
}

fun dshStateText(s: DSHSession): String = when (s.state) {
    "DSH_SESSION_STATE_RUNNING" -> t("Running", "运行中")
    "DSH_SESSION_STATE_IDLE" -> t("Open in DSH", "在 DSH 中打开")
    "DSH_SESSION_STATE_ENDED" -> if (s.turnOpen) t("Ended mid-turn", "上一轮中断") else t("Ended", "已结束")
    else -> t("State unknown", "状态未知")
}

/** The state line of a listed session: DSH's word for it, or, its machine lost, that word as last known. */
fun dshEntryStateText(e: DSHSessionEntry, now: Instant = Instant.now()): String {
    val st = dshStateText(e.session)
    if (!e.lost) return st
    val silent = instantOrNull(e.readAt)?.let { Duration.between(it, now) } ?: Duration.ZERO
    return if (silent.isZero || silent.isNegative) t("Lost · last known $st", "失联 · 最后已知 $st")
    else t("Lost · last known $st · ${durationText(silent)} ago", "失联 · 最后已知 $st · ${durationText(silent)}前")
}

/** A model's key in the takeover's lists: its provider and model, its effort apart (工单 #226). */
internal fun dshModelKey(m: DSHModel?): String =
    if (m == null || (m.provider.isEmpty() && m.model.isEmpty())) "" else "${m.provider}\u0000${m.model}"

internal data class DSHModelChoice(
    val key: String,
    val provider: String,
    val model: String,
    val efforts: List<String>,
    val label: String,
    val sub: String,
    val tag: String,
    val maker: String?,
)

/**
 * DSH's models for the takeover sheet and compact composer chip (工单 #226): one row a model, named provider first
 * (工单 #117: "magpie · deepseek-v4-pro", the machine having named it without its route); its efforts go to the
 * effort control beside it, never a row each.
 */
internal fun dshModelChoices(options: DSHSessionOptionsResponse?): List<DSHModelChoice> {
    if (options == null) return emptyList()
    val names = options.models.map { it.modelName.ifEmpty { it.model } }
    return options.models.mapIndexed { i, m ->
        val name = names[i]
        val provider = m.providerName.ifEmpty { m.provider }
        val maker = modelMaker(listOf(m.provider, m.model, name).joinToString(" "))
        val tag = modelTag(name, names).ifEmpty { name.take(8) }
        DSHModelChoice(dshModelKey(DSHModel(m.provider, m.model)), m.provider, m.model, m.efforts, listOf(provider, name).filter { it.isNotEmpty() }.distinct().joinToString(" · "), "", tag, maker)
    }
}

/** The effort once another model is picked, as for every agent: kept where that model takes it, else its default. */
internal fun dshEffortFor(c: DSHModelChoice?, effort: String): String = if (c != null && effort in c.efforts) effort else ""

/**
 * What a message asks DSH to go on with (工单 #226): the model picked ("" the one it runs) with the effort picked, as
 * the one DSH sets; null when that is what the session runs.
 */
internal fun dshPickedModel(choices: List<DSHModelChoice>, current: DSHModel?, modelKey: String, effort: String): DSHModel? {
    val cur = current ?: DSHModel()
    val c = choices.firstOrNull { it.key == modelKey.ifEmpty { dshModelKey(cur) } }
    val want = DSHModel(c?.provider ?: cur.provider, c?.model ?: cur.model, effort)
    return if (want.provider.isEmpty() && want.model.isEmpty() || want == cur) null else want
}

/** Permission options for DSH takeover, localized with DSH's preset names and led by "Current". */
internal fun dshPermissionOptions(options: DSHSessionOptionsResponse?): List<ParamOption> {
    if (options == null || options.permissions.isEmpty()) return emptyList()
    val curId = options.currentPermission
    val curOpt = options.permissions.firstOrNull { it.id == curId }
    val curName = if (curId.isNotEmpty()) modeLabel(DSH_AGENT, AgentMode(curId, curOpt?.name.orEmpty())) else ""
    val defLabel = if (curName.isNotEmpty()) t("Current · $curName", "当前 · $curName") else t("Current permission", "跟随当前")
    return listOf(ParamOption("", defLabel)) + options.permissions.map { p ->
        ParamOption(p.id, modeLabel(DSH_AGENT, AgentMode(p.id, p.name)), p.description)
    }
}

private fun dshFolder(cwd: String): String = cwd.split('/', '\\').lastOrNull { it.isNotEmpty() }.orEmpty()

@Composable
internal fun DSHDot(s: DSHSession, lost: Boolean) {
    if (lost) {
        Box(Modifier.size(8.dp).border(1.5.dp, MaterialTheme.colorScheme.outlineVariant, CircleShape))
        return
    }
    val color = when (s.state) {
        "DSH_SESSION_STATE_RUNNING" -> aide.accent
        "DSH_SESSION_STATE_IDLE" -> aide.green
        else -> MaterialTheme.colorScheme.outlineVariant
    }
    Box(Modifier.size(8.dp).background(color, CircleShape))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DSHSessionPage(model: AppModel, entry: DSHSessionEntry, back: () -> Unit) {
    val world by model.world.collectAsState()
    var session by remember(entry) { mutableStateOf(entry.session) }
    var events by remember(entry) { mutableStateOf<List<SessionEvent>>(emptyList()) }
    var more by remember(entry) { mutableStateOf(false) }
    var loading by remember(entry) { mutableStateOf(true) }
    var error by remember(entry) { mutableStateOf(entry.session.error.ifEmpty { null }) }
    val scope = rememberCoroutineScope()
    suspend fun read(before: Long) {
        try {
            val r = model.api?.readDSHSession(entry.machineId, session.sessionId, before) ?: return
            if (r.session.sessionId.isNotEmpty()) session = r.session
            events = if (before > 0) r.events + events else r.events
            more = r.hasMoreBefore
            error = r.session.error.ifEmpty { null }
        } catch (e: ApiError) {
            error = humanError(e)
        }
        loading = false
    }
    /** What DSH wrote since: after the last event held, so the earlier pages read stay (its log only grows). */
    suspend fun readOn() {
        val last = events.lastOrNull()?.seq ?: return read(0)
        try {
            val r = model.api?.readDSHSession(entry.machineId, session.sessionId, afterSeq = last) ?: return
            if (r.hasMoreAfter) return read(0) // more came than a page: its last page, as when opened
            if (r.session.sessionId.isNotEmpty()) session = r.session
            events.lastOrNull()?.seq?.let { held -> r.events.filter { it.seq > held }.takeIf { it.isNotEmpty() }?.let { events = events + it } }
            error = r.session.error.ifEmpty { null }
        } catch (e: ApiError) {
            error = humanError(e)
        }
    }
    LaunchedEffect(entry) { if (entry.lost) loading = false else read(0) }
    val items = remember(events) { Transcript().also { t -> events.forEach(t::add) }.items() }
    val list = rememberLazyListState()
    // Its end followed while the owner is there, and only then (工单 #241); a message the owner sends goes back down with it.
    val follow = rememberFollowEnd(list, remember(items) { messageKeys(items) })
    var takeover by remember(entry) { mutableStateOf(entry.session.takeover) }
    var asking by remember(entry) { mutableStateOf(false) }
    var switchError by remember(entry) { mutableStateOf<String?>(null) }
    var bridge by remember(entry) { mutableStateOf<DSHBridge?>(null) }
    suspend fun readBridge() {
        try {
            bridge = model.api?.listDSHSessions()?.bridges?.firstOrNull { it.machineId == entry.machineId }?.bridge
        } catch (_: ApiError) {
        }
    }
    // Read again every 15 s while the page is open, as the desktop does: an install it asks for shows how it goes (工单 #307).
    LaunchedEffect(entry) {
        while (true) {
            readBridge()
            delay(15_000)
        }
    }
    val knownBridge = bridge ?: world.machines.firstOrNull { it.machineId == entry.machineId }?.status?.agents?.firstOrNull { it.name == DSH_AGENT }?.dshBridge
    // What waits in it, as last asked; null: not known, or its plugin can't say.
    var queue by remember(entry) { mutableStateOf<DSHSessionQueueResponse?>(null) }
    var justSent by remember(entry) { mutableStateOf<DSHJustSent?>(null) }
    val canQueue = takeover && !entry.lost && knownBridge?.queue == true && dshBridgeProblem(knownBridge) == null
    /** The queue first, then what DSH wrote: a message it took up in between is seen once it is written, never lost. */
    suspend fun follows() {
        val q = if (!canQueue) null else try {
            model.api?.dshSessionQueue(entry.machineId, session.sessionId)
        } catch (_: ApiError) {
            null
        }
        readOn()
        queue = q
    }
    val waiting = remember(events, queue) { dshWaiting(events, queue?.items.orEmpty()) }
    val pending = remember(events, queue, justSent) { dshJustSent(events, queue?.items.orEmpty(), justSent) }
    LaunchedEffect(pending) { justSent = pending }
    // As the plugin says it of now; else as DSH's log has it.
    val running = queue?.running ?: (session.state == "DSH_SESSION_STATE_RUNNING")
    // Often while something of it moves, a turn or a message that waits; else as the bridge is.
    val moves = running || takeover && (waiting.isNotEmpty() || pending != null)
    LaunchedEffect(entry, canQueue, moves) {
        if (entry.lost) return@LaunchedEffect
        if (canQueue) follows()
        while (true) {
            delay(if (moves) 3_000 else 15_000)
            if (!loading) follows()
        }
    }
    suspend fun setOn(on: Boolean) {
        switchError = null
        try {
            val res = model.api?.setDSHTakeover(entry.machineId, session.sessionId, on)
            res?.session?.let { updated ->
                if (updated.sessionId.isNotEmpty()) session = updated
                takeover = updated.takeover
            }
            asking = false
        } catch (e: ApiError) {
            switchError = humanError(e)
            asking = false
        }
    }
    if (asking) {
        IosAlert(
            onDismissRequest = { asking = false },
            title = t("Take over this session?", "开启接管？"),
            actions = listOf(
                AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { asking = false },
                AlertAction(t("Take Over", "开启接管"), AlertRole.Preferred) { scope.launch { setOn(true) } },
            ),
        ) {
            WritesTo(world, entry.machineId)
            Text(
                t(
                    "You can send this session messages and stop its turn from Aide; they go to DSH through the Aide plugin in DSH Desktop and show there too.\n\nWhile a turn runs, a message goes into that turn or waits for the next one, as you choose; one that waits can be changed, sent now or deleted.\n\nTurning it off makes it read only again; the session in DSH is unaffected.",
                    "开启后可以从 Aide 给这个会话发消息、打断它；消息经 DSH Desktop 里的 Aide 插件交给 DSH，DSH Desktop 里同步可见。\n\n会话正在运行时，可以选插话（进当前这一轮）或排队（等这一轮跑完）；排队的消息可以修改、直接发送或删除。\n\n关闭接管后回到只读，DSH 里的会话不受影响。",
                ),
                textAlign = TextAlign.Center,
            )
        }
    }
    val liveEntry = entry.copy(session = session)
    Scaffold(snackbarHost = { PageFeedback(model) }, topBar = {
        Column {
            // The same frame as every session page (统一稿 B): DSH's face, its state's dot on the corner.
            NavBar(back, lead = {
                SessionLead(DSH_AGENT) {
                    CornerDot(
                        when (session.state) {
                            // Running is the accent, as an Aide session's; its turn over and open, green (orange is only "asks you").
                            "DSH_SESSION_STATE_RUNNING" -> aide.accent
                            "DSH_SESSION_STATE_IDLE" -> aide.green
                            else -> aide.disabled
                        },
                        ring = entry.lost,
                    )
                }
            }) {
                SessionTitle(
                    session.title.ifEmpty { session.sessionId },
                    subLine(dshEntryStateText(liveEntry), session.agentPreset, dshFolder(session.cwd)),
                    world,
                    entry.machineId,
                )
            }
            SessionContextStrip(session.cwd, if (takeover) t("Taken over", "接管中") else t("Read only", "只读"), if (takeover) Tone.Live else Tone.Quiet)
        }
    }, bottomBar = {
        // Always there (the owner's ruling, 2026-11-21): read only until taken over, the switch in it, beside sending.
        // Lost: nothing can be sent to it, nor its switch changed, until its machine is back.
        if (!entry.lost) Column(
            Modifier.windowInsetsPadding(
                androidx.compose.foundation.layout.WindowInsets.navigationBars.union(androidx.compose.foundation.layout.WindowInsets.ime),
            ),
        ) {
            DSHComposer(
                model = model,
                entry = liveEntry,
                bridge = knownBridge,
                running = running,
                takeover = takeover,
                switchError = switchError,
                setTakeover = { on -> if (on) asking = true else scope.launch { setOn(false) } },
                sent = { m ->
                    if (m != null) justSent = m.copy(after = events.lastOrNull()?.seq ?: 0)
                    // Stopped by a plugin before 0.10.0, DSH also dropped what waited: it never comes.
                    else if (!canQueue) justSent = null
                    follow.toEnd(smooth = true)
                    scope.launch { follows(); delay(1500); follows() }
                },
                failed = ::readBridge,
            )
        }
    }) { pad ->
        Box(Modifier.fillMaxSize().padding(pad)) {
            if (loading) {
                ActivityIndicator(Modifier.align(Alignment.Center), size = 28.dp)
            } else {
                LazyColumn(
                    Modifier.fillMaxSize(),
                    state = list,
                    contentPadding = PaddingValues(vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    error?.let { item(key = "err") { Text(it, Modifier.padding(horizontal = 16.dp, vertical = 4.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) } }
                    if (more) {
                        item(key = "earlier") {
                            EarlierButton(scope) { follow.hold(); read(events.firstOrNull()?.seq ?: 0) }
                        }
                    }
                    items(items, key = { it.key }) {
                        Box(Modifier.animateItem(fadeInSpec = tween(Motion.Medium), placementSpec = tween(Motion.Medium, easing = Motion.EaseOut))) {
                            ItemView(it, dsh = true, agent = "DSH")
                        }
                    }
                    if (entry.lost) {
                        val name = entry.machineName.ifEmpty { entry.machineId }
                        item(key = "lost") {
                            Text(
                                t("$name can't be reached: what is shown is as last read. Its conversation can be read once it is back.", "$name 连不上：这里显示的是最后一次读到的样子，内容要等它重新连上才能读。"),
                                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                textAlign = TextAlign.Center,
                            )
                        }
                    } else if (items.isEmpty() && error == null && waiting.isEmpty() && pending == null) {
                        item(key = "empty") {
                            Text(
                                t("Nothing written yet.", "还没有内容。"),
                                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                    if (takeover && !entry.lost) {
                        items(waiting, key = { "waiting:${it.itemId}" }) { q ->
                            DSHWaitingRow(model, entry.machineId, session.sessionId, q, running) { now -> if (now != null) queue = now else scope.launch { follows() } }
                        }
                        pending?.takeIf { !it.inQueue }?.let { item(key = "just:${it.requestId}") { DSHJustSentRow(it) } }
                    }
                }
                // Over the list's foot, above the composer (the bottom bar).
                ToBottomPill(follow, Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp))
            }
        }
    }
}

/**
 * Taken over: the owner's message to the session, through the bridge plugin in DSH Desktop. While a turn
 * runs it goes into that turn or waits for the next one, as the owner chooses (it waits, with a plugin
 * before 0.10.0). A failure says what to do and keeps the text; a timeout keeps the message's
 * id too, so sending again can't make two.
 */
@Composable
private fun DSHComposer(
    model: AppModel,
    entry: DSHSessionEntry,
    bridge: DSHBridge?,
    running: Boolean,
    takeover: Boolean,
    switchError: String?,
    setTakeover: (Boolean) -> Unit,
    /** The message that went; null: the turn was stopped. */
    sent: (DSHJustSent?) -> Unit,
    failed: suspend () -> Unit,
) {
    val world by model.world.collectAsState()
    val s = entry.session
    val problem = if (takeover) dshBridgeProblem(bridge) else null
    // As in Aide's own sessions (工单 #302): into the turn unless the owner chose otherwise, which holds for that turn.
    var chosenWay by remember(s.sessionId) { mutableStateOf<SendWay?>(null) }
    LaunchedEffect(running) { if (!running) chosenWay = null }
    val queueNeed = if (!takeover || problem != null || bridge == null) DSHFilesNeed.NONE else dshQueueNeed(bridge)
    val way = if (!running || !takeover || problem != null || bridge == null || queueNeed != DSHFilesNeed.NONE) null
    else SendWayChoice(SendWays.STEER, chosenWay ?: SendWay.STEER) { chosenWay = it }
    // Running, but out of date (工单 #283): messages still go; not called fine, with the way to the new one.
    val old = bridge?.takeIf { takeover && problem == null && it.outdated }
    val outdated = if (old != null) {
        if (old.version.isNotEmpty() && old.latestVersion.isNotEmpty()) t(
            "The Aide plugin in DSH Desktop is out of date (${old.version}; latest ${old.latestVersion}): messages may not go, and sessions can’t be taken over. Install the new one first.",
            "DSH Desktop 里的 Aide 插件过旧（${old.version}，最新 ${old.latestVersion}）：消息可能发不过去，也接管不了会话。先装新版。",
        ) else t(
            "The Aide plugin in DSH Desktop is out of date: messages may not go, and sessions can’t be taken over. Install the new one first.",
            "DSH Desktop 里的 Aide 插件过旧：消息可能发不过去，也接管不了会话。先装新版。",
        )
    } else null
    var text by remember(s.sessionId) { mutableStateOf("") }
    var reqId by remember(s.sessionId) { mutableStateOf("") }
    var busy by remember(s.sessionId) { mutableStateOf(false) }
    var note by remember(s.sessionId) { mutableStateOf<String?>(null) }
    // Messages and stops so far: an answer that comes after a later one started does not say over it.
    val acts = remember(s.sessionId) { AtomicInteger() }
    var error by remember(s.sessionId) { mutableStateOf<String?>(null) }
    // Files with a message (工单 #315), where the plugin there takes them: what must be updated first is said otherwise.
    val attach = rememberAttachments(s.sessionId)
    val blocked = if (problem != null || bridge == null) "" else when (dshFilesNeed(bridge)) {
        DSHFilesNeed.NONE -> ""
        DSHFilesNeed.PLUGIN -> t("The plugin is too old to send files. Install the new one above, then add them again.", "插件版本过旧，发不了附件。先在上面装新版，装好再加。")
        DSHFilesNeed.MACHINE -> t("Aide on that computer is too old to send files. Update it, then install the DSH plugin from here once more.", "那台电脑上的 Aide 版本过旧，发不了附件。先更新它，再从这里装一次 DSH 插件。")
    }
    LaunchedEffect(blocked) { attach.blocked = blocked; attach.refused = emptyList() }
    LaunchedEffect(attach.files.map { it.id }) { reqId = "" } // with other files, another message
    var options by remember(s.sessionId) { mutableStateOf<DSHSessionOptionsResponse?>(null) }
    var modelKey by remember(s.sessionId) { mutableStateOf("") }
    // The effort: what the session runs until another is picked (工单 #226: its own control, not model rows).
    var effort by remember(s.sessionId) { mutableStateOf("") }
    var permission by remember(s.sessionId) { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    LaunchedEffect(takeover, problem, entry.machineId, s.sessionId) {
        if (!takeover || problem != null) return@LaunchedEffect
        options = try {
            model.api?.dshSessionOptions(entry.machineId, s.sessionId)
        } catch (_: ApiError) {
            null
        }
    }

    val modelChoices = remember(options) { dshModelChoices(options) }
    val currentModelKey = remember(options) { dshModelKey(options?.currentModel) }
    val currentModelChoice = remember(modelChoices, currentModelKey) { modelChoices.firstOrNull { it.key == currentModelKey } }
    LaunchedEffect(options) { effort = options?.currentModel?.effort.orEmpty() }
    val chosenModel = if (modelKey.isEmpty()) currentModelChoice else modelChoices.firstOrNull { it.key == modelKey }
    val permOptions = remember(options) { dshPermissionOptions(options) }
    val activePerm = permission.ifEmpty { options?.currentPermission.orEmpty() }

    fun send() {
        if (!takeover || busy || (text.isBlank() && attach.files.isEmpty()) || problem != null) return
        if (attach.files.isNotEmpty() && blocked.isNotEmpty()) return attach.refuse(blocked)
        if (reqId.isEmpty()) reqId = newDSHRequestId()
        busy = true
        error = null
        note = null
        val act = acts.incrementAndGet()
        val pickedModel = dshPickedModel(modelChoices, options?.currentModel, modelKey, effort)
        val pickedPerm = permission.takeIf { it.isNotEmpty() && it != options?.currentPermission.orEmpty() }.orEmpty()
        scope.launch {
            try {
                val r = model.api?.sendDSHMessage(entry.machineId, s.sessionId, text, reqId, pickedModel, pickedPerm, attach.wire(), steer = way?.way == SendWay.STEER)
                val went = DSHJustSent(r?.requestId.orEmpty().ifEmpty { reqId }, text, attach.files.size, r?.steered == true)
                text = ""
                attach.clear()
                reqId = ""
                if (act == acts.get()) note = when {
                    went.steered -> t("Steered in: DSH sees it at its next step.", "已插话：DSH 走到下一步就会看到。")
                    running -> t("Queued: DSH takes it up when this turn ends.", "已排队：这一轮结束后 DSH 接着处理。")
                    else -> t("Sent.", "已发送。")
                }
                sent(went)
            } catch (e: ApiError) {
                if (e.code != "deadline_exceeded") reqId = ""
                error = humanError(e)
                failed()
            }
            busy = false
        }
    }

    fun interrupt() {
        scope.launch {
            error = null
            note = null
            val act = acts.incrementAndGet()
            try {
                val r = model.api?.interruptDSHSession(entry.machineId, s.sessionId)
                if (act == acts.get()) note = if (r?.interrupted == true) t("Stopped this turn.", "已打断这一轮。") else t("This turn has already ended, so there is nothing to stop: no turn of this session runs in DSH Desktop now.", "这一轮已经结束，不用再打断：DSH Desktop 里这个会话现在没有在运行的一轮。")
                sent(null)
            } catch (e: ApiError) {
                error = humanError(e)
            }
        }
    }

    val errText = switchError ?: error
    val composerState = when {
        busy -> ComposerState.Sending
        errText != null -> ComposerState.Failed(errText)
        note != null -> ComposerState.Done(note!!)
        else -> ComposerState.Idle
    }
    val placeholder = when {
        !takeover -> t("Turn on Take Over to send this session messages", "开启接管后可向此会话发送消息")
        running && way == null -> t("A turn is running: this waits for the next turn", "会话正在运行：这条消息会排到这一轮之后")
        else -> t("Message this session", "给这个会话发消息")
    }

    // While a turn runs, the same run bar as every session page, 打断 in it once taken over (统一稿 B).
    if (running) RunBar(
        if (takeover && way == null) t("Running · new messages wait for this turn", "运行中 · 新消息排在这一轮之后") else t("Running", "运行中"),
        if (takeover) ::interrupt else null,
        enabled = problem == null,
    )
    // Not there, or not coming up (工单 #307): why, then installing it, here, and how that goes.
    val plugin = if (problem != null) bridgeRow(bridge, null).takeIf { it.install || it.installSession.isNotEmpty() } else null
    val m = world.machines.firstOrNull { it.machineId == entry.machineId }
    if (plugin != null && m != null) Column(Modifier.fillMaxWidth().padding(horizontal = 22.dp, vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(problem.orEmpty(), style = MaterialTheme.typography.labelMedium, color = Warning)
        val at = bridgeView(bridge)
        if (at == BridgeView.INSTALLING || at == BridgeView.INSTALL_FAILED) Text("${plugin.text} ${plugin.lacks.orEmpty()}", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        PluginInstall(model, m, plugin, handed = failed)
    }
    if (running && queueNeed != DSHFilesNeed.NONE) Text(
        if (queueNeed == DSHFilesNeed.PLUGIN) t("To steer into the running turn, or change what waits, the plugin must be updated: install the new one. Until then a message waits for the next turn.", "要插话或修改排队的消息，得先更新插件：装上新版。装好之前，消息会排到下一轮。")
        else t("To steer into the running turn, or change what waits, update Aide on that computer, then install the DSH plugin from here once more. Until then a message waits for the next turn.", "要插话或修改排队的消息，得先更新那台电脑上的 Aide，再从这里装一次 DSH 插件。在那之前，消息会排到下一轮。"),
        Modifier.fillMaxWidth().padding(horizontal = 22.dp, vertical = 4.dp), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    Composer(
        value = text,
        onChange = { text = it; reqId = ""; if (error != null) error = null },
        onSend = ::send,
        placeholder = placeholder,
        state = composerState,
        enabled = takeover && !busy,
        canSend = problem == null,
        why = problem?.takeIf { plugin == null || m == null }?.let { ComposerWhy(it, warn = true) }
            ?: outdated?.let { ComposerWhy(it, warn = true, action = t("Have DSH install it", "让 DSH 装好它") to { scope.launch { model.installDSHBridge(entry.machineId) }; Unit }) },
        chips = {
            // The switch, beside sending: off, the box above can't be written in.
            TakeoverChip(checked = takeover, onCheckedChange = setTakeover)
            if (takeover && modelChoices.isNotEmpty()) {
                DSHModelControl(modelChoices, currentModelChoice, options?.currentModel?.effort.orEmpty(), modelKey) {
                    modelKey = it
                    effort = dshEffortFor(if (it.isEmpty()) currentModelChoice else modelChoices.firstOrNull { c -> c.key == it }, effort)
                }
                EffortControl(DSH_AGENT, chosenModel?.efforts.orEmpty(), effort, t("This model has no reasoning effort to choose: DSH runs it as it is.", "这个模型没有可选的推理强度：DSH 按它本身的设置跑。")) { effort = it }
            }
            if (takeover && permOptions.isNotEmpty()) {
                ModeControl(
                    agent = DSH_AGENT,
                    label = t("Permission", "权限"),
                    value = permission,
                    options = permOptions,
                    caution = activePerm == "danger-full-access",
                ) { permission = it }
            }
        },
        telemetry = {
            WritesTo(world, entry.machineId, style = MaterialTheme.typography.labelSmall)
        },
        attach = attach.takeIf { takeover },
        way = way?.let { { SendWayChooser("DSH", SendWayChoice(it.ways, it.way) { w -> reqId = ""; it.choose(w) }) } },
        sendLabel = way?.label,
    )
}

/** What must be updated before files can go with a message to a DSH session (工单 #315; the desktop's dshFilesNeed). */
enum class DSHFilesNeed { NONE, PLUGIN, MACHINE }

/** The plugin, when that machine's Aide brings one that takes files (0.8.0 on); else that Aide, which would drop them without a word. */
fun dshFilesNeed(b: DSHBridge): DSHFilesNeed {
    return if (b.attachments) DSHFilesNeed.NONE else brings(b, 8)
}

/** The same for steering a message into the turn that runs and for changing what waits: plugin 0.10.0 on. */
fun dshQueueNeed(b: DSHBridge): DSHFilesNeed = if (b.queue) DSHFilesNeed.NONE else brings(b, 10)

private fun brings(b: DSHBridge, minor: Int): DSHFilesNeed {
    val v = b.latestVersion.split('.').map { it.toIntOrNull() ?: 0 }
    return if (v[0] > 0 || (v.getOrNull(1) ?: 0) >= minor) DSHFilesNeed.PLUGIN else DSHFilesNeed.MACHINE
}

/** Compact Fluent takeover switch pill inside the composer toolbar, sized to match ParamButton. */
@Composable
private fun TakeoverChip(checked: Boolean, onCheckedChange: (Boolean) -> Unit) {
    val pos by animateFloatAsState(if (checked) 1f else 0f, tween(Motion.Short, easing = Motion.EaseOut), label = "takeover")
    val pillBg = if (checked) aide.accentSubtle else aide.fill
    val pillFg = if (checked) aide.blueOnSubtle else MaterialTheme.colorScheme.onSurfaceVariant
    val trackBg = lerp(Color.Transparent, aide.accent, pos)
    val trackBorder = lerp(aide.controlStrong, aide.accent, pos)
    val knobColor = lerp(aide.controlStrong, Color.White, pos)
    Row(
        Modifier.heightIn(min = 30.dp).clip(RoundedCornerShape(Radius.Md)).background(pillBg)
            .toggleable(
                value = checked,
                interactionSource = remember { MutableInteractionSource() },
                indication = Highlight(aide.pressed),
                role = Role.Switch,
                onValueChange = onCheckedChange,
            )
            .padding(horizontal = 8.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box(
            Modifier.size(26.dp, 15.dp).clip(CircleShape)
                .background(trackBg).border(1.dp, trackBorder, CircleShape),
        ) {
            Box(
                Modifier.offset { IntOffset((3.dp + 11.dp * pos).roundToPx(), 3.dp.roundToPx()) }
                    .size(9.dp).background(knobColor, CircleShape),
            )
        }
        Text(
            t("Take over", "接管"),
            style = IosType.Caption,
            fontWeight = FontWeight.Medium,
            color = pillFg,
            maxLines = 1,
            softWrap = false,
        )
    }
}

/** Compact model selector for DSH takeover, matching ParamControls' ModelControl look & bottom sheet: one row a model (工单 #226). */
@Composable
private fun DSHModelControl(
    choices: List<DSHModelChoice>,
    current: DSHModelChoice?,
    currentEffort: String,
    value: String,
    onChange: (String) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    val picked = if (value.isEmpty()) current else choices.firstOrNull { it.key == value }
    // What the session runs, its effort said beside it: a state, not a row of the list (工单 #226).
    val runs = current?.let { c -> listOf(c.label, if (currentEffort.isEmpty()) "" else effortLabel(currentEffort)).filter { it.isNotEmpty() }.joinToString(" · ") }
    val defTitle = runs?.let { t("Current · $it", "当前 · $it") } ?: t("Current model", "跟随当前")
    val shown = if (value.isEmpty()) defTitle else picked?.label ?: defTitle
    val tag = picked?.tag.orEmpty().ifEmpty { t("Current", "当前") }
    ParamButton(
        described = t("Model: $shown. Tap to change", "模型：$shown，点按可更换"),
        tuned = value.isNotEmpty(),
        onClick = { open = true },
    ) {
        AppFace(picked?.maker ?: DSH_AGENT, 16)
        Mark(tag)
    }
    if (!open) return
    val options = listOf(ParamOption("", defTitle, current?.sub.orEmpty())) +
        choices.map { ParamOption(it.key, it.label, it.sub) }
    ParamSheet(t("Model", "模型"), value, options, emptyList(), onChange) { open = false }
}
