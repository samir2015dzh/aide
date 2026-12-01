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
import io.aide.android.api.SessionEvent
import io.aide.android.model.humanError
import io.aide.android.model.AppModel
import io.aide.android.model.DSH_AGENT
import io.aide.android.model.Transcript
import io.aide.android.model.durationText
import io.aide.android.model.effortLabel
import io.aide.android.model.instantOrNull
import io.aide.android.model.modeLabel
import io.aide.android.model.modelMaker
import io.aide.android.model.modelTag
import java.time.Duration
import java.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

// DeepSeek Harness's own sessions on the owner's machines: those opened in DSH, or by another tool, which
// Aide did not start, listed on DSH's bot page (工单 #76, OwnSessions.kt), and here what DSH wrote of each. Read only until the owner
// takes one over (docs/dsh-takeover.md): then their messages go to it through the Aide plugin in DSH
// Desktop, queued after a turn that runs, as DSH queues its own. A machine that can't be reached keeps
// its sessions here as last read, lost: their state last known, never shown as now (docs/session-states.md).

/** What the page says of the bridge plugin, or null when messages can go. */
fun dshBridgeProblem(b: DSHBridge?): String? = when (b?.state) {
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
        "DSH_SESSION_STATE_RUNNING" -> Positive
        "DSH_SESSION_STATE_IDLE" -> Warning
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
    LaunchedEffect(entry) { if (entry.lost) loading = false else read(0) }
    val items = remember(events) { Transcript().also { t -> events.forEach(t::add) }.items() }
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
    LaunchedEffect(entry) { readBridge() }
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
                    "You can send this session messages and stop its turn from Aide; they go to DSH through the Aide plugin in DSH Desktop and show there too.\n\nWhile a turn runs, a message waits for the next turn, as one typed in DSH would.\n\nTurning it off makes it read only again; the session in DSH is unaffected.",
                    "开启后可以从 Aide 给这个会话发消息、打断它；消息经 DSH Desktop 里的 Aide 插件交给 DSH，DSH Desktop 里同步可见。\n\n会话正在运行时，消息会排到这一轮之后，和在 DSH 里输入一样。\n\n关闭接管后回到只读，DSH 里的会话不受影响。",
                ),
                textAlign = TextAlign.Center,
            )
        }
    }
    val liveEntry = entry.copy(session = session)
    val subLine = listOf(dshEntryStateText(liveEntry), dshFolder(session.cwd)).filter { it.isNotEmpty() }.joinToString(" · ")
    Scaffold(snackbarHost = { PageFeedback(model) }, topBar = {
        NavBar(back) {
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    DSHDot(session, entry.lost)
                    Text(session.title.ifEmpty { session.sessionId }, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(
                        subLine,
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    MachineTag(world, entry.machineId)
                }
            }
        }
    }, bottomBar = {
        // Always there (the owner's ruling, 2026-11-21): read only until taken over, the switch in it, beside sending.
        // Lost: nothing can be sent to it, nor its switch changed, until its machine is back.
        if (!entry.lost) Box(
            Modifier.windowInsetsPadding(
                androidx.compose.foundation.layout.WindowInsets.navigationBars.union(androidx.compose.foundation.layout.WindowInsets.ime),
            ),
        ) {
            DSHComposer(
                model = model,
                entry = liveEntry,
                bridge = bridge ?: world.machines.firstOrNull { it.machineId == entry.machineId }?.status?.agents?.firstOrNull { it.name == DSH_AGENT }?.dshBridge,
                takeover = takeover,
                switchError = switchError,
                setTakeover = { on -> if (on) asking = true else scope.launch { setOn(false) } },
                sent = { scope.launch { delay(1500); read(0) } },
                failed = { scope.launch { readBridge() } },
            )
        }
    }) { pad ->
        Box(Modifier.fillMaxSize().padding(pad)) {
            if (loading) {
                ActivityIndicator(Modifier.align(Alignment.Center), size = 28.dp)
            } else {
                val list = rememberLazyListState()
                val lastKey = items.lastOrNull()?.key
                LaunchedEffect(lastKey) {
                    if (items.isEmpty()) return@LaunchedEffect
                    val info = list.layoutInfo
                    val total = info.totalItemsCount
                    val last = info.visibleItemsInfo.lastOrNull()?.index ?: -1
                    if (total > 0 && last < 0) list.scrollToItem(total - 1)
                    else if (total > 0 && last >= total - 3) list.animateScrollToItem(total - 1)
                }
                LazyColumn(
                    Modifier.fillMaxSize(),
                    state = list,
                    contentPadding = PaddingValues(vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (session.cwd.isNotEmpty()) {
                        item(key = "cwd-note") { OwnMetaNote(session.cwd) }
                    }
                    error?.let { item(key = "err") { Text(it, Modifier.padding(horizontal = 16.dp, vertical = 4.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) } }
                    if (more) {
                        item(key = "earlier") {
                            Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                                PlainButton(onClick = { scope.launch { read(events.firstOrNull()?.seq ?: 0) } }) {
                                    Text(t("Earlier", "更早"))
                                }
                            }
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
                    } else if (items.isEmpty() && error == null) {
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
                }
            }
        }
    }
}

/** Quiet scrollable metadata strip at the top of native sessions (folder / read-only context). */
@Composable
internal fun OwnMetaNote(text: String) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp)
            .clip(RoundedCornerShape(Radius.Md)).background(aide.fill)
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text,
            style = MaterialTheme.typography.labelSmall,
            fontFamily = FontFamily.Monospace,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/**
 * Taken over: the owner's message to the session, through the bridge plugin in DSH Desktop. It waits for
 * the next turn when one runs. A failure says what to do and keeps the text; a timeout keeps the message's
 * id too, so sending again can't make two.
 */
@Composable
private fun DSHComposer(
    model: AppModel,
    entry: DSHSessionEntry,
    bridge: DSHBridge?,
    takeover: Boolean,
    switchError: String?,
    setTakeover: (Boolean) -> Unit,
    sent: () -> Unit,
    failed: () -> Unit,
) {
    val world by model.world.collectAsState()
    val s = entry.session
    val running = s.state == "DSH_SESSION_STATE_RUNNING"
    val problem = if (takeover) dshBridgeProblem(bridge) else null
    var text by remember(s.sessionId) { mutableStateOf("") }
    var reqId by remember(s.sessionId) { mutableStateOf("") }
    var busy by remember(s.sessionId) { mutableStateOf(false) }
    var note by remember(s.sessionId) { mutableStateOf<String?>(null) }
    var error by remember(s.sessionId) { mutableStateOf<String?>(null) }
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
        if (!takeover || busy || text.isBlank() || problem != null) return
        if (reqId.isEmpty()) reqId = newDSHRequestId()
        busy = true
        error = null
        note = null
        val pickedModel = dshPickedModel(modelChoices, options?.currentModel, modelKey, effort)
        val pickedPerm = permission.takeIf { it.isNotEmpty() && it != options?.currentPermission.orEmpty() }.orEmpty()
        scope.launch {
            try {
                model.api?.sendDSHMessage(entry.machineId, s.sessionId, text, reqId, pickedModel, pickedPerm)
                text = ""
                reqId = ""
                note = if (running) t("Queued: DSH takes it up when this turn ends.", "已排队：这一轮结束后 DSH 接着处理。") else t("Sent.", "已发送。")
                sent()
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
            try {
                val r = model.api?.interruptDSHSession(entry.machineId, s.sessionId)
                note = if (r?.interrupted == true) t("Stopped this turn.", "已打断这一轮。") else t("This turn has already ended, so there is nothing to stop: no turn of this session runs in DSH Desktop now.", "这一轮已经结束，不用再打断：DSH Desktop 里这个会话现在没有在运行的一轮。")
                sent()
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
        running -> t("A turn is running: this waits for the next turn", "会话正在运行：这条消息会排到这一轮之后")
        else -> t("Message this session", "给这个会话发消息")
    }

    Composer(
        value = text,
        onChange = { text = it; reqId = ""; if (error != null) error = null },
        onSend = ::send,
        placeholder = placeholder,
        state = composerState,
        enabled = takeover && !busy,
        canSend = problem == null,
        why = problem?.let { ComposerWhy(it, warn = true) },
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
        actions = if (takeover && running) ({
            DSHStopChip(enabled = problem == null, onClick = ::interrupt)
        }) else null,
        telemetry = {
            WritesTo(world, entry.machineId, style = MaterialTheme.typography.labelSmall)
        },
    )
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
        Modifier.heightIn(min = 30.dp).clip(RoundedCornerShape(9.dp)).background(pillBg)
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
            fontSize = 12.sp,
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

/** Compact destructive stop pill beside the send button while a taken-over DSH turn runs. */
@Composable
private fun DSHStopChip(enabled: Boolean, onClick: () -> Unit) {
    val bg = if (enabled) aide.redSubtle else aide.fill
    val fg = if (enabled) aide.redText else aide.disabled
    Box(
        Modifier.heightIn(min = 30.dp).clip(RoundedCornerShape(9.dp)).background(bg)
            .then(if (enabled) Modifier.pressable(onClick) else Modifier)
            .padding(horizontal = 10.dp, vertical = 5.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(t("Stop", "打断"), fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = fg, maxLines = 1, softWrap = false)
    }
}
