package io.aide.android.ui

import androidx.compose.animation.core.animateFloat
import androidx.compose.ui.draw.drawBehind
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.heightIn
import androidx.compose.ui.draw.shadow
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.selection.selectable
import androidx.compose.ui.semantics.Role
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.aide.android.api.CreateRoomMember
import io.aide.android.api.CreateRoomRequest
import io.aide.android.api.Room
import io.aide.android.api.RoomMemberCheck
import io.aide.android.api.RoomMessage
import io.aide.android.api.RoomPatch
import io.aide.android.model.AppModel
import io.aide.android.model.Bot
import io.aide.android.model.DELIVERY_FAILED
import io.aide.android.model.DELIVERY_REFUSED
import io.aide.android.model.reachProblem
import io.aide.android.model.reachedNobody
import io.aide.android.model.resendable
import io.aide.android.model.roster
import io.aide.android.model.timeLines
import io.aide.android.model.unreachableKey
import java.time.Instant
import java.util.UUID
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

// Rooms (ROOMS-DESIGN-2026-11-22, G2-b/c) on the phone, as on the desktop: in the roster above the bots, each with
// its line and what the owner has not read; a room's page with its members, how it is run, and its timeline.

const val MANUAL = "ROOM_MODE_MANUAL"
const val ROUNDTABLE = "ROOM_MODE_ROUNDTABLE"
const val LIGHT = "ROOM_MODE_LIGHT"
const val DESIGNATED = "ROOM_MODE_DESIGNATED"
const val PARALLEL = "ROOM_MODE_PARALLEL"
const val INDEPENDENT = "ROOM_MODE_INDEPENDENT"

/** A room's state in a line, in the desktop's words. A round is a hand-on from bot to bot. */
fun roomLine(r: Room): String = when {
    r.shadow -> r.lastLine.ifEmpty { t("Agent conversation · read-only", "Agent 间对话 · 只读") }
    r.run == "ROOM_RUN_RUNNING" -> when {
        r.mode == LIGHT -> t("Light chat · waiting for reply", "轻聊中 · 等回复")
        r.mode != ROUNDTABLE -> t("Waiting for a bot", "等 bot 回话")
        r.round == 0 -> t("Round table started · up to ${r.maxRounds} hand-ons", "圆桌开始 · 最多接力 ${r.maxRounds} 轮")
        else -> t("Round table · hand-on ${r.round}/${r.maxRounds}", "圆桌接力中 · 第 ${r.round}/${r.maxRounds} 轮")
    }
    r.run == "ROOM_RUN_PAUSED" -> t("Paused", "已暂停")
    r.run == "ROOM_RUN_STOPPED_LIMIT" -> t("Stopped at the round limit", "到达轮次上限，已停")
    r.run == "ROOM_RUN_STOPPED_OWNER" -> t("You stopped it", "你停下了")
    else -> r.lastLine.ifEmpty { t("Waiting for you", "等你") }
}

/** Replies waiting at the post office for a room's away host (工单 #74), from the other machines' status. */
private fun waitingLine(r: Room, outbox: List<io.aide.android.api.RoomOutbox>): String? = outbox.filter { it.roomId == r.roomId }.sumOf { it.replies }.takeIf { it > 0 }?.let {
    t("$it replies wait for the machine keeping the room", "$it 条回复等负责房间的机器上线")
}

