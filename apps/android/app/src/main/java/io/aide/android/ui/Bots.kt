package io.aide.android.ui

import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import io.aide.android.model.backgroundWaiting
import io.aide.android.model.unfinishedShown
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.ui.unit.IntOffset
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.Machine
import io.aide.android.api.MessageRoute
import io.aide.android.api.Persona
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.title
import io.aide.android.model.humanError
import io.aide.android.model.wakeStateText
import io.aide.android.model.AppModel
import io.aide.android.model.Bot
import io.aide.android.model.ConvParams
import io.aide.android.model.Stuck
import io.aide.android.model.Usable
import io.aide.android.model.agoText
import io.aide.android.model.botConversations
import io.aide.android.model.changedParams
import io.aide.android.model.DSH_AGENT
import io.aide.android.model.currentConversation
import io.aide.android.model.displayTitle
import io.aide.android.model.instant
import io.aide.android.model.machineConnections
import io.aide.android.model.modeChoice
import io.aide.android.model.modeLabel
import io.aide.android.model.effortFor
import io.aide.android.model.modelEfforts
import io.aide.android.model.withCatalogModels
import io.aide.android.model.paramsOf
import io.aide.android.model.botLook
import io.aide.android.model.withLook
import io.aide.android.model.queuedRoute
import io.aide.android.model.roster
import io.aide.android.model.stuckWhy
import io.aide.android.model.withContext
import java.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

// The roster (工单 #57, #63, BOTARK-REF 产品结构纲要), the app's first tab: bots and rooms, nothing else — the rooms,
// the personal agents, the coding agents (a group per machine, headed by its name, 工单 #75).
// A row is its face with its state on the corner, its one name, its state as a pill, one line of what it does lately.
// No machine card or count is here: a machine shows only through its bots' states; the devices tab has the machines.

/** A bot's face, the same on every screen (工单 #62): BotAvatar with its state's dot on the corner (dot: shown). */
@Composable
fun BotFace(b: Bot, size: Int, dot: Boolean = false) = BotAvatar(b, size, if (dot) b.state.presence else null)

/** Its state as a pill, the same words as everywhere (工单 #56), its dot its presence's (工单 #135 P25): one colour per meaning. */
@Composable
fun BotPill(b: Bot) = StatusPill(b.state.word, b.state.presence)

@Composable
fun BotsTab(model: AppModel, openRoom: (io.aide.android.api.Room) -> Unit = {}, newRoom: () -> Unit = {}, open: (String) -> Unit) {
    val world by model.world.collectAsState()
    // Findings too old to show as now are checked again while the roster is open (工单 #53), as the desktop does.
    LaunchedEffect(Unit) {
        while (true) {
            model.awaitForegroundActive()
            model.checkStaleAgents(Instant.now())
            delay(60_000)
        }
    }
    val personas by model.personas.collectAsState()
    LaunchedEffect(Unit) { model.loadPersonas() }
    // A personal agent whose doorbell doesn't get through says so on its row (工单 #229): never broken in silence.
    val doorbells by model.doorbells.collectAsState()
    val r = rememberRoster(world, personas)
    val list = rememberLazyListState()
    var removing by remember { mutableStateOf<Bot?>(null) }
    Column(Modifier.fillMaxSize()) {
        PageTitle("Bot", collapsed = list.collapsed())
        SyncLine(model)
        CompositionLocalProvider(LocalScrolling provides list.isScrollInProgress) {
            LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 24.dp)) {
                if (r.all.isEmpty() && world.watched) item {
                    Text(t("No bot yet: connect a coding agent on a computer (Aide › Settings › Connect), or a personal agent to your account.", "还没有 bot：先在电脑上的 Aide 里连接一个编码 Agent（设置 › 连接），或把个人 Agent 连到你的账号。"), color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp))
                }
                // Rooms beside the bots, first (ROOMS-DESIGN §2).
                if (r.all.isNotEmpty()) roomItems(world.rooms, openRoom, newRoom, world.machines.flatMap { it.status?.roomOutbox.orEmpty() }, r.all)
                botGroup("personal", t("Personal agents", "个人 Agent"), r.personal, open, bell = { b ->
                    b.client?.clientId?.let { id -> doorbells.unwell.firstOrNull { it.clientId == id } }?.let { w -> t("Doorbell: ", "门铃：") + wakeStateText(w.state) }
                }) { removing = it }
                // The coding agents by machine (工单 #75): the head is the machine's name, so a row names the agent alone.
                r.machines.forEach { g -> botGroup("m-${g.machine.machineId}", g.machine.machineName, g.bots, open, short = true) { removing = it } }
            }
        }
    }
    removing?.let { b -> RemoveBotDialog(model, b, world.machines.firstOrNull { it.machineId == b.machineId }?.machineName.orEmpty()) { removing = null } }
}

private fun LazyListScope.botGroup(id: String, title: String, bots: List<Bot>, open: (String) -> Unit, short: Boolean = false, bell: (Bot) -> String? = { null }, remove: (Bot) -> Unit) {
    if (bots.isEmpty()) return
    item(key = "$id-h") { Box(Modifier.padding(top = 12.dp)) { SectionHeader(title, count = bots.size) } }
    bots.forEachIndexed { i, b ->
        item(key = b.key, contentType = "bot") {
            Box(Modifier.animateItem(fadeInSpec = tween(Motion.Medium), placementSpec = Motion.spring(IntOffset.VisibilityThreshold)).groupRow(i, bots.size, inset = 68.dp)) { BotRow(b, short, bell = bell(b), onLongClick = { remove(b) }) { open(b.key) } }
        }
    }
}

/**
 * A roster row (BOTARK-REF §1): face with its state on the corner, the one name with its state as a pill, one line under it.
 * A long press offers deleting it from the roster (工单 #82).
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun BotRow(b: Bot, short: Boolean = false, bell: String? = null, onLongClick: (() -> Unit)? = null, onClick: () -> Unit) {
    // A long press is felt, as in a session's own menu (工单 #288).
    val haptic = LocalHapticFeedback.current
    val press = if (onLongClick == null) Modifier.rowPress(onClick) else Modifier.combinedClickable(remember { MutableInteractionSource() }, Highlight(aide.pressed), onLongClickLabel = t("Delete from the roster", "从名册删除"), onLongClick = { haptic.performHapticFeedback(HapticFeedbackType.LongPress); onLongClick() }, onClick = onClick)
    Row(Modifier.fillMaxWidth().then(press).padding(start = 16.dp, end = 12.dp, top = 11.dp, bottom = 11.dp), verticalAlignment = Alignment.CenterVertically) {
        BotAvatar(b, 40, b.state.presence)
        HSpace(12)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(if (short) b.shortName else b.name, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                HSpace(8)
                BotPill(b)
            }
            Text(b.doing.ifEmpty { b.state.line }, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            bell?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = Warning, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        }
        if (b.waiting > 0) { HSpace(8); CountBadge(b.waiting, Tone.Warn) }
        HSpace(6)
        Chevron()
    }
}

/**
 * Deleting a bot from the roster (工单 #82), the owner's alone, asked first with what it does, as on the desktop: a coding
 * agent its machine found is hidden there (its sessions untouched; the devices tab shows it again); an agent with a grant
 * of its own has it revoked — disconnected first when connected now — and the server forgets it.
 */
@Composable
fun RemoveBotDialog(model: AppModel, b: Bot, machine: String, close: () -> Unit) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    val local = b.key.startsWith("m:")
    val online = b.client?.online == true
    val name = b.name
    val remove = {
        busy = true
        scope.launch {
            model.removeBot(b)
            busy = false
            close()
        }
        Unit
    }
    IosAlert(
        onDismissRequest = { if (!busy) close() },
        title = if (local) t("Remove $name from the roster?", "从名册移除 $name？") else t("Delete $name?", "删除 $name？"),
        message = when {
            local -> t(
                "$name is a coding agent found on $machine. Removed, it is hidden on that machine and leaves the roster; its sessions and the program itself are untouched. To bring it back: on the Machines tab, under that machine's hidden ones, press Show.",
                "$name 是 $machine 上检测到的编码 Agent。移除后它在这台机器上被隐藏，名册里不再显示；它的会话和这台机器上的程序都不受影响。想找回：在机器页这台机器下「已隐藏」处点「显示」。",
            )
            online -> t(
                "$name is connected now. Deleting it disconnects it first and revokes its access, then clears what the server keeps of it — its record, its contact card and any message it didn't pick up: it can't connect again unless it is connected anew. The work it handed out stays on your machines, as it is.",
                "$name 现在连着。删除会先断开它、吊销它的授权，再清掉服务器上它的登记、通讯录名片和没取走的信：它将无法再连进来，要再用 Aide 得重新接入。它派出过的任务留在各台机器上，照常能看。",
            )
            else -> t(
                "$name isn't connected now. Deleting it revokes its access and clears what the server keeps of it — its record, its contact card and any message it didn't pick up — so it leaves the roster. To use Aide again it has to be connected anew. The work it handed out stays on your machines, as it is.",
                "$name 现在没连着。删除会吊销它的授权，并清掉服务器上它的登记、通讯录名片和没取走的信，名册里不再有它。它以后要再用 Aide，得重新接入。它派出过的任务留在各台机器上，照常能看。",
            )
        },
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !busy, onClick = close),
            AlertAction(
                when {
                    local -> t("Remove from the roster", "从名册移除")
                    online -> t("Disconnect and delete", "断开并删除")
                    else -> t("Delete", "删除")
                },
                AlertRole.Destructive, enabled = !busy, onClick = remove,
            ),
        ),
    )
}

/**
 * A bot's own page (工单 #57, #63): who it is and how it stands in the bar (a tap there says it in full), then its
 * conversations in one list (a coding agent, 工单 #67; the one the next message goes to first) or its tasks and its chat
 * (a personal agent), with the box to write to it at the foot (工单 #66). Nothing about it is set here: its settings are a page of their own, from Settings in the bar (工单 #97).
 * What its machine reports in full (versions, checks, sign-in, the bridge) is on the devices tab.
 */
@OptIn(ExperimentalMaterial3Api::class, androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
fun BotPage(model: AppModel, key: String, openSession: (String) -> Unit, edit: (Persona) -> Unit, openDevices: () -> Unit = {}, openOwn: (OwnEntry) -> Unit = {}, openSettings: () -> Unit = {}, openRoom: (io.aide.android.api.Room) -> Unit = {}, openSearchHit: (io.aide.android.api.AntigravitySearchHitEntry) -> Unit = {}, back: () -> Unit) {
    val world by model.world.collectAsState()
    val personas by model.personas.collectAsState()
    LaunchedEffect(Unit) { model.loadPersonas() }
    val b = rememberRoster(world, personas).all.firstOrNull { it.key == key }
    val m = b?.let { x -> world.machines.firstOrNull { it.machineId == x.machineId } }
    var about by rememberSaveable(key) { mutableStateOf(false) }
    Scaffold(
        snackbarHost = { PageFeedback(model) },
        topBar = {
            NavBar(back, lead = b?.let { x -> { BotBarFace(x) { about = true } } }, actions = {
                // Its settings, one tap away and seen at once (工单 #97): the same place on every bot's page.
                // Only icons on the right, as on every page (统一稿 A): the gear, read out as 设置.
                if (b != null) BarButton(onClick = openSettings) { Icon(AideIcons.Settings, t("Settings", "设置")) }
            }) { if (b != null) BotBarTitle(b) { about = true } }
        },
    ) { pad ->
        if (b == null) {
            Centered { Text(t("This bot is gone.", "这个 bot 已经不在了。")) }
            return@Scaffold
        }
        val chat = if (!b.coding && b.client != null) rememberDirectChat(model, b.client.clientId) else null
        val directRooms = if (!b.coding && b.client != null) {
            val botKey = "c:${b.client.clientId}"
            world.machines.flatMap { it.status?.rooms.orEmpty() }
                .filter { it.direct && it.members.any { mem -> mem.botKey == botKey } }
                .sortedByDescending { it.updatedAt }
        } else emptyList()
        val peerShadows = world.rooms.filter { it.shadow && it.members.any { mem -> mem.botKey == b.key } }
        val conv = if (m != null && b.coding) rememberConversation(model, b, m) else null
        val own = if (m != null && b.coding) rememberOwnSessions(model, b) else null
        val plugin = if (m != null && (b.state.bridgeOutdated || b.state.bridgeDown)) machineConnections(m, java.time.Instant.now()).rows.firstOrNull { it.id == "deepseek-bridge" } else null
        // A personal agent's chat follows its newest message as a room does (工单 #241): what was sent and what comes
        // back in view, with the pill back to the end once the owner has scrolled up.
        val scope = rememberCoroutineScope()
        val list = rememberLazyListState()
        val follow = if (chat != null) rememberFollowEnd(list, remember(chat.messages) { chat.messages.map { "m-${it.messageId}" } }) else null
        Column(Modifier.fillMaxSize().padding(pad).consumeWindowInsets(pad)) {
            Box(Modifier.weight(1f)) {
            LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 16.dp)) {
                // Always there, so that what comes in over the rest is seen while the list is at its top, not scrolled past.
                item(key = "top") { Spacer(Modifier.height(1.dp)) }
                // What stands in the way of using it, with the way out: only while there is one. How it stands is in the bar.
                if (m != null && plugin == null && saidBelow(b)) item(key = "blocked") {
                    Column(Modifier.itemMotion(this).fillMaxWidth().padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(b.state.line, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        // Claude Code's command line not signed in, or unconfirmed: signed in from here (工单 #51, #108).
                        if (b.state.login) AgentSignIn(model, m) else FixOnMachines(openDevices)
                    }
                }
                // DSH's Aide plugin out of date (工单 #283) or not coming up (工单 #307): one line, the install, and why.
                if (plugin != null && m != null) item(key = "plugin") {
                    Box(Modifier.itemMotion(this).fillMaxWidth().padding(top = 12.dp)) { PluginInstall(model, m, plugin, openSession, lead = b.state.word, why = b.state.line) }
                }
                taskItems(b, world, openSession, model::archiveFromList)
                if (peerShadows.isNotEmpty()) peerShadowItems(peerShadows, openRoom)
                if (chat != null) chatItems(model, chat, b, directRooms)
                if (conv != null) conversationItems(model, conv, b, world, scope, openSession)
                if (own != null && m != null) ownSessionItems(own, b, m.machineName, openOwn, model = model, openSearchHit = openSearchHit)
            }
            if (follow != null) ToBottomPill(follow, Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp))
            }
            if (conv != null && m != null) ConversationComposer(model, conv, b, m)
            conv?.let { ConversationDialogs(model, it) }
            if (chat != null) ChatCompose(model, chat, b) { follow?.toEnd(smooth = true) }
        }
        if (about) BotAboutSheet(
            b, { about = false },
            // Its look (工单 #83): its contact, or a new one with its name and face.
            look = if (b.coding && m != null) ({ about = false; edit(b.personas.firstOrNull() ?: newPersona(b, m)) }) else null,
            machines = if (b.coding) ({ about = false; openDevices() }) else null,
        )
    }
}

/** Its face in the bar, with its state's dot. */
@Composable
private fun BotBarFace(b: Bot, onClick: () -> Unit) = Box(Modifier.dimPress(onClick = onClick)) { BotAvatar(b, 36, b.state.presence) }

/** Its name and, under it, how it stands in a line; a tap says it in full. */
@Composable
private fun BotBarTitle(b: Bot, onClick: () -> Unit) {
    val word = b.state.word
    // What the page itself tells of, with the way out, is a word here.
    val line = when {
        b.state.bridgeOutdated || b.state.bridgeDown || saidBelow(b) -> word
        b.state.line.startsWith(word) -> b.state.line
        else -> "$word · ${b.state.line}"
    }
    Column(Modifier.dimPressArea(onClickLabel = t("How it stands", "状态详情"), onClick = onClick)) {
        Text(b.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
        WordFade(line) { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis) }
    }
}

/** A coding agent that can't be used, or not surely signed in, but for one the owner paused: its page says why and what to do. */
private fun saidBelow(b: Bot) = b.coding && (b.state.login || (b.state.usable == Usable.NO && b.state.why != io.aide.android.model.NotReady.PAUSED))