/** The roster's rooms: a header with a button to make one, a row each. */
fun LazyListScope.roomItems(rooms: List<Room>, open: (Room) -> Unit, create: () -> Unit, outbox: List<io.aide.android.api.RoomOutbox> = emptyList(), bots: List<Bot> = emptyList()) {
    item(key = "rooms-h") {
        Row(Modifier.padding(top = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.weight(1f)) { SectionHeader(t("Rooms", "房间"), count = rooms.size.takeIf { it > 0 }) }
            PlainButton(onClick = create, modifier = Modifier.padding(top = 14.dp)) { Text(t("New room", "新建房间")) }
        }
    }
    if (rooms.isEmpty()) item(key = "rooms-none") {
        Text(t("No room yet: bring a few bots together.", "还没有房间：拉几个 bot 进来一起干活。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
    }
    rooms.forEachIndexed { i, r ->
        item(key = "room-${r.roomId}", contentType = "room") {
            Box(Modifier.groupRow(i, rooms.size, inset = 68.dp)) {
                Row(Modifier.fillMaxWidth().rowPress { open(r) }.padding(start = 16.dp, end = 12.dp, top = 11.dp, bottom = 11.dp), verticalAlignment = Alignment.CenterVertically) {
                    RoomFaces(r, bots, 40)
                    HSpace(12)
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(r.name, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                            if (r.shadow) {
                                HSpace(6)
                                StatusPill(t("Read-only", "只读"), Tone.Quiet)
                            }
                        }
                        Text(waitingLine(r, outbox) ?: roomLine(r), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    if (r.unread > 0) { HSpace(8); CountBadge(r.unread, Tone.Live) }
                    HSpace(6)
                    Chevron()
                }
            }
        }
    }
}

/** A delivery still on its way: sent, queued, or taken and not answered. */
private val HANDING_ON = setOf("ROOM_DELIVERY_STATE_SENT", "ROOM_DELIVERY_STATE_QUEUED", "ROOM_DELIVERY_STATE_TAKEN")

/**
 * A bot handing the turn on (安卓重新设计稿 v1): a soft blue chip whose little arrow's dashes flow toward the next
 * while the turn is on its way ([flowing]: some delivery not answered yet), and stand still once it has arrived, so the
 * history is not all moving (工单 #288). The dash phase is read where it is drawn, not by recomposing.
 */
@Composable
private fun HandOnChip(text: String, flowing: Boolean) {
    val still = reducedMotion() || LocalScrolling.current || !flowing
    val flowState: androidx.compose.runtime.State<Float> = if (still) remember { mutableFloatStateOf(0f) } else {
        val tr = androidx.compose.animation.core.rememberInfiniteTransition(label = "handOn")
        tr.animateFloat(0f, 1f, androidx.compose.animation.core.infiniteRepeatable(tween(900, easing = androidx.compose.animation.core.LinearEasing)), label = "handOnT")
    }
    val c = aide.blueOnSubtle
    Row(
        Modifier.clip(CircleShape).background(aide.accentSubtle).padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        androidx.compose.foundation.Canvas(Modifier.size(width = 18.dp, height = 10.dp)) {
            val flow = flowState.value
            val y = size.height / 2f
            val w = 1.5.dp.toPx()
            drawLine(c, androidx.compose.ui.geometry.Offset(0f, y), androidx.compose.ui.geometry.Offset(size.width - 3.dp.toPx(), y), w, androidx.compose.ui.graphics.StrokeCap.Round,
                androidx.compose.ui.graphics.PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx()), -flow * 6.dp.toPx()))
            drawLine(c, androidx.compose.ui.geometry.Offset(size.width - 5.dp.toPx(), y - 3.5.dp.toPx()), androidx.compose.ui.geometry.Offset(size.width - 1.dp.toPx(), y), w, androidx.compose.ui.graphics.StrokeCap.Round)
            drawLine(c, androidx.compose.ui.geometry.Offset(size.width - 5.dp.toPx(), y + 3.5.dp.toPx()), androidx.compose.ui.geometry.Offset(size.width - 1.dp.toPx(), y), w, androidx.compose.ui.graphics.StrokeCap.Round)
        }
        HSpace(6)
        Text(text, style = MaterialTheme.typography.labelSmall, color = c, fontWeight = FontWeight.SemiBold)
    }
}

/**
 * How a room is run, as one segmented block of 3×2 (安卓重新设计稿 v1): the picked mode a raised white card, its words
 * dark and SemiBold as on every Segmented (统一稿 C); the others quiet.
 */
@Composable
private fun ModeGrid(modes: List<Pair<String, String>>, picked: String, pick: (String) -> Unit) {
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(Radius.Md + 2.dp)).background(aide.fill).padding(3.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        modes.chunked(3).forEach { row ->
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                row.forEach { (id, label) ->
                    val on = id == picked
                    val bg by androidx.compose.animation.animateColorAsState(if (on) aide.segment else androidx.compose.ui.graphics.Color.Transparent, tween(Motion.Medium, easing = Motion.EaseOut), label = "mode")
                    val fg by androidx.compose.animation.animateColorAsState(if (on) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurfaceVariant, tween(Motion.Medium, easing = Motion.EaseOut), label = "modeFg")
                    Box(
                        Modifier.weight(1f).heightIn(min = 38.dp)
                            .then(if (on) Modifier.shadow(2.dp, RoundedCornerShape(Radius.Md)) else Modifier)
                            .clip(RoundedCornerShape(Radius.Md)).background(bg)
                            .selectable(on, role = androidx.compose.ui.semantics.Role.Tab) { pick(id) }.padding(horizontal = 4.dp, vertical = 8.dp),
                        contentAlignment = Alignment.Center,
                    ) { Text(label, style = MaterialTheme.typography.labelLarge, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal, color = fg, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                }
                repeat(3 - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

/** The room page's ⋯ menu, in its bar: "删除房间…" in red, opening the same confirmation as before. */
@Composable
private fun RoomMoreMenu(onDelete: () -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        BarButton(onClick = { open = true }) { Icon(AideIcons.More, t("More actions", "更多操作")) }
        IosMenu(open, { open = false }, listOf(MenuEntry(t("Delete room…", "删除房间…"), destructive = true) { open = false; onDelete() }))
    }
}

/**
 * A room's face (安卓重新设计稿 v1): its first members' faces overlapping, each ringed in the card's colour, so who is
 * in it is seen before its name is read; the count when the faces aren't known.
 */
@Composable
fun RoomFaces(r: Room, bots: List<Bot>, size: Int) {
    val faces = r.members.mapNotNull { m -> bots.firstOrNull { it.key == m.botKey } }.take(2)
    if (faces.isEmpty()) {
        Box(Modifier.size(size.dp).clip(CircleShape).background(aide.inset), contentAlignment = Alignment.Center) {
            Text("${r.members.size}", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        }
        return
    }
    val small = (size * 0.72f).toInt()
    Box(Modifier.size(size.dp)) {
        faces.forEachIndexed { i, b ->
            Box(
                Modifier.align(if (i == 0) Alignment.TopStart else Alignment.BottomEnd).size((small + 4).dp)
                    .background(aide.card, CircleShape).padding(2.dp),
            ) { BotFace(b, small) }
        }
        if (r.members.size > 2) Box(
            Modifier.align(Alignment.BottomStart).size(16.dp).background(aide.accent, CircleShape),
            contentAlignment = Alignment.Center,
        ) { Text("${r.members.size}", color = androidx.compose.ui.graphics.Color.White, style = IosType.Tiny, fontWeight = FontWeight.Bold) }
    }
}

/** A room's page: its members and how it is run at the top, its timeline, a box to say something and whom it wakes. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun RoomPage(model: AppModel, machineId: String, roomId: String, openSession: (String) -> Unit, openTopic: ((hostMachineId: String, roomId: String) -> Unit)? = null, back: () -> Unit) {
    val world by model.world.collectAsState()
    var room by remember(machineId, roomId) { mutableStateOf<Room?>(null) }
    var msgs by remember(machineId, roomId) { mutableStateOf<List<RoomMessage>>(emptyList()) }
    var failed by remember(machineId, roomId) { mutableStateOf(false) }
    var deleting by remember(machineId, roomId) { mutableStateOf(false) }
    var unreached by remember(machineId, roomId) { mutableStateOf(emptyList<String>()) }
    val mutVersion = remember(machineId, roomId) { java.util.concurrent.atomic.AtomicInteger(0) }
    val scope = rememberCoroutineScope()
    suspend fun read() {
        val v = mutVersion.get()
        val r = model.readRoom(machineId, roomId)
        if (mutVersion.get() != v) return
        failed = r == null
        if (r != null) { room = r.room; msgs = r.messages; unreached = r.unreachedMachineIds }
    }
    DisposableEffect(roomId) {
        model.roomOpen = roomId
        onDispose { if (model.roomOpen == roomId) model.roomOpen = "" }
    }
    val personas by model.personas.collectAsState()
    LaunchedEffect(Unit) { model.loadPersonas() }
    LaunchedEffect(machineId, roomId) {
        while (true) {
            model.awaitForegroundActive()
            read()
            delay(3_000)
        }
    }
    // Read up to the newest: what the roster counts as not read goes.
    val last = msgs.lastOrNull()?.messageId
    LaunchedEffect(last) { if (last != null && room?.seenMessageId != last) model.markRoomSeen(machineId, roomId) }
    Scaffold(
        snackbarHost = { PageFeedback(model) },
        topBar = {
            val topBots = rememberRoster(world, personas).all
            NavBar(
                back,
                // Only icons on the right (统一稿 A): deleting is in the ⋯ menu, red, and asks first as before.
                actions = { if (room != null && !room!!.shadow) RoomMoreMenu { deleting = true } },
                lead = room?.let { rm -> { RoomFaces(rm, topBots, 34) } },
            ) {
                Column {
                    Text(room?.name.orEmpty(), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    room?.takeIf { it.members.isNotEmpty() }?.let { rm ->
                        Text(
                            rm.members.joinToString("、") { it.name },
                            style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        },
    ) { pad ->
        val r = room
        // The host away (工单 #74): said, with the replies that wait for it; what was read last stays shown.
        // For shadow rooms replicated across multiple machines, only away when all replica machines are offline.
        val host = world.machines.firstOrNull { it.machineId == machineId }
        val isShadow = r?.shadow == true || roomId.startsWith("room_shadow_")
        val shadowReplicas = if (isShadow) world.machines.filter { m -> m.status?.rooms.orEmpty().any { it.roomId == roomId } } else emptyList()
        val hostOffline = if (isShadow) {
            if (shadowReplicas.isNotEmpty()) shadowReplicas.all { !it.online && !it.local }
            else world.machines.isNotEmpty() && world.machines.all { !it.online && !it.local }
        } else {
            host != null && !host.online && !host.local
        }
        val away = failed || hostOffline
        // What the post office counts for this room (every member's reply, a personal agent's too), else the machines' own count.
        var post by remember { mutableStateOf(0) }
        LaunchedEffect(away) {
            while (away) {
                model.awaitForegroundActive()
                post = model.roomWaiting(machineId)[roomId] ?: 0
                delay(15_000)
            }
        }
        val waiting = maxOf(post, world.machines.flatMap { it.status?.roomOutbox.orEmpty() }.filter { it.roomId == roomId }.sumOf { it.replies })
        if (r == null) {
            Centered {
                Text(if (failed) t("${host?.machineName ?: "The machine"} keeping this room is offline.", "负责这个房间的 ${host?.machineName ?: "机器"} 不在线。") else t("Reading the room…", "正在读取房间…"))
                if (waiting > 0) Text(t("$waiting replies wait at the post office for it to come back.", "有 $waiting 条回复在邮局等它上线后入房。"), color = Warning)
            }
            return@Scaffold
        }
        if (deleting) DeleteRoomDialog(model, r, { deleting = false }) { deleting = false; back() }
        val mode = r.mode.ifEmpty { MANUAL }
        val table = mode == ROUNDTABLE
        val bots = rememberRoster(world, personas).all
        fun nameOf(key: String) = r.members.firstOrNull { it.botKey == key }?.name ?: key
        fun update(p: RoomPatch) = scope.launch {
            mutVersion.incrementAndGet()
            model.updateRoom(machineId, p)?.let { room = it }
        }
        var busyMsgs by remember(machineId, roomId) { mutableStateOf<Set<String>>(emptySet()) }
        // Opened at its newest, as a session's page (工单 #244, shadow conversations and every other room alike); its
        // end followed while the owner is there, and only then (工单 #241).
        val list = rememberLazyListState()
        val follow = rememberFollowEnd(list, remember(msgs) { msgs.map { "m-${it.messageId}" } })
        Column(Modifier.fillMaxSize().padding(pad).consumeWindowInsets(pad)) {
            Box(Modifier.weight(1f)) {
                LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 16.dp)) {
                    item(key = "head") {
                        val designated = mode == DESIGNATED
                        val parallel = mode == PARALLEL
                        val independent = mode == INDEPENDENT
                        val rootId = r.parentRoomId.ifEmpty { r.roomId }
                        val topics = world.rooms.filter { !it.shadow && (it.roomId == rootId || it.parentRoomId == rootId) }
                        Column(Modifier.fillMaxWidth().padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            // Wraps on a narrow screen (工单 #288): the state, then what can be done to it.
                            var stopping by remember { mutableStateOf(false) }
                            if (stopping) {
                                IosAlert(
                                    onDismissRequest = { stopping = false },
                                    title = t("Stop this room?", "停止这个房间？"),
                                    message = t("The agents stop taking turns here. What was said stays.", "Agent 们不再在这里轮流发言，已经说过的内容会保留。"),
                                    actions = listOf(
                                        AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { stopping = false },
                                        AlertAction(t("Stop", "停止"), AlertRole.Destructive) {
                                            stopping = false
                                            scope.launch { mutVersion.incrementAndGet(); model.stopRoom(machineId, roomId)?.let { room = it }; read() }
                                        },
                                    ),
                                )
                            }
                            FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp), itemVerticalAlignment = Alignment.CenterVertically) {
                                StatusPill(if (r.shadow) t("Read-only · Agent conversation", "只读 · Agent 间对话") else roomLine(r), if (!r.shadow && r.run == "ROOM_RUN_RUNNING") Tone.Live else Tone.Quiet)
                                if (!r.shadow && r.run == "ROOM_RUN_RUNNING") {
                                    if (table) {
                                        TintedButton(onClick = { scope.launch { mutVersion.incrementAndGet(); model.pauseRoom(machineId, roomId)?.let { room = it }; read() } }) { Text(t("Pause", "暂停")) }
                                    }
                                    TintedButton(onClick = { stopping = true }, destructive = true) { Text(t("Stop…", "停止…")) }
                                }
                                if (!r.shadow && r.run == "ROOM_RUN_PAUSED") {
                                    TintedButton(onClick = { scope.launch { mutVersion.incrementAndGet(); model.resumeRoom(machineId, roomId)?.let { room = it }; read() } }) { Text(t("Resume", "继续")) }
                                }
                                if (!r.shadow && independent) {
                                    TintedButton(onClick = { scope.launch { mutVersion.incrementAndGet(); model.revealIndependentRound(machineId, roomId)?.let { room = it }; read() } }) { Text(t("Reveal", "揭晓汇总")) }
                                }
                            }
                            if (!r.shadow && topics.size > 1) {
                                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    topics.forEach { tp ->
                                        val label = if (tp.parentRoomId.isNotEmpty()) tp.topicTitle.ifEmpty { tp.name } else t("Main", "主话题")
                                        FilterCapsule(label, null, tp.roomId == r.roomId) {
                                            // Another topic is its own room: opened in this page's place, so the room's reading,
                                            // sending, pausing and stopping all follow it (read in place, the next poll took it back
                                            // to the room the page was opened on).
                                            if (tp.roomId != r.roomId && openTopic != null) openTopic(tp.hostMachineId, tp.roomId)
                                            else if (tp.roomId != r.roomId) {
                                                scope.launch {
                                                    model.readRoom(tp.hostMachineId, tp.roomId)?.let {
                                                        room = it.room
                                                        msgs = it.messages
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                r.members.forEach { m ->
                                    val b = bots.firstOrNull { it.key == m.botKey }
                                    val mach = world.machines.firstOrNull { it.machineId == m.machineId }
                                    val offline = (mach != null && !mach.online && !mach.local) || (b != null && b.state.usable == io.aide.android.model.Usable.NO)
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        if (b != null) BotFace(b, 22, dot = true) else Box(Modifier.size(22.dp).clip(CircleShape).background(aide.inset))
                                        HSpace(5)
                                        Text(m.name, style = MaterialTheme.typography.bodySmall)
                                        if (offline) {
                                            HSpace(4)
                                            StatusPill(t("Offline", "离线"), Tone.Warn)
                                        } else if (b != null) {
                                            HSpace(4)
                                            Text(b.state.word, style = MaterialTheme.typography.labelSmall, color = aide.faint)
                                        }
                                    }
                                }
                            }
                            if (!r.shadow) {
                                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                    ModeGrid(
                                        listOf(
                                            MANUAL to t("Manual @", "手动 @"),
                                            DESIGNATED to t("Designated", "指定发言"),
                                            PARALLEL to t("Parallel", "并行并发"),
                                            ROUNDTABLE to t("Round table", "自主圆桌"),
                                            INDEPENDENT to t("Blind review", "独立盲审"),
                                            LIGHT to t("Light chat", "轻聊"),
                                        ),
                                        mode,
                                    ) { id ->
                                        val def = if (id == DESIGNATED) r.defaultSpeaker.ifEmpty { r.members.firstOrNull()?.botKey.orEmpty() } else null
                                        update(RoomPatch(roomId, mode = id, defaultSpeaker = def))
                                    }
                                    if (designated && r.members.isNotEmpty()) {
                                        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                            val curDef = r.defaultSpeaker.ifEmpty { r.members.first().botKey }
                                            r.members.forEach { m ->
                                                FilterCapsule("@${m.name}", null, m.botKey == curDef) {
                                                    update(RoomPatch(roomId, defaultSpeaker = m.botKey))
                                                }
                                            }
                                        }
                                    }
                                    if (table) {
                                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                                            Text(t("Round limit: up to ${r.maxRounds}", "轮次上限：最多 ${r.maxRounds} 轮"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                                            IosStepper(r.maxRounds > 1, r.maxRounds < 20, { update(RoomPatch(roomId, maxRounds = r.maxRounds - 1)) }, { update(RoomPatch(roomId, maxRounds = r.maxRounds + 1)) })
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if (away) item(key = "away") {
                        Text(
                            t("${host?.machineName ?: "The machine"} keeping this room is offline.", "负责这个房间的 ${host?.machineName ?: "机器"} 不在线。") +
                                if (waiting > 0) t(" $waiting replies wait at the post office to come in once it is back.", " 有 $waiting 条回复在邮局等它上线后入房。") else "",
                            style = MaterialTheme.typography.bodySmall, color = Warning, modifier = Modifier.fillMaxWidth().aideInset().padding(12.dp),
                        )
                    }
                    item(key = "timeline-h") { SectionHeader(t("Timeline", "时间线")) }
                    if (msgs.isEmpty()) item(key = "none") {
                        Text(when {
                            r.shadow -> t("No agent messages recorded yet.", "暂时还没有记录到 Agent 之间的消息。")
                            mode == LIGHT -> t("Light chat: the bots you name answer; name none and every member answers briefly.", "轻聊：@ 谁谁回；没 @ 时每个成员都简短回一句。")
                            mode == DESIGNATED -> t("Messages without @mentions go to the designated default speaker.", "未 @ 成员时默认唤醒指定发言人。")
                            mode == PARALLEL -> t("Every message is sent to all online members in parallel.", "每条消息同时并发唤醒所有在线成员作答。")
                            mode == INDEPENDENT -> t("Members answer blindly without seeing peers until revealed.", "成员独立盲审作答，集齐或揭晓后再统一汇总。")
                            table -> t("Say something: the ones you name (else the first member) act, and the bots hand on.", "说点什么：被 @ 的（没 @ 时第一个成员）先动，bot 之间会接力。")
                            else -> t("Say something: the bots you name act.", "说点什么：@ 谁，谁就会动。")
                        }, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
                    }
                    val byId = msgs.associateBy { it.messageId }
                    // A time line before the first message and after a pause (工单 #132 P28), as the session page's.
                    val lines = timeLines(msgs, Instant.now())
                    // One of the owner's that did not reach someone, sent again in its place (工单 #233; #139 P02 posted a copy and
                    // left it failed): the same message back, at the end, as it went this time.
                    val resend: (RoomMessage) -> Unit = { m ->
                        if (m.messageId !in busyMsgs) {
                            busyMsgs = busyMsgs + m.messageId
                            mutVersion.incrementAndGet()
                            scope.launch {
                                try {
                                    model.resendRoomMessageOr(r, m) { model.say(it) }?.let { again ->
                                        mutVersion.incrementAndGet()
                                        msgs = msgs.filter { it.messageId != again.messageId } + again
                                    }
                                    read()
                                } finally {
                                    busyMsgs = busyMsgs - m.messageId
                                }
                            }
                        }
                    }
                    // One that reached nobody, taken back (工单 #233): it no longer hangs in the room with nothing to do with it.
                    val delete: (RoomMessage) -> Unit = { m ->
                        if (m.messageId !in busyMsgs) {
                            busyMsgs = busyMsgs + m.messageId
                            mutVersion.incrementAndGet()
                            scope.launch {
                                try {
                                    val why = model.deleteRoomMessage(r, m.messageId)
                                    if (why == null) {
                                        mutVersion.incrementAndGet()
                                        msgs = msgs.filter { it.messageId != m.messageId }
                                    } else {
                                        model.say(why)
                                    }
                                    read()
                                } finally {
                                    busyMsgs = busyMsgs - m.messageId
                                }
                            }
                        }
                    }
                    msgs.forEach { m ->
                        lines[m.messageId]?.let { line -> item(key = "tl-${m.messageId}", contentType = "time-line") { TimeLineRow(line) } }
                        item(key = "m-${m.messageId}", contentType = "chat") { RoomMessageView(model, r, m, byId[m.inReplyTo], ::nameOf, openSession, resend, delete) }
                    }
                    if (waiting > 0) item(key = "waiting") {
                        Text(t("$waiting replies are on their way: they come in as soon as the machine keeping the room is back", "还有 $waiting 条回复在路上：负责房间的机器一上线就进房间"), style = MaterialTheme.typography.labelSmall, color = aide.faint, modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp))
                    }
                }
                // Over the list's foot, above the notes and the composer below it.
                ToBottomPill(follow, Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp))
            }
            if (r.shadow && unreached.isNotEmpty()) {
                // 工单 #164: each machine keeps its own copy; one away may hold what the others missed.
                val names = unreached.map { id -> world.machineName(id) }
                Text(
                    t("${names.joinToString(", ")} not reachable now: what only it took may be missing here until it is back.", "${names.joinToString("、")} 现在连不上：只有它收下的那部分，在它回来之前这里可能缺着。"),
                    style = MaterialTheme.typography.bodySmall,
                    color = Warning,
                    modifier = Modifier.fillMaxWidth().background(aide.inset).padding(horizontal = 16.dp, vertical = 8.dp),
                )
            }
            if (r.shadow) {
                Text(
                    t("Read-only shadow conversation · View messages between your agents here", "只读影子对话 · 仅用于查看 Agent 之间的往来消息，不能在此发言"),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.fillMaxWidth().background(aide.inset).padding(horizontal = 16.dp, vertical = 12.dp),
                )
            } else {
                RoomCompose(model, r, enabled = !away) { m -> follow.toEnd(smooth = true); mutVersion.incrementAndGet(); msgs = msgs.filter { it.messageId != m.messageId } + m; scope.launch { read() } }
            }
        }
    }
}

@Composable
private fun RoomMessageView(model: AppModel, r: Room, m: RoomMessage, repliedTo: RoomMessage?, nameOf: (String) -> String, openSession: (String) -> Unit, resend: (RoomMessage) -> Unit, delete: (RoomMessage) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val handOnKeys = remember(m.messageId) { mutableMapOf<String, String>() }
    var handingOn by remember(m.messageId) { mutableStateOf<Set<String>>(emptySet()) }
    if (m.system) {
        Box(Modifier.fillMaxWidth().padding(vertical = 4.dp), contentAlignment = Alignment.Center) {
            Text(m.text, style = MaterialTheme.typography.labelSmall, color = aide.faint, modifier = Modifier.background(aide.inset, RoundedCornerShape(999.dp)).padding(horizontal = 10.dp, vertical = 4.dp))
        }
        return
    }
    if (m.isFinal) {
        val body = m.text.trim().removePrefix("[FINAL]").trim()
        // The room's agreed result glows green (安卓重新设计稿 v1): what the table came to, seen first.
        val glow = aide.green
        Column(
            Modifier.fillMaxWidth().padding(vertical = 6.dp).aideCard().border(1.dp, glow.copy(alpha = 0.45f), RoundedCornerShape(Radius.Lg))
                .drawBehind {
                    drawRect(glow.copy(alpha = 0.07f))
                    drawCircle(androidx.compose.ui.graphics.Brush.radialGradient(listOf(glow.copy(alpha = 0.22f), glow.copy(alpha = 0f)), androidx.compose.ui.geometry.Offset(0f, 0f), size.width * 0.6f), size.width * 0.6f, androidx.compose.ui.geometry.Offset(0f, 0f))
                }
                .padding(start = 14.dp, end = 6.dp, top = 12.dp, bottom = 4.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                IconTile(AideIcons.CheckCircle, aide.greenSubtle, aide.greenText, size = 24.dp, iconSize = 15.dp, corner = 7.dp)
                HSpace(8)
                Text(t("Agreed result · from ${m.fromName}", "共识结果 · 来自 ${m.fromName}"), style = MaterialTheme.typography.labelMedium, color = Positive, fontWeight = FontWeight.SemiBold)
            }
            MarkdownText(body, Modifier.padding(end = 8.dp))
            PlainButton(contentPadding = PaddingValues(vertical = 8.dp), onClick = {
                (context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText(r.name, "# ${r.name}\n\n$body\n\n— ${m.fromName}\n"))
            }) { Text(t("Copy as Markdown", "复制为 Markdown")) }
        }
        return
    }
    val mine = !r.shadow && m.from == "owner"
    val member = r.members.firstOrNull { it.botKey == m.from }
    val now = Instant.now()
    val whenText = m.at.takeIf { it.isNotEmpty() }?.let { io.aide.android.model.agoText(io.aide.android.model.instant(it), now) }
    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp), horizontalAlignment = if (mine) Alignment.End else Alignment.Start, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (!mine) {
            val head = buildString {
                append(m.fromName)
                if (r.shadow && m.toName.isNotEmpty()) append(" → ${m.toName}")
                if (whenText != null) append(" · $whenText")
                claimedText(m)?.let { append(" · $it") }
                if (m.lightChat) append(t(" · Light", " · 轻聊"))
                m.hook?.let { append(if (it.test) t(" · Webhook test", " · Webhook 测试") else t(" · External event", " · 外部事件")) }
                if (m.late) append(t(" · came late: hands nothing on", " · 来晚了，不再接力"))
            }
            Text(head, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (mine) {
            val meta = listOfNotNull(
                if (m.lightChat) t("Light chat", "轻聊") else null,
                m.mentions.takeIf { it.isNotEmpty() }?.joinToString(" ") { "@" + nameOf(it) },
                whenText,
            ).joinToString(" · ")
            if (meta.isNotEmpty()) Text(meta, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (mine) {
            OwnBubble(m.text, reachedNobody(m, r.shadow))
        } else if (r.shadow) {
            Box(
                Modifier.fillMaxWidth()
                    .background(aide.card, RoundedCornerShape(Radius.Lg))
                    .border(1.dp, aide.cardEdge, RoundedCornerShape(Radius.Lg))
                    .padding(horizontal = 14.dp, vertical = 10.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (m.subject.isNotEmpty()) {
                        Text(m.subject, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.onSurface)
                    }
                    if (m.inReplyTo.isNotEmpty()) {
                        val snippet = repliedTo?.let { "${it.fromName}: ${it.text.replace('\n', ' ').take(48)}" } ?: m.inReplyTo.take(12)
                        Text(
                            t("Reply to $snippet", "回复 $snippet"),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    MarkdownText(m.text, color = if (m.late) aide.faint else MaterialTheme.colorScheme.onSurface)
                }
            }
        } else {
            MarkdownText(m.text, Modifier.fillMaxWidth().padding(vertical = 2.dp), color = if (m.late) aide.faint else MaterialTheme.colorScheme.onSurface)
        }
        if (mine) OwnDeliveries(m, r.shadow, { nameOf(it) }, { resend(m) }, { delete(m) })
        if (!mine && !r.shadow && m.deliveries.isNotEmpty()) HandOnChip(
            t("handed on to ${m.deliveries.joinToString(", ") { nameOf(it.botKey) }}", "转交给 ${m.deliveries.joinToString("、") { nameOf(it.botKey) }}"),
            flowing = m.deliveries.any { it.state in HANDING_ON },
        )
        if (!mine && !r.shadow && member?.sessionId?.isNotEmpty() == true) PlainButton(onClick = { openSession(member.sessionId) }) { Text(t("Open its session", "打开它的会话")) }
        if (!r.shadow) m.asks.forEach { k ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(t("${m.fromName} asks ${nameOf(k)}", "${m.fromName} 想请 ${nameOf(k)}"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                PlainButton(enabled = k !in handingOn, onClick = {
                    if (k in handingOn) return@PlainButton
                    handingOn = handingOn + k
                    val idem = handOnKeys.getOrPut(k) { UUID.randomUUID().toString() }
                    scope.launch {
                        try {
                            val posted = model.postRoomMessage(r, t("${m.fromName} asks you to take it from here:\n\n${m.text}", "${m.fromName} 想请你接着看：\n\n${m.text}"), idem, listOf(k))
                            if (posted != null) handOnKeys.remove(k)
                        } finally {
                            handingOn = handingOn - k
                        }
                    }
                }) { Text(t("Hand on to ${nameOf(k)}", "转给 ${nameOf(k)}")) }
            }
        }
    }
}

/** A time line in a timeline (the desktop's TimeLine): centred, quiet, "今天 18:22". */
@Composable
internal fun TimeLineRow(text: String) {
    Text(
        text, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center,
        modifier = Modifier.fillMaxWidth().padding(top = 10.dp, bottom = 2.dp),
    )
}

/**
 * The owner's message in a timeline: its bubble, or, when it reached nobody (every delivery failed or refused), the
 * failed one — the desktop's `.chat-msg.mine.failed`: a red-tinted bubble with a red edge, never the ordinary blue.
 */
@Composable
internal fun OwnBubble(text: String, failed: Boolean) {
    val shape = RoundedCornerShape(topStart = Radius.Bubble, topEnd = Radius.Bubble, bottomStart = Radius.Bubble, bottomEnd = Radius.BubbleTail)
    Box(
        Modifier.fillMaxWidth(0.82f).wrapContentWidth(Alignment.End)
            .then(if (failed) Modifier.background(aide.redSubtle, shape).border(1.dp, aide.red, shape) else Modifier.background(bubbleBrush(), shape))
            .semantics { if (failed) stateDescription = t("Not delivered", "没发出去") }
            .padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        Text(text, style = MaterialTheme.typography.bodyLarge, color = if (failed) MaterialTheme.colorScheme.onSurface else aide.onBubble)
    }
}

/**
 * What became of the owner's message for each it was for (the desktop's DeliveryLine): a failed or refused one with its
 * mark, in red when the message reached nobody; and, when one failed, sending it again in its place from here (工单 #139
 * P02, #233); when it reached nobody, taking it back (工单 #233), asked first.
 */
@Composable
internal fun OwnDeliveries(m: RoomMessage, shadow: Boolean, nameOf: (String) -> String, resend: () -> Unit, delete: (() -> Unit)? = null) {
    val failed = reachedNobody(m, shadow)
    m.deliveries.forEach { d ->
        val (words, bad) = deliveryWords(d.state, nameOf(d.botKey), d.reason, d.reminded, d.untaken)
        val color = if (!bad) aide.faint else if (failed) aide.redText else Warning
        Row(verticalAlignment = Alignment.CenterVertically) {
            if (d.state == DELIVERY_FAILED || d.state == DELIVERY_REFUSED) {
                Icon(AideIcons.Warning, null, Modifier.size(12.dp), tint = color)
                HSpace(4)
            }
            Text(words, style = MaterialTheme.typography.labelSmall, color = color)
        }
    }
    val deletable = delete != null && failed
    var asking by remember(m.messageId) { mutableStateOf(false) }
    if (resendable(m, shadow) || deletable) Row(verticalAlignment = Alignment.CenterVertically) {
        if (resendable(m, shadow)) PlainButton(onClick = resend, contentPadding = PaddingValues(start = 10.dp, top = 6.dp, bottom = 6.dp)) {
            Icon(AideIcons.Refresh, null, Modifier.size(14.dp))
            HSpace(4)
            Text(t("Send again", "重发"))
        }
        if (deletable) PlainButton(onClick = { asking = true }, contentPadding = PaddingValues(start = 10.dp, top = 6.dp, bottom = 6.dp)) {
            Icon(AideIcons.Delete, null, Modifier.size(14.dp))
            HSpace(4)
            Text(t("Delete message", "删除消息"))
        }
    }
    if (asking && delete != null) IosAlert(
        onDismissRequest = { asking = false },
        title = t("Delete this message?", "删除这条消息？"),
        message = t("It reached nobody, so nobody loses it: it goes from the conversation.", "它谁都没送到，删了不影响任何人，只是从对话里去掉。"),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { asking = false },
            AlertAction(t("Delete", "删除"), AlertRole.Destructive) { asking = false; delete() },
        ),
    )
}

@Composable
private fun RoomCompose(model: AppModel, r: Room, enabled: Boolean, posted: (RoomMessage) -> Unit) {
    val scope = rememberCoroutineScope()
    var text by rememberSaveable { mutableStateOf("") }
    var mentions by rememberSaveable { mutableStateOf(listOf<String>()) }
    val sendKey = rememberSendKey()
    var state by remember { mutableStateOf<ComposerState>(ComposerState.Idle) }
    val light = r.mode == LIGHT
    val woken = mentions.ifEmpty { if (r.mode == ROUNDTABLE) r.members.take(1).map { it.botKey } else emptyList() }
    val names = woken.joinToString("、") { k -> r.members.firstOrNull { it.botKey == k }?.name ?: k }
    fun send() {
        state = ComposerState.Sending
        // What goes: written on meanwhile, the words stay once it went (工单 #297 #43).
        val (went, to) = text to mentions
        scope.launch {
            model.postRoomMessageOr(r, went.trim(), sendKey.of(went.trim(), *to.toTypedArray()), { state = ComposerState.Failed(it) { send() } }, to, lightChat = light)?.let { m ->
                posted(m)
                text = afterSend(text, went)
                mentions = mentions - to.toSet()
                sendKey.taken()
                state = ComposerState.Idle
            }
        }
    }
    Composer(
        text, { text = it }, { send() }, if (light) t("Quick message in light chat…", "轻聊一句…") else t("Say something in the room…", "在房间里说…"), state, enabled = enabled,
        why = ComposerWhy(when {
            light && woken.isNotEmpty() -> t("Light chat · wakes: $names", "轻聊模式 · 将叫醒：$names")
            woken.isEmpty() -> t("Just saying it: wakes no one", "只是说一句，不叫醒任何人")
            else -> t("Wakes: $names", "将叫醒：$names")
        }),
        mentions = {
            r.members.forEach { m ->
                val on = m.botKey in mentions
                ToggleChip("@" + m.name, on) { mentions = if (on) mentions - m.botKey else mentions + m.botKey }
            }
        },
    )
}

/**
 * Deleting a room (工单 #73): what becomes of its members' sessions is said and chosen — the room alone (they stay in
 * their projects), or with the sessions made for it — and those sessions are listed.
 */
@Composable
private fun DeleteRoomDialog(model: AppModel, r: Room, cancel: () -> Unit, deleted: () -> Unit) {
    val scope = rememberCoroutineScope()
    val world by model.world.collectAsState()
    val sessions = r.members.filter { it.sessionId.isNotEmpty() }
    var withSessions by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    IosAlert(
        onDismissRequest = { if (!busy) cancel() },
        title = t("Delete “${r.name}”?", "删除房间「${r.name}」？"),
        message = t("The room and its timeline go. What becomes of the sessions its members started in it is yours to choose:", "房间和它的时间线会删掉。成员在房间里新建的会话怎么处理，你来选："),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !busy, onClick = cancel),
            AlertAction(if (busy) t("Deleting…", "正在删…") else if (withSessions) t("Delete Room and Sessions", "删除房间和会话") else t("Delete Room", "删除房间"), AlertRole.Destructive, enabled = !busy) {
                busy = true
                scope.launch {
                    val why = model.deleteRoom(r.hostMachineId, r.roomId, if (withSessions) sessions.map { it.sessionId } else emptyList())
                    busy = false
                    if (why == null) deleted() else error = why
                }
            },
        ),
    ) {
        ChoiceRow(t("The room only", "只删房间"), t("${sessions.size} member sessions stay in their projects", "${sessions.size} 个成员会话留在原来的项目里"), !withSessions) { withSessions = false }
        if (sessions.isNotEmpty()) ChoiceRow(t("The room and its members’ sessions", "连同成员会话一起删"), t("The ${sessions.size} sessions started in this room are deleted too, for good", "本房间里新建的 ${sessions.size} 个成员会话一并删除，不能恢复"), withSessions) { withSessions = true }
        if (sessions.isNotEmpty()) {
            Text(t("Sessions affected (${sessions.size})", "受影响的会话（${sessions.size}）"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            sessions.forEach { m ->
                val s = world.sessions[m.sessionId]
                Text("${m.name} · ${s?.let { displayTitleOf(it) } ?: t("on another machine", "在另一台机器上")}", style = MaterialTheme.typography.bodySmall)
            }
        }
        error?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = Warning) }
    }
}

private fun displayTitleOf(s: io.aide.android.api.Session) = io.aide.android.model.displayTitle(s)

/** One choice of several, as Apple's lists draw it: a round check, its words, a line under. */
@Composable
fun ChoiceRow(title: String, sub: String, on: Boolean, onClick: () -> Unit) {
    Row(Modifier.fillMaxWidth().selectable(on, remember { MutableInteractionSource() }, Highlight(aide.pressed), role = Role.RadioButton, onClick = onClick).padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        RoundCheck(on)
        HSpace(10)
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
            Text(sub, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/** Making a room: its name, how it is run, the bots in it (a coding agent with the project it works in). */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun NewRoomPage(model: AppModel, opened: (Room) -> Unit, back: () -> Unit) {
    val world by model.world.collectAsState()
    val personas by model.personas.collectAsState()
    LaunchedEffect(Unit) { model.loadPersonas() }
    val scope = rememberCoroutineScope()
    val r = rememberRoster(world, personas)
    val bots = r.all.filter { it.personal || (it.coding && it.key.startsWith("m:")) }
    var name by rememberSaveable { mutableStateOf("") }
    var mode by rememberSaveable { mutableStateOf(MANUAL) }
    var maxRounds by rememberSaveable { mutableStateOf(6) }
    var picked by rememberSaveable { mutableStateOf(mapOf<String, String>()) } // bot key → project ("" for a personal agent)
    var pickingProjectFor by remember { mutableStateOf<Bot?>(null) }
    var busy by remember { mutableStateOf(false) }
    // Each member picked is asked of for real (工单 #159), not taken from the roster: bot key → its check (absent while
    // asked, null when it couldn't be). warned: the members the owner was told may not take their turn.
    var checks by remember { mutableStateOf(mapOf<String, RoomMemberCheck?>()) }
    var warned by remember { mutableStateOf("") }
    fun projectsOf(b: Bot) = world.projects.filter { it.machineId == b.machineId && (it.agents.isEmpty() || b.agent in it.agents) }
    fun member(k: String, project: String = picked[k].orEmpty()) = CreateRoomMember(k, project, bots.firstOrNull { it.key == k }?.name.orEmpty())
    suspend fun check(ms: List<CreateRoomMember>): List<RoomMemberCheck>? {
        checks = checks - ms.map { it.botKey }.toSet()
        val res = model.checkRoomMembers(ms)
        checks = checks + (res?.associateBy { it.botKey } ?: ms.associate { it.botKey to (null as RoomMemberCheck?) })
        return res
    }
    val ready = name.isNotBlank() && picked.isNotEmpty() && picked.all { (k, p) -> k.startsWith("c:") || p.isNotEmpty() }
    // Back with a name or members picked asks first (工单 #288).
    val leave = DiscardGuard(enabled = !busy, dirty = name.isNotBlank() || picked.isNotEmpty() || mode != MANUAL || maxRounds != 6, leave = back)
    val memberGroups: List<Pair<String?, List<Bot>>> = if (io.aide.android.model.manyMachines(world.machines.size)) {
        buildList {
            val personal = r.personal.filter { it.personal }
            if (personal.isNotEmpty()) add(t("Personal agents", "个人 Agent") to personal)
            r.machines.forEach { g ->
                val list = g.bots.filter { it.coding && it.key.startsWith("m:") }
                if (list.isNotEmpty()) add(g.machine.machineName.ifEmpty { g.machine.machineId.take(12) } to list)
            }
        }
    } else {
        listOf(null to bots)
    }
    Scaffold(
        snackbarHost = { PageFeedback(model) },
        topBar = {
            NavBar(
                leave,
                actions = {
                    PlainButton(enabled = ready && !busy, onClick = {
                        busy = true
                        scope.launch {
                            val members = picked.keys.map { member(it) }
                            // Asked again as the room is made: one that may not take its turn is named first, and the
                            // room is made only when the owner makes it again knowing that.
                            val found = check(members)
                            val bad = found?.let { unreachableKey(it) }
                            if (bad == null || (bad.isNotEmpty() && bad != warned)) {
                                warned = bad.orEmpty()
                                busy = false
                                return@launch
                            }
                            val created = model.createRoom(CreateRoomRequest(name.trim(), members, mode, maxRounds))
                            busy = false
                            if (created != null) opened(created)
                        }
                    }) { Text(if (busy) t("Creating…", "正在建…") else if (warned.isNotEmpty()) t("Create anyway", "仍然建房间") else t("Create", "建房间"), style = IosType.Headline) }
                },
            ) { Text(t("New room", "新建房间")) }
        },
    ) { pad ->
        LazyColumn(Modifier.fillMaxSize().padding(pad), contentPadding = PaddingValues(16.dp)) {
            item(key = "name") { IosField(name, { name = it.take(64) }, Modifier.fillMaxWidth().padding(bottom = 14.dp), label = t("Name", "房间名")) }
            item(key = "mode") {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    ModeGrid(
                        listOf(
                            MANUAL to t("Manual @", "手动 @"),
                            DESIGNATED to t("Designated", "指定发言"),
                            PARALLEL to t("Parallel", "并行并发"),
                            ROUNDTABLE to t("Round table", "自主圆桌"),
                            INDEPENDENT to t("Blind review", "独立盲审"),
                        ),
                        mode,
                    ) { mode = it }
                    if (mode == ROUNDTABLE) {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                            Text(t("Round limit: up to $maxRounds", "轮次上限：最多 $maxRounds 轮"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                            IosStepper(maxRounds > 1, maxRounds < 20, { maxRounds-- }, { maxRounds++ })
                        }
                    }
                    Text(when (mode) {
                        ROUNDTABLE -> t("Round table: you speak, the bots you name (else the first member) act; a bot naming another hands it on; naming no member (or only bots not in the room), it goes to the next member in order; naming only you, it stops for you. A member silent for 3 minutes is skipped and the table goes on. At the round limit with no [FINAL], the last to speak wraps it up. Stop it any time. A reply starting [FINAL] is the room's agreed result.", "自主圆桌：你说一句，被 @ 的（没 @ 时第一个成员）先动；bot 在回复里 @ 谁，就接力给谁；没 @ 任何成员（或 @ 的 bot 不在房间里）就按成员顺序交给下一位；只 @ 你时停下等你。某个成员 3 分钟没回复就跳过它，圆桌继续。到轮次上限还没人以 [FINAL] 收口，由最后发言的成员汇总共识收口。随时可以停止。以 [FINAL] 开头的回复是共识结果。")
                        DESIGNATED -> t("Designated speaker: messages without @mentions go to the designated member.", "指定发言：未 @ 成员时默认唤醒指定成员。")
                        PARALLEL -> t("Parallel: every message is sent to all online members at once.", "并行并发：每条消息同时并发唤醒所有在线成员作答。")
                        INDEPENDENT -> t("Blind review: members answer independently without seeing peers until revealed.", "独立盲审：成员独立盲审作答，集齐或揭晓后再统一汇总。")
                        else -> t("Manual @: only the bots you name act; a bot naming another only suggests it, for you to hand on.", "手动 @：只有你 @ 到的 bot 才会动；bot 之间 @ 只是建议，由你决定转不转。")
                    }, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp))
                }
            }
            if (warned.isNotEmpty()) item(key = "warned") {
                val names = picked.keys.filter { it in warned.split(" ") }.map { member(it).name.ifEmpty { it } }.joinToString("、")
                Text(t("$names may not take its turn (why is on its row). To make the room with it anyway, tap Create anyway.", "$names 可能接不了力（原因见成员行）。确定要带上它建房间，点「仍然建房间」。"),
                    style = MaterialTheme.typography.bodySmall, color = Warning, modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp))
            }
            if (memberGroups.size == 1 && memberGroups.first().first == null) {
                item(key = "pick-h") { SectionHeader(t("Members", "成员")) }
            }
            memberGroups.forEachIndexed { gi, (groupLabel, groupBots) ->
                if (groupLabel != null) {
                    item(key = "grp-$gi") { SectionHeader(groupLabel, count = groupBots.size) }
                }
                groupBots.forEachIndexed { i, b ->
                    item(key = b.key) {
                        val on = b.key in picked
                        // One card of rows, as every list in the app (工单 #68).
                        Column(Modifier.groupRow(i, groupBots.size, inset = 86.dp)) {
                            Row(Modifier.fillMaxWidth().rowPress {
                                warned = ""
                                if (on) picked = picked - b.key
                                else {
                                    val project = if (b.personal) "" else projectsOf(b).firstOrNull()?.projectId.orEmpty()
                                    picked = picked + (b.key to project)
                                    scope.launch { check(listOf(member(b.key, project))) }
                                }
                            }.padding(horizontal = 16.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically) {
                                RoundCheck(on)
                                HSpace(10)
                                BotFace(b, 28, dot = true)
                                HSpace(10)
                                Text(if (groupLabel != null && !b.personal) b.shortName else b.name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                                HSpace(6)
                                Text(b.state.word, style = MaterialTheme.typography.labelSmall, color = aide.faint)
                            }
                            if (on) {
                                val c = checks[b.key]
                                val problem = c?.let { reachProblem(it, Instant.now()) }.orEmpty()
                                val line = when {
                                    b.key !in checks -> t("Checking whether it can take its turn…", "正在确认能否接力…")
                                    c == null -> t("Couldn't check whether it can take its turn", "没能确认它能否接力")
                                    problem.isEmpty() -> t("Can take its turn", "已确认能接力")
                                    else -> problem
                                }
                                Text(line, style = MaterialTheme.typography.bodySmall, color = if (c != null && problem.isEmpty()) aide.faint else Warning,
                                    modifier = Modifier.padding(start = 86.dp, end = 16.dp, bottom = 10.dp))
                            }
                            if (on && !b.personal) {
                                val ps = projectsOf(b)
                                when {
                                    ps.isEmpty() -> Text(t("No project for it on that machine", "那台机器上没有给它用的项目"), style = MaterialTheme.typography.bodySmall, color = Warning, modifier = Modifier.padding(start = 86.dp, end = 16.dp, bottom = 10.dp))
                                    ps.size > 4 -> {
                                        val chosenId = picked[b.key].orEmpty()
                                        val chosenName = ps.firstOrNull { it.projectId == chosenId }?.let { world.projectTitle(it.machineId, it.projectId) } ?: t("Select project", "选择项目")
                                        Row(
                                            Modifier.padding(start = 86.dp, end = 16.dp, bottom = 10.dp)
                                                .clip(RoundedCornerShape(Radius.Md))
                                                .background(aide.fill)
                                                .pressable { pickingProjectFor = b }
                                                .padding(horizontal = 10.dp, vertical = 6.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            Text(t("Project: ", "项目："), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                            Text(chosenName, style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.primary, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                                            HSpace(4)
                                            Chevron()
                                        }
                                    }
                                    else -> FlowRow(
                                        Modifier.padding(start = 86.dp, end = 16.dp, bottom = 10.dp),
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        verticalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        ps.forEach { p -> ToggleChip(world.projectTitle(p.machineId, p.projectId), picked[b.key] == p.projectId) { picked = picked + (b.key to p.projectId) } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    pickingProjectFor?.let { b ->
        val ps = projectsOf(b)
        ParamSheet(
            t("Project · ${b.name}", "项目 · ${b.name}"),
            picked[b.key].orEmpty(),
            ps.map { ParamOption(it.projectId, world.projectTitle(it.machineId, it.projectId), sub = it.path) },
            emptyList(),
            { picked = picked + (b.key to it) },
        ) { pickingProjectFor = null }
    }
}

/**
 * A shadow letter's sender's own time, beside the post office's, when they are minutes apart (工单 #163): the
 * conversation is in the order the post office took its letters, as a sender's clock may be off.
 */
internal fun claimedText(m: RoomMessage): String? {
    if (m.claimedAt.isEmpty() || m.at.isEmpty()) return null
    val claimed = runCatching { Instant.parse(m.claimedAt) }.getOrNull() ?: return null
    val at = runCatching { Instant.parse(m.at) }.getOrNull() ?: return null
    if (kotlin.math.abs(java.time.Duration.between(at, claimed).toMinutes()) < 5) return null
    return t("its sender says ", "对方自报 ") + java.time.format.DateTimeFormatter.ofLocalizedDateTime(java.time.format.FormatStyle.SHORT).withZone(java.time.ZoneId.systemDefault()).format(claimed)
}