@Composable
private fun FixOnMachines(openDevices: () -> Unit) =
    Text(t("Fix it on the Machines tab ›", "去机器页处理 ›"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary, modifier = Modifier.dimPress(onClick = openDevices).padding(vertical = 2.dp))

/** How it stands, in full: its state, what that means, what was last read, and its face to change. */
@Composable
private fun BotAboutSheet(b: Bot, close: () -> Unit, look: (() -> Unit)?, machines: (() -> Unit)?) {
    IosSheet(onDismissRequest = close, title = t("How it stands", "状态详情")) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp).padding(bottom = 20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                BotAvatar(b, 56, b.state.presence)
                HSpace(14)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(b.name, style = MaterialTheme.typography.titleMedium)
                    BotPill(b)
                }
                if (look != null) TintedButton(look) { Text(t("Change its avatar", "换头像")) }
            }
            Text(b.state.line, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (b.coding && b.state.usable == Usable.UNVERIFIED) Text(t("Not confirmed lately: messages can be sent, but whether it is there is not checked.", "还没确认状态：能派，但对方在不在没核实。"), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (machines != null && b.state.usable != Usable.YES && b.state.why != io.aide.android.model.NotReady.PAUSED) FixOnMachines(machines)
        }
    }
}

/** How many tasks done lately its page shows (the tasks tab has them all). */
private const val RECENT_TASKS = 3

/**
 * What a coding agent does for others: those another agent handed it that wait for you, are at work, or have a result
 * not opened. The owner's own are its conversations, each with its state there, so none is on the page twice.
 */
private fun LazyListScope.handedTaskItems(b: Bot, world: io.aide.android.model.World, openSession: (String) -> Unit, archive: (Session) -> Unit) {
    val k = world.bucketsOf(b)
    val rows = (k.needsYou + k.inProgress + k.unseen).filter { it.createdBy != "owner" }
    if (rows.isEmpty()) return
    item(key = "tasks-h") { Box(Modifier.itemMotion(this)) { SectionHeader(t("Tasks", "任务动态"), count = rows.size, tone = if (k.needsYou.none { it.createdBy != "owner" }) Tone.Quiet else Tone.Warn) } }
    rows.forEachIndexed { i, s -> item(key = "t-${s.sessionId}", contentType = "session") { Box(Modifier.itemMotion(this).groupRow(i, rows.size, inset = 68.dp)) { SessionRow(s, rowWords(s, world), { archive(s) }) { openSession(s.sessionId) } } } }
}

/**
 * What a personal agent is doing (工单 #97 补充二): its tasks waiting for you, at work, with a result not opened, and the last few done,
 * each with its state — the same buckets and rows as the tasks tab (World.bucketsOf), so a task reads the same on both.
 */
private fun LazyListScope.taskItems(b: Bot, world: io.aide.android.model.World, openSession: (String) -> Unit, archive: (io.aide.android.api.Session) -> Unit) {
    if (b.coding) return handedTaskItems(b, world, openSession, archive)
    val k = world.bucketsOf(b)
    val rows = k.needsYou + k.inProgress + k.unseen + k.recent.take(RECENT_TASKS)
    val earlier = k.recent.size - RECENT_TASKS
    item(key = "tasks-h") { Box(Modifier.padding(top = 4.dp)) { SectionHeader(t("Tasks", "任务动态"), count = rows.size + earlier.coerceAtLeast(0), tone = if (k.needsYou.isEmpty()) Tone.Quiet else Tone.Warn) } }
    if (rows.isEmpty()) item(key = "tasks-none") {
        Text(t("No task for ${b.name} yet.", "${b.name} 还没有任务。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(vertical = 8.dp, horizontal = 16.dp))
    }
    rows.forEachIndexed { i, s -> item(key = "t-${s.sessionId}", contentType = "session") { Box(Modifier.groupRow(i, rows.size, inset = 68.dp)) { SessionRow(s, rowWords(s, world), { archive(s) }) { openSession(s.sessionId) } } } }
    if (earlier > 0) item(key = "tasks-more") {
        Text(t("$earlier earlier: on the Home tab", "还有 $earlier 个更早的：在「首页」"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(vertical = 6.dp, horizontal = 16.dp))
    }
}

/** A coding agent's conversations on its page (工单 #67): the chosen one (this phone's), the composer's choices, what was said. */
class Conversation(val botKey: String) {
    var chosen by mutableStateOf<String?>(null)
    var params by mutableStateOf<ConvParams?>(null)
    var state by mutableStateOf<ComposerState>(ComposerState.Idle)
    var showAllOpen by mutableStateOf(false)
    var showArchived by mutableStateOf(false)
    /** 别的 agent 派给它的, folded as the archived are (工单 #224); in it, the archived of them apart. */
    var showOthers by mutableStateOf(false)
    var showOthersArchived by mutableStateOf(false)
    /** The archived conversation asked to be deleted (工单 #199), and how deleting went, said under the list (failed or not). */
    var deleting by mutableStateOf<Session?>(null)
    var deleteNote by mutableStateOf<Pair<Boolean, String>?>(null)
    /** The archived one another agent handed it, asked to be deleted (工单 #312). */
    var deletingHanded by mutableStateOf<Session?>(null)
}

@Composable
private fun rememberConversation(model: AppModel, b: Bot, m: Machine): Conversation {
    val c = remember(b.key) { Conversation(b.key).also { it.chosen = model.chosenConversation(b.key) } }
    return c
}

private const val MAX_OPEN_CONVS = 5

/** The conversations in one list: the one the next message goes to first ([cur], null for a new one), then the newest. */
internal fun conversationRows(convs: io.aide.android.model.BotConversations, cur: Session?, all: Boolean): List<Session> {
    val rest = convs.open.filter { it.sessionId != cur?.sessionId }
    val room = MAX_OPEN_CONVS - if (cur != null) 1 else 0
    // One that waits for you, is at work or has a result not opened shows however far down it is.
    val shown = if (all || rest.size <= room) rest else rest.filterIndexed { i, s -> i < room || io.aide.android.model.needsYou(s) || io.aide.android.model.isLive(s) || io.aide.android.model.doneUnseen(s) }
    return listOfNotNull(cur) + shown
}

/** The one list of its conversations; each row says how it stands, a tap opens it, its ⋯ sends the next message there. */
private fun LazyListScope.conversationItems(model: AppModel, c: Conversation, b: Bot, world: io.aide.android.model.World, scope: kotlinx.coroutines.CoroutineScope, openSession: (String) -> Unit) {
    val convs = botConversations(b.machineId, b.agent, world.sessions.values)
    val cur = currentConversation(convs, c.chosen)
    val none = convs.open.isEmpty() && convs.archived.isEmpty()
    fun choose(id: String) { c.chosen = id; model.chooseConversation(b.key, id); c.state = ComposerState.Idle }
    item(key = "conv-h") {
        SectionHeader(t("Conversations", "对话")) {
            Appear(cur != null) {
                Row(Modifier.dimPressArea { choose("new") }.padding(vertical = 2.dp), verticalAlignment = Alignment.CenterVertically) {
                    Icon(AideIcons.Plus, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.primary)
                    HSpace(4)
                    Text(t("New conversation", "开启新对话"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
                }
            }
        }
    }
    if (none) item(key = "conv-none") {
        Text(t("Nothing with ${b.name} yet: write below.", "还没和 ${b.name} 聊过：在下面写一条。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.itemMotion(this).padding(horizontal = 16.dp, vertical = 4.dp))
    }
    val shown = conversationRows(convs, cur, c.showAllOpen)
    // An archived one that is the current stands first; it is not listed again with the archived.
    val archived = convs.archived.filter { it.sessionId != cur?.sessionId }
    val head = if (cur == null && !none) 1 else 0
    val size = head + shown.size
    if (head == 1) item(key = "conv-new") { Box(Modifier.itemMotion(this).groupRow(0, size)) { NewConversationRow() } }
    @Composable fun Row(s: Session) = ConversationRow(
        s, s.sessionId == cur?.sessionId, world, onChoose = { choose(s.sessionId) }, onOpen = { openSession(s.sessionId) },
        onArchive = { scope.launch { model.archive(s, s.status != SessionStatus.ARCHIVED)?.let { why -> c.state = ComposerState.Failed(why) } } },
        onDelete = if (s.status == SessionStatus.ARCHIVED) ({ c.deleteNote = null; c.deleting = s }) else null,
    )
    shown.forEachIndexed { i, s -> item(key = "c-${s.sessionId}", contentType = "conversation") { Box(Modifier.itemMotion(this).groupRow(head + i, size)) { Row(s) } } }
    val openCount = convs.open.size
    if (openCount > MAX_OPEN_CONVS) item(key = "conv-all") {
        Fold(if (c.showAllOpen) t("Show fewer", "收起部分对话") else t("Show all ($openCount)", "展开全部（$openCount）"), c.showAllOpen, Modifier.itemMotion(this)) { c.showAllOpen = !c.showAllOpen }
    }
    if (archived.isNotEmpty()) {
        item(key = "conv-arch") {
            Fold(if (c.showArchived) t("Hide archived", "收起已归档") else t("Archived (${archived.size})", "已归档（${archived.size}）"), c.showArchived, Modifier.itemMotion(this)) { c.showArchived = !c.showArchived }
        }
        if (c.showArchived) archived.forEachIndexed { i, s -> item(key = "a-${s.sessionId}", contentType = "conversation") { Box(Modifier.itemMotion(this).groupRow(i, archived.size)) { Row(s) } } }
    }
    // How deleting an archived one went, here where it was deleted (工单 #199).
    c.deleteNote?.let { (failed, text) ->
        item(key = "conv-deleted") { Text(text, style = MaterialTheme.typography.bodySmall, color = if (failed) Warning else Positive, modifier = Modifier.itemMotion(this).padding(horizontal = 16.dp, vertical = 2.dp)) }
    }
    // What other agents handed it: one line with its count, folded as the archived are (工单 #224), not a list that
    // only grows; opened, every one, and those of them archived apart (in no bucket, never lost from here).
    val handedArchived = io.aide.android.model.handedArchived(b.machineId, b.agent, world.sessions.values)
    val others = convs.others
    if (others.isEmpty() && handedArchived.isEmpty()) return
    item(key = "handed") {
        Fold(t("Handed to it by other agents · ${others.size}", "别的 Agent 派给它的 · ${others.size}"), c.showOthers, Modifier.itemMotion(this)) { c.showOthers = !c.showOthers }
    }
    if (!c.showOthers) return
    others.forEachIndexed { i, s -> item(key = "h-${s.sessionId}", contentType = "session") { Box(Modifier.itemMotion(this).groupRow(i, others.size, inset = 68.dp)) { SessionRow(s, rowWords(s, world), { model.archiveFromList(s) }, more = true) { openSession(s.sessionId) } } } }
    if (handedArchived.isEmpty()) return
    item(key = "handed-arch") {
        Fold(if (c.showOthersArchived) t("Hide archived", "收起已归档") else t("Archived (${handedArchived.size})", "已归档（${handedArchived.size}）"), c.showOthersArchived, Modifier.itemMotion(this)) { c.showOthersArchived = !c.showOthersArchived }
    }
    if (c.showOthersArchived) handedArchived.forEachIndexed { i, s -> item(key = "ha-${s.sessionId}", contentType = "session") { Box(Modifier.itemMotion(this).groupRow(i, handedArchived.size, inset = 68.dp)) { SessionRow(s, rowWords(s, world), { model.unarchiveFromList(s) }, delete = { c.deletingHanded = s }, more = true) { openSession(s.sessionId) } } } }
}

/** A list's fold under it, in line with its rows' words. */
@Composable
internal fun Fold(text: String, open: Boolean, modifier: Modifier = Modifier, onToggle: () -> Unit) =
    Box(modifier) { ExpandLink(text, open, Modifier.padding(vertical = 8.dp, horizontal = 16.dp), onToggle = onToggle) }

/** Asked before a conversation goes for good (工单 #199, #312). */
@Composable
private fun ConversationDialogs(model: AppModel, c: Conversation) {
    c.deleting?.let { s ->
        DeleteConversationDialog(model, s, cancel = { c.deleting = null }) { why ->
            c.deleting = null
            c.deleteNote = if (why == null) false to t("Deleted “${displayTitle(s)}”", "已删除「${displayTitle(s)}」") else true to t("Couldn’t delete “${displayTitle(s)}”: $why", "没删掉「${displayTitle(s)}」：$why")
        }
    }
    c.deletingHanded?.let { DeleteFromList(model, it) { c.deletingHanded = null } }
}

/**
 * Deleting an archived conversation (工单 #199), asked first: it goes for good, with what was said in it; the work it
 * did stays on its branch. Only the archived have it: an open one is archived first.
 */
@Composable
private fun DeleteConversationDialog(model: AppModel, s: Session, cancel: () -> Unit, done: (String?) -> Unit) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    val title = displayTitle(s)
    IosAlert(
        onDismissRequest = { if (!busy) cancel() },
        title = t("Delete “$title”?", "删除「$title」？"),
        message = if (s.branch.isNotEmpty()) t(
            "Its record and conversation will be permanently deleted; this can’t be undone. The agent’s changes remain on branch ${s.branch}.",
            "任务记录和对话会被永久删除，无法恢复。Agent 做的改动仍保留在分支 ${s.branch} 上。",
        ) else t("Its record and conversation will be permanently deleted; this can’t be undone.", "任务记录和对话会被永久删除，无法恢复。"),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !busy, onClick = cancel),
            AlertAction(if (busy) t("Deleting…", "正在删…") else t("Delete", "删除"), AlertRole.Destructive, enabled = !busy) {
                busy = true
                scope.launch {
                    val why = model.deleteConversation(s)
                    busy = false
                    done(why)
                }
            },
        ),
    )
}

/** An archived session deleted from a list of them (工单 #312), asked first; how it went is said at the page's foot, as archiving there is. */
@Composable
internal fun DeleteFromList(model: AppModel, s: Session, close: () -> Unit) = DeleteConversationDialog(model, s, close) { why ->
    close()
    model.say(if (why == null) t("Deleted “${displayTitle(s)}”", "已删除「${displayTitle(s)}」") else t("Couldn’t delete “${displayTitle(s)}”: $why", "没删掉「${displayTitle(s)}」：$why"))
}

/** Where the next message goes when no conversation is chosen: it starts one. */
@Composable
private fun NewConversationRow() {
    Row(Modifier.fillMaxWidth().background(currentFill()).padding(start = 14.dp, end = 16.dp, top = 11.dp, bottom = 11.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(AideIcons.Plus, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.primary)
        HSpace(12)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(t("New conversation", "新对话"), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            Text(t("The next message starts it", "下一条消息会开始它"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        CurrentTag()
    }
}

/** The current row's wash: told from the other rows and, in light, from the page. */
@Composable
private fun currentFill() = aide.accentSubtle.let { it.copy(alpha = it.alpha * 0.45f) }

/** 当前: where the next message goes. */
@Composable
private fun CurrentTag() = Text(
    t("Current", "当前"), Modifier.clip(CircleShape).background(aide.accentSubtle).padding(horizontal = 9.dp, vertical = 3.dp),
    style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, color = aide.blueOnSubtle, maxLines = 1,
)

/** One conversation: how it stands and what it does now, its project, when; a tap opens it, its ⋯ has the rest. */
@Composable
private fun ConversationRow(s: Session, current: Boolean, world: io.aide.android.model.World, onChoose: () -> Unit, onOpen: () -> Unit, onArchive: () -> Unit, onDelete: (() -> Unit)? = null) {
    var menuOpen by remember(s.sessionId) { mutableStateOf(false) }
    val tone = sessionTone(s)
    val news = io.aide.android.model.doneUnseen(s)
    val fill = androidx.compose.animation.animateColorAsState(if (current) currentFill() else currentFill().copy(alpha = 0f), tween(Motion.Medium, easing = Motion.EaseOut), label = "current")
    Row(
        Modifier.fillMaxWidth().drawBehind { drawRect(fill.value) }.clickable(remember { MutableInteractionSource() }, Highlight(aide.pressed), onClickLabel = t("Open", "打开"), onClick = onOpen)
            .padding(start = 14.dp, end = 4.dp, top = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        StatusDot(s)
        HSpace(13)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(displayTitle(s), style = MaterialTheme.typography.bodyMedium, fontWeight = if (news) FontWeight.Bold else FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val state = if (news) t("Done, not opened yet", "已完成，还没看") else statusLine(s, world)
            val rest = listOf(world.projectTitle(s.machineId, s.projectId), agoText(instant(s.updatedAt), Instant.now())).filter { it.isNotEmpty() }.joinToString(" · ")
            val said = if (tone == Tone.Bad || tone == Tone.Warn || news) toneColor(if (news) Tone.Live else tone) else Color.Unspecified
            Text(
                androidx.compose.ui.text.buildAnnotatedString {
                    pushStyle(androidx.compose.ui.text.SpanStyle(color = said)); append(state); pop()
                    append(" · $rest")
                },
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            // Waiting on work left in the background (工单 #276), or its turn ended unfinished (工单 #277).
            if (backgroundWaiting(s).isNotEmpty() || unfinishedShown(s).isNotEmpty()) Row(Modifier.padding(top = 2.dp), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                BackgroundChip(s)
                UnfinishedChip(s)
            }
        }
        if (current) { HSpace(8); CurrentTag() }
        Box {
            BarButton({ menuOpen = true }) {
                Icon(AideIcons.More, t("More actions", "更多操作"), tint = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            IosMenu(
                menuOpen,
                { menuOpen = false },
                listOfNotNull(
                    if (current) null else MenuEntry(t("Send the next message here", "下一条发到这里")) { menuOpen = false; onChoose() },
                    MenuEntry(if (s.status == SessionStatus.ARCHIVED) t("Unarchive", "取消归档") else t("Archive", "归档")) { menuOpen = false; onArchive() },
                    onDelete?.let { del -> MenuEntry(t("Delete", "删除"), destructive = true) { menuOpen = false; del() } },
                ),
            )
        }
    }
}

/** The box to write to a coding agent (工单 #66), going on in its conversation or starting one (工单 #67). */
@Composable
private fun ConversationComposer(model: AppModel, c: Conversation, b: Bot, m: Machine) {
    val world by model.world.collectAsState()
    val scope = rememberCoroutineScope()
    val convs = botConversations(b.machineId, b.agent, world.sessions.values)
    val cur = currentConversation(convs, c.chosen)
    val projects = world.projects.filter { it.machineId == m.machineId && (it.agents.isEmpty() || b.agent in it.agents) }
    val persona = b.personas.firstOrNull()
    // Antigravity's models: as its sessions offered them, each with its efforts (工单 #187 返修, #203).
    val a = withCatalogModels(m.status?.agents?.firstOrNull { it.name == b.agent })
    // A project not named is the agent's default workspace (工单 #230: its machine fills it in, said on the chip), never
    // a list's first.
    val base = cur?.let { paramsOf(it, a?.models.orEmpty()) } ?: ConvParams(persona?.projectId.orEmpty(), persona?.model.orEmpty(), persona?.effort.orEmpty(), persona?.mode.orEmpty())
    val defaultProject = projects.firstOrNull { it.projectId == a?.defaults?.project }
    // Again once it says the model/effort/mode it runs (工单 #99, #218: read back as it starts), so that is no change.
    LaunchedEffect(cur?.sessionId, c.chosen, cur?.model, cur?.effort, cur?.mode) { c.params = base }
    val p = c.params ?: base
    var text by rememberSaveable(b.key) { mutableStateOf("") }
    val sendKey = rememberSendKey(b.key)
    val attach = rememberAttachments(b.key)
    val stuck = cur?.let { stuckWhy(it, world.projects, m) }
    val changed = cur?.let { changedParams(it, p, a?.models.orEmpty()) }.orEmpty()
    val fresh = cur == null || changed.isNotEmpty()
    val sendWay = rememberSendWay(cur.takeIf { !fresh })
    val names = mapOf("project" to t("project", "项目"), "model" to t("model", "模型"), "effort" to t("effort", "推理强度"), "mode" to t("mode", "模式"))
    // DSH's permission next to the project's (工单 #89): its default named, a choice above it said before sending.
    val permission = modeChoice(b.agent, p.mode, if (p.projectId.isEmpty()) defaultProject else projects.firstOrNull { it.projectId == p.projectId }, a?.modes.orEmpty())
    // The default names the mode it is (工单 #180 C, the desktop's), as the model's default names its model.
    val ownMode = a?.own?.mode.orEmpty().let { id -> if (id.isEmpty()) "" else modeLabel(b.agent, a?.modes?.firstOrNull { it.id == id } ?: io.aide.android.api.AgentMode(id)) }
    val modeOptions = if (a != null && a.modes.isNotEmpty()) listOf(ParamOption("", permission.defaultLabel ?: if (ownMode.isNotEmpty()) t("Default · $ownMode", "默认 · $ownMode") else t("Default mode", "默认模式"))) + a.modes.map { ParamOption(it.id, modeLabel(b.agent, it)) } else emptyList()
    val caution = permission.above != null || p.mode == "danger-full-access" || p.mode == "bypassPermissions"
    // A model that takes no effort while others do: choosing one of them is the way (工单 #180 C).
    val effortWhy = if (p.model.isNotEmpty() && a?.models.orEmpty().any { it.efforts.isNotEmpty() }) t("The chosen model takes no reasoning effort: to set one, first pick a model under Model that takes it", "所选模型不分推理强度：要调强度，先在「模型」里换一个分强度的模型") else null
    fun send(contextOf: Session? = null) {
        // What goes: written on meanwhile, the words stay once it went (工单 #297 #43).
        val went = text
        val body = went.trim()
        if (body.isEmpty() && attach.files.isEmpty()) return
        c.state = ComposerState.Sending
        scope.launch {
            val to = if (contextOf == null && !fresh) cur else null
            val prompt = contextOf?.let { withContext(it, displayTitle(it), body) } ?: body
            val key = sendKey.of(prompt, p.toString(), *attach.files.map { it.id }.toTypedArray())
            model.converse(m.machineId, b.agent, to, p, prompt, key, attach.wire(), sendWay?.way).fold({ s ->
                // Waiting for the next turn is said so, not as sent (工单 #302).
                val route = queuedRoute(s, key)
                if (to == null) { c.chosen = s.sessionId; model.chooseConversation(b.key, s.sessionId) }
                c.state = ComposerState.Done(
                    when {
                        to != null && route == MessageRoute.QUEUED -> t("Queued in “${displayTitle(to)}”: it goes with the next turn", "已排队，「${displayTitle(to)}」这一轮跑完就发出")
                        to != null && route == MessageRoute.STEER_FAILED -> t("Couldn't join the running turn: queued in “${displayTitle(to)}” for the next one", "没能插进这一轮，已在「${displayTitle(to)}」里排队，下一轮发出")
                        to != null -> t("Sent in “${displayTitle(to)}”", "已发到「${displayTitle(to)}」")
                        cur != null && changed.isNotEmpty() -> t("New conversation: you changed the ${changed.joinToString(", ") { names[it]!! }}", "已开新对话：换了${changed.joinToString("、") { names[it]!! }}")
                        else -> t("New conversation started", "已开新对话")
                    },
                )
                text = afterSend(text, went)
                attach.clear()
                sendKey.taken()
            }, { e -> c.state = ComposerState.Failed(humanError(e)) { send(contextOf) } })
        }
    }
    val why = when {
        b.state.usable == Usable.NO -> ComposerWhy(t("${b.state.word}: can't send now", "${b.state.word}：现在派不了"), warn = true)
        stuck == Stuck.ARCHIVED -> ComposerWhy(t("Archived: sending unarchives it first", "这条对话已归档：发消息会先取消归档，再接着聊"))
        stuck != null -> ComposerWhy(
            if (stuck == Stuck.PROJECT_GONE) t("Its project is gone: read only", "这条对话的项目已经不在了：只能看、不能续") else t("This agent is no longer there: read only", "这台机器上已经没有这个 Agent：只能看、不能续"),
            warn = true, action = t("New one with its context", "带着它的上下文开新对话") to { send(cur) },
        )
        projects.isEmpty() -> ComposerWhy(t("No project here for this agent yet: add one in Aide on the computer.", "这台电脑上还没有给它用的项目：在电脑上的 Aide 里添加一个。"))
        permission.above != null -> ComposerWhy(permission.above, warn = true)
        cur != null && changed.isNotEmpty() -> ComposerWhy(t("You changed the ${changed.joinToString(", ") { names[it]!! }}: the next message starts a new conversation", "换了${changed.joinToString("、") { names[it]!! }}：下一条会开新对话"))
        else -> null
    }
    val modeTitle = if (a?.modes.orEmpty().any { io.aide.android.model.isDSHPreset(it.id) } || io.aide.android.model.usesPermissionPresets(b.agent)) t("Permission", "权限") else t("Mode", "模式")
    Composer(
        text, { text = it; if (c.state is ComposerState.Done || c.state is ComposerState.Failed) c.state = ComposerState.Idle }, { send() },
        t("Message ${b.name}", "给 ${b.name} 发消息"), c.state,
        enabled = b.state.usable != Usable.NO && projects.isNotEmpty() && (stuck == null || stuck == Stuck.ARCHIVED),
        why = why,
        way = sendWay,
        agent = b.name,
        plus = listOf(PlusItem(t("New conversation", "开启新对话"), cur != null) { c.chosen = "new"; model.chooseConversation(b.key, "new") }),
        attach = attach,
        images = a?.capabilities?.images ?: true,
        // The machine's work-order macros (!plan, !implement), and a new conversation (工单 #92).
        commands = listOf(
            SlashCommand("plan", t("Plan only: no changes until you say so", "只做计划：你点头前不改任何东西")) { text = "!plan " },
            SlashCommand("implement", t("Implement it, run the tests, and sum up", "直接实现，跑测试，最后小结")) { text = "!implement " },
        ) + (if (cur != null) listOf(SlashCommand("new", t("Start a new conversation", "开启新对话")) { c.chosen = "new"; model.chooseConversation(b.key, "new") }) else emptyList()),
        // The same four as the desktop's, in its order (工单 #140 P11, #203): where, then what it runs with.
        chips = {
            if (projects.isNotEmpty()) ProjectControl(
                (if (cur == null) listOf(ParamOption("", defaultProject?.let { t("Default · ${it.title()}", "默认 · ${it.title()}") } ?: t("No default workspace: pick one", "未设默认工作区：请选一个"), sub = defaultProject?.path.orEmpty())) else emptyList()) +
                    projects.map { ParamOption(it.projectId, it.title(), sub = it.path) },
                p.projectId,
            ) { c.params = p.copy(projectId = it) }
            ParamPill(listOf(
                // Another model keeps the effort where it takes it (the desktop's), else its default.
                modelParam(b.agent, a, p.model, world.sessions.values.any { it.machineId == m.machineId && it.agent == b.agent }) { c.params = p.copy(model = it, effort = effortFor(a, it, p.effort)) },
                // The model left at its default takes its default model's efforts (工单 #180 C), not none.
                effortParam(b.agent, modelEfforts(a, p.model), p.effort, effortWhy) { c.params = p.copy(effort = it) },
                modeParam(b.agent, modeTitle, p.mode, modeOptions, caution) { c.params = p.copy(mode = it) },
            ))
        },
        telemetry = {
            ComposerTelemetryBar(agent = a, modelId = p.model, session = if (fresh) null else cur, model = model, machineId = m.machineId)
        },
    )
}

/** A new contact for a coding agent: its first takes the bot's name and its face as it is now (工单 #83). */
internal fun newPersona(b: Bot, m: Machine): Persona {
    val p = Persona(machineId = m.machineId, agent = b.agent, name = if (b.personas.isEmpty()) b.name else "")
    return if (b.personas.isEmpty()) p.withLook(botLook(b)) else p
}

/** Peer shadow conversations involving this bot (工单 #124), read-only. */
private fun LazyListScope.peerShadowItems(shadows: List<io.aide.android.api.Room>, openRoom: (io.aide.android.api.Room) -> Unit) {
    item(key = "peer-h") { SectionHeader(t("Conversations with other agents", "与别的 Agent 的对话"), count = shadows.size) }
    shadows.forEachIndexed { i, r ->
        item(key = "peer-${r.roomId}") {
            Box(Modifier.groupRow(i, shadows.size, inset = 16.dp)) {
                Row(Modifier.fillMaxWidth().rowPress { openRoom(r) }.padding(horizontal = 16.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(r.name, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                            HSpace(6)
                            StatusPill(t("Read-only", "只读"), Tone.Quiet)
                        }
                        Text(roomLine(r), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    HSpace(6)
                    Chevron()
                }
            }
        }
    }
}

/** The owner's conversation with a personal agent: its direct room on its host, read again every few seconds. */
class DirectChat {
    var room by mutableStateOf<io.aide.android.api.Room?>(null)
    var messages by mutableStateOf<List<io.aide.android.api.RoomMessage>>(emptyList())
    var failed by mutableStateOf<String?>(null)
    var state by mutableStateOf<ComposerState>(ComposerState.Idle)
    var lightChat by mutableStateOf(false)
    var creating by mutableStateOf(false)
    /** Archived ("archived"), brought back ("open") or deleted ("deleted") here (工单 #202): so at once, before the machines' status. */
    var put by mutableStateOf<Map<String, String>>(emptyMap())
    var showAll by mutableStateOf(false)
    var showArchived by mutableStateOf(false)
    /** The archived conversation asked to be deleted, and how archiving or deleting went, said in the list (failed or not). */
    var deleting by mutableStateOf<io.aide.android.api.Room?>(null)
    var note by mutableStateOf<Pair<Boolean, String>?>(null)
    var mutVersion: Int = 0
}

@Composable
private fun rememberDirectChat(model: AppModel, clientId: String): DirectChat {
    val chat = remember(clientId) { DirectChat() }
    LaunchedEffect(clientId) {
        // Why it can't be had is said here, on this page (工单 #60, #61), in the person's words.
        val r = model.openDirectRoomOr(clientId) { chat.failed = it }
        chat.room = r
        if (r != null) chat.lightChat = r.mode == LIGHT
    }
    LaunchedEffect(chat.room?.roomId) {
        val r = chat.room ?: return@LaunchedEffect
        while (true) {
            model.awaitForegroundActive()
            val v = chat.mutVersion
            model.roomMessages(r)?.let {
                if (chat.mutVersion == v && chat.room?.roomId == r.roomId) chat.messages = it
            }
            delay(3_000)
        }
    }
    return chat
}

/**
 * What became of the owner's message for a member, in words (工单 #71: sent → it took it → it answered; #70: queued,
 * quiet; #160: still not taken a day on, it may not arrive), as the desktop's deliveryWords.
 */
fun deliveryWords(state: String, name: String, reason: String, reminded: Boolean, untaken: Boolean = false): Pair<String, Boolean> = when (state) {
    "ROOM_DELIVERY_STATE_SENT" -> if (untaken) t("$name hasn't taken it for a day: it may not arrive", "$name 已一天没来取信，可能送不到") to true else if (reminded) t("$name has been quiet for two minutes: you were told", "$name 两分钟没动静，已提醒你") to true else t("Sent: waiting for $name to take it", "已发出：等 $name 取信") to false
    "ROOM_DELIVERY_STATE_TAKEN" -> if (reminded) t("$name has been quiet for two minutes: you were told", "$name 两分钟没动静，已提醒你") to true else t("$name took it", "$name 已取信") to false
    "ROOM_DELIVERY_STATE_QUEUED" -> t("Queued: as many bots as can work at once are busy; $name is woken when its turn comes", "排队中：同时在忙的 bot 已到上限，轮到时自动叫醒 $name") to false
    "ROOM_DELIVERY_STATE_REPLIED" -> t("$name answered", "$name 已回复") to false
    // The machine says it in words; a machine from before kept the error's own text ("c_… has no inbox yet"), which is
    // not shown (工单 #235): what it means and what to do instead.
    else -> (if (reasonInWords(reason)) reason else t("Didn't reach $name: you can send it again later; the details are in the Aide log of the machine keeping this conversation.", "没送到 $name：可以稍后重发；详细原因在保存这条对话的机器的 Aide 日志里。")) to true
}

/** A delivery's reason as the machine words it (Chinese, for now): not an error's own text from an older machine. */
internal fun reasonInWords(reason: String): Boolean = reason.any { Character.UnicodeScript.of(it.code) == Character.UnicodeScript.HAN }

@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
/**
 * A bot's direct conversations as shown here: one deleted here gone, one archived or brought back here so at once
 * (工单 #202). Its counts (the header's, 全部对话's) are of the open ones alone (工单 #221): the archived say theirs.
 */
internal fun shownRooms(rooms: List<io.aide.android.api.Room>, put: Map<String, String>): List<io.aide.android.api.Room> =
    rooms.filter { put[it.roomId] != "deleted" }.map { r -> put[r.roomId]?.let { r.copy(archived = it == "archived") } ?: r }

private fun LazyListScope.chatItems(model: AppModel, chat: DirectChat, b: Bot, directRooms: List<io.aide.android.api.Room>) {
    item(key = "chat-h") {
        val scope = rememberCoroutineScope()
        Column(Modifier.fillMaxWidth().padding(top = 4.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.weight(1f)) { SectionHeader(t("Conversation", "对话"), count = shownRooms(directRooms, chat.put).count { !it.archived }.takeIf { it > 1 }) }
                if (b.client != null) {
                    Row(
                        Modifier.clip(CircleShape).background(MaterialTheme.colorScheme.primary.copy(alpha = 0.15f))
                            .pressable {
                                if (chat.creating) return@pressable
                                chat.creating = true
                                scope.launch {
                                    val label = "${b.name} · ${directRooms.size + 1}"
                                    val created = model.createRoom(
                                        io.aide.android.api.CreateRoomRequest(
                                            name = label,
                                            members = listOf(io.aide.android.api.CreateRoomMember("c:${b.client.clientId}", "", b.name)),
                                            mode = if (chat.lightChat) LIGHT else MANUAL,
                                            maxRounds = 1,
                                        ),
                                    )
                                    chat.creating = false
                                    if (created != null) {
                                        chat.mutVersion++
                                        chat.room = created
                                        chat.messages = emptyList()
                                        chat.failed = null
                                    }
                                }
                            }.padding(horizontal = 12.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(AideIcons.Plus, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.primary)
                        HSpace(4)
                        Text(t("New conversation", "开启新对话"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
                    }
                }
            }
            // Its conversations (工单 #202): the one shown by its own title and when it last had news, not the agent's
            // name they all share; the others under 全部对话, not chips that grow; the archived apart, deleted from there.
            val now = Instant.now()
            val rooms = shownRooms(directRooms, chat.put)
            val openRooms = rooms.filter { !it.archived }
            val archivedRooms = rooms.filter { it.archived }
            fun title(r: io.aide.android.api.Room) = r.title.ifEmpty { t("New conversation", "新对话") }
            fun label(r: io.aide.android.api.Room) = if (r.updatedAt.isEmpty()) title(r) else "${title(r)} · ${agoText(instant(r.updatedAt), now)}"
            fun pick(r: io.aide.android.api.Room) {
                if (r.roomId == chat.room?.roomId) return
                chat.mutVersion++
                chat.room = r
                chat.lightChat = r.mode == LIGHT
                chat.messages = emptyList()
                chat.state = ComposerState.Idle
            }
            // The one shown gone: the newest of the rest, else a new one (the core makes it).
            suspend fun leave(id: String) {
                if (chat.room?.roomId != id) return
                val next = openRooms.firstOrNull { it.roomId != id }
                if (next != null) pick(next) else b.client?.let { c -> model.openDirectRoomOr(c.clientId) { chat.failed = it }?.let(::pick) }
            }
            // Archived as a session's row is (工单 #165): off the list at once, said with an undo.
            fun archive(r: io.aide.android.api.Room, on: Boolean) {
                chat.note = null
                chat.put = chat.put + (r.roomId to if (on) "archived" else "open")
                scope.launch {
                    val why = model.archiveRoom(r, on)
                    if (why != null) {
                        chat.put = chat.put - r.roomId
                        chat.note = true to why
                    } else if (on) {
                        // Its undo runs where the notice shows, perhaps after this page has gone (工单 #223): in the
                        // notice's own coroutine, never this page's scope, which leaves with the page.
                        model.say(io.aide.android.model.Notice(t("Archived “${title(r)}”", "已归档「${title(r)}」"), t("Undo", "撤销")) {
                            chat.put = chat.put + (r.roomId to "open")
                            model.archiveRoom(r, false)?.let { why ->
                                chat.put = chat.put - r.roomId
                                model.say(why)
                            }
                        })
                        leave(r.roomId)
                    }
                }
            }
            val shown = chat.room?.let { c -> rooms.firstOrNull { it.roomId == c.roomId } ?: c }
            if (shown != null) Text(
                (if (shown.archived) t("Archived: ", "已归档对话：") else t("Talking in: ", "正在聊：")) + label(shown),
                style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            if (rooms.isNotEmpty()) Text(
                if (chat.showAll) t("Hide conversations", "收起对话列表") else t("All conversations · ${openRooms.size}", "全部对话 · ${openRooms.size}"),
                style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary, modifier = Modifier.dimPress { chat.showAll = !chat.showAll }.padding(vertical = 4.dp),
            )
            if (chat.showAll) {
                val list = openRooms + if (chat.showArchived) archivedRooms else emptyList()
                if (list.isNotEmpty()) Column { list.forEachIndexed { i, r ->
                    Box(Modifier.groupRow(i, list.size)) {
                        DirectConvRow(label(r), r.roomId == chat.room?.roomId, r.archived, onPick = { pick(r); chat.showAll = false }, onArchive = { archive(r, !r.archived) },
                            onDelete = if (r.archived) ({ chat.note = null; chat.deleting = r }) else null)
                    }
                } }
                if (archivedRooms.isNotEmpty()) Text(
                    if (chat.showArchived) t("Hide archived", "收起已归档") else t("Archived (${archivedRooms.size})", "已归档（${archivedRooms.size}）"),
                    style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary, modifier = Modifier.dimPress { chat.showArchived = !chat.showArchived }.padding(vertical = 6.dp, horizontal = 16.dp),
                )
                chat.note?.let { (failed, text) ->
                    Text(text, style = MaterialTheme.typography.bodySmall, color = if (failed) Warning else Positive, modifier = Modifier.padding(horizontal = 16.dp, vertical = 2.dp))
                }
            }
            chat.deleting?.let { r ->
                DeleteDirectConvDialog(model, r, title(r), cancel = { chat.deleting = null }) { why ->
                    chat.deleting = null
                    if (why == null) {
                        chat.put = chat.put + (r.roomId to "deleted")
                        chat.note = false to t("Deleted “${title(r)}”", "已删除「${title(r)}」")
                        scope.launch { leave(r.roomId) }
                    } else chat.note = true to t("Couldn’t delete “${title(r)}”: $why", "没删掉「${title(r)}」：$why")
                }
            }
            Segmented(
                listOf(false to t("Task", "派活"), true to t("Light chat", "轻聊")),
                chat.lightChat,
                Modifier.fillMaxWidth(),
            ) { light ->
                val was = chat.lightChat
                chat.lightChat = light
                val r = chat.room
                if (r != null) {
                    scope.launch {
                        // Not switched (its error is reported): the mode shown goes back to what the room has.
                        val updated = model.updateRoom(r.hostMachineId, io.aide.android.api.RoomPatch(r.roomId, mode = if (light) LIGHT else MANUAL))
                        if (updated != null) {
                            chat.room = updated
                        } else {
                            chat.lightChat = was
                        }
                    }
                }
            }
        }
    }
    chat.failed?.let { why -> item(key = "chat-failed") { Text(why, style = MaterialTheme.typography.bodySmall, color = Warning, modifier = Modifier.padding(horizontal = 16.dp)) } }
    if (chat.failed == null && chat.room != null && chat.messages.isEmpty()) item(key = "chat-none") {
        Text(
            if (chat.lightChat) t("Light chat with ${b.name}: quick reply without heavy task context.", "和 ${b.name} 轻聊：快速回复，不拖带长上下文。")
            else t("Write to ${b.name}: it answers here.", "给 ${b.name} 写点什么：它的回信会出现在这里。"),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(vertical = 8.dp, horizontal = 4.dp),
        )
    }
    // A time line before the first message and after a pause (工单 #132 P28): the room's, the session page's.
    val lines = io.aide.android.model.timeLines(chat.messages, Instant.now())
    chat.messages.forEach { m ->
        lines[m.messageId]?.let { line -> item(key = "tl-${m.messageId}", contentType = "time-line") { TimeLineRow(line) } }
        item(key = "m-${m.messageId}", contentType = "chat") {
            val mine = m.from == "owner"
            val now = Instant.now()
            val whenText = m.at.takeIf { it.isNotEmpty() }?.let { agoText(instant(it), now) }
            val scope = rememberCoroutineScope()
            Column(Modifier.fillMaxWidth().padding(vertical = 6.dp), horizontalAlignment = if (mine) Alignment.End else Alignment.Start, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                val meta = if (mine) {
                    listOfNotNull(
                        if (m.lightChat) t("Light chat", "轻聊") else null,
                        whenText,
                    ).joinToString(" · ")
                } else {
                    listOfNotNull(
                        m.fromName.ifEmpty { b.name },
                        if (m.lightChat) t("Light", "轻聊") else null,
                        whenText,
                    ).joinToString(" · ")
                }
                if (meta.isNotEmpty()) {
                    Text(meta, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                if (mine) {
                    OwnBubble(m.text, io.aide.android.model.reachedNobody(m))
                } else {
                    MarkdownText(m.text, Modifier.fillMaxWidth().padding(vertical = 2.dp))
                }
                // A message that reached nobody, sent again in its place or taken back (工单 #233; #139 P02 posted a copy beside it).
                if (mine) OwnDeliveries(m, false, { b.name }, { scope.launch { resendChat(model, chat, m) } }, { scope.launch { deleteChatMessage(model, chat, m) } })
            }
        }
    }
}

/** One of a personal agent's conversations in its list (工单 #202): its title and when, archive or bring back, delete when archived. */
@Composable
private fun DirectConvRow(label: String, current: Boolean, archived: Boolean, onPick: () -> Unit, onArchive: () -> Unit, onDelete: (() -> Unit)?) {
    var menuOpen by remember(label, archived) { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth().background(if (current) aide.fill else Color.Transparent).rowPress(onPick).padding(start = 16.dp, end = 4.dp, top = 10.dp, bottom = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(label, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
        if (current) { HSpace(6); StatusPill(t("Current", "当前"), Tone.Live) }
        Box {
            BarButton({ menuOpen = true }) {
                Icon(AideIcons.More, t("More actions", "更多操作"), tint = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            IosMenu(
                menuOpen,
                { menuOpen = false },
                listOfNotNull(
                    MenuEntry(if (archived) t("Unarchive", "取消归档") else t("Archive", "归档")) { menuOpen = false; onArchive() },
                    onDelete?.let { del -> MenuEntry(t("Delete", "删除"), destructive = true) { menuOpen = false; del() } },
                ),
            )
        }
    }
}

/** Deleting an archived conversation with a personal agent (工单 #202, as 工单 #199 a session), asked first: for good. */
@Composable
private fun DeleteDirectConvDialog(model: AppModel, r: io.aide.android.api.Room, title: String, cancel: () -> Unit, done: (String?) -> Unit) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    IosAlert(
        onDismissRequest = { if (!busy) cancel() },
        title = t("Delete the conversation “$title”?", "删除对话「$title」？"),
        message = t(
            "The conversation and every message in it will be permanently deleted from the machine that keeps it. This can’t be undone.",
            "这条对话和里面的全部消息会从保存它的机器上永久删除，无法恢复。",
        ),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !busy, onClick = cancel),
            AlertAction(if (busy) t("Deleting…", "正在删…") else t("Delete", "删除"), AlertRole.Destructive, enabled = !busy) {
                busy = true
                scope.launch {
                    val why = model.deleteRoom(r.hostMachineId, r.roomId, emptyList())
                    busy = false
                    done(why)
                }
            },
        ),
    )
}

/**
 * Sends the owner's message again to a personal agent in its place (工单 #233): the same message comes back, at the end,
 * delivered or failed anew in words, never a copy beside one failed for good; why it can't be asked is said by the
 * composer (重发 again retries).
 */
private suspend fun resendChat(model: AppModel, chat: DirectChat, m: io.aide.android.api.RoomMessage) {
    val r = chat.room ?: return
    if (chat.state is ComposerState.Sending) return
    chat.state = ComposerState.Sending
    model.resendRoomMessageOr(r, m) { why -> chat.state = ComposerState.Failed(why) }?.let { again ->
        chat.mutVersion++
        chat.put = chat.put - r.roomId // written in, it is back (the host unarchives it, 工单 #202)
        if (chat.room?.roomId == r.roomId) {
            chat.messages = chat.messages.filter { it.messageId != again.messageId } + again
        }
        chat.state = ComposerState.Idle
    }
}

/** Takes back the owner's message that reached nobody (工单 #233); why it can't is said by the composer. */
private suspend fun deleteChatMessage(model: AppModel, chat: DirectChat, m: io.aide.android.api.RoomMessage) {
    val r = chat.room ?: return
    val why = model.deleteRoomMessage(r, m.messageId)
    if (why == null) {
        chat.mutVersion++
        if (chat.room?.roomId == r.roomId) {
            chat.messages = chat.messages.filter { it.messageId != m.messageId }
        }
    } else chat.state = ComposerState.Failed(why)
}

@Composable
private fun ChatCompose(model: AppModel, chat: DirectChat, b: Bot, sent: () -> Unit = {}) {
    val scope = rememberCoroutineScope()
    var text by rememberSaveable { mutableStateOf("") }
    val sendKey = rememberSendKey()
    fun send() {
        val r = chat.room ?: return
        chat.state = ComposerState.Sending
        // What goes: written on meanwhile, the words stay once it went (工单 #297 #43).
        val went = text
        scope.launch {
            model.postRoomMessageOr(r, went.trim(), sendKey.of(went.trim()), failed = { chat.state = ComposerState.Failed(it) { send() } }, lightChat = chat.lightChat)?.let { m ->
                chat.mutVersion++
                chat.put = chat.put - r.roomId
                if (chat.room?.roomId == r.roomId) {
                    sent()
                    chat.messages = chat.messages.filter { it.messageId != m.messageId } + m
                }
                text = afterSend(text, went)
                sendKey.taken()
                chat.state = ComposerState.Idle
            }
        }
    }
    // A message can't go to it now (its inbox not set up, 工单 #161): said over the box before one is written, as on the
    // desktop, not found out by sending.
    val cant = b.state.usable == Usable.NO
    Composer(
        text, { text = it }, { send() },
        if (chat.lightChat) t("Quick chat with ${b.name}…", "和 ${b.name} 轻聊一句…") else t("Message ${b.name}", "给 ${b.name} 发消息"),
        chat.state,
        enabled = chat.room != null && !cant,
        why = if (cant) ComposerWhy(b.state.line, warn = true) else if (chat.lightChat) ComposerWhy(t("Light chat: quick reply with minimal context", "轻聊模式：快速交流，不拖带长上下文")) else null,
    )
}

/**
 * The roster, worked out again only when the world or the contacts change, or the minute turns: its "ago" words and its
 * stale checks count minutes, so a recomposition for anything else (a key pressed, a scroll) reuses it.
 */
@Composable
internal fun rememberRoster(world: io.aide.android.model.World, personas: List<Persona>?): io.aide.android.model.Roster {
    var minute by remember { androidx.compose.runtime.mutableLongStateOf(System.currentTimeMillis() / 60_000) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(60_000 - System.currentTimeMillis() % 60_000)
            minute = System.currentTimeMillis() / 60_000
        }
    }
    return remember(world.machines, world.clients, world.sessions, personas, minute) {
        roster(world.machines, world.clients, world.sessions.values, Instant.now(), personas.orEmpty())
    }
}
