package io.aide.android.ui

import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.foundation.border

import androidx.compose.ui.graphics.graphicsLayer

import androidx.compose.animation.core.animateFloat

import androidx.compose.ui.unit.sp
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.animation.core.tween
import io.aide.android.model.onMachine
import io.aide.android.model.Buckets
import io.aide.android.model.isArchivable
import io.aide.android.model.isDue
import io.aide.android.model.isPutOff
import io.aide.android.model.laterBack
import io.aide.android.model.laterDue
import io.aide.android.model.finished
import io.aide.android.model.readable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.layout.offset
import androidx.compose.runtime.CompositionLocalProvider
import io.aide.android.model.manyMachines
import io.aide.android.model.backgroundChip
import io.aide.android.model.backgroundWaiting
import io.aide.android.model.unfinishedChip
import io.aide.android.model.unfinishedShown
import androidx.compose.material3.Icon
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.Answer
import io.aide.android.api.Machine
import io.aide.android.api.Question
import io.aide.android.api.QuestionItem
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.AppModel
import io.aide.android.model.SessionLink
import io.aide.android.model.World
import io.aide.android.model.agentTitle
import io.aide.android.model.bridgeSilentText
import io.aide.android.model.displayTitle
import io.aide.android.model.isLive
import io.aide.android.model.needsYou
import io.aide.android.model.quietText
import io.aide.android.model.stateLine
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.ui.text.style.TextAlign
import java.time.Instant

/** Every machine's sessions: those that need you, those at work, the rest. */
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun SessionsTab(model: AppModel, openBot: (String) -> Unit = {}, open: (String) -> Unit) {
    val world by model.world.collectAsState()
    val link by model.link.collectAsState()
    val personas by model.personas.collectAsState()
    // Several machines: the list of one, or all (the owner's rule, 2026-11-21); the buckets stay as they are.
    var picked by rememberSaveable { mutableStateOf<String?>(null) }
    val ids = world.machines.map { it.machineId }
    val all = world.buckets
    val on = { l: List<Session> -> onMachine(l, { it.machineId }, picked, ids) }
    // One that failed is under 未完成, or, once another session took it over, under 最近.
    val b = Buckets(on(world.asking), on(all.unseen), on(all.inProgress), on((all.recent.filterNot(::isPutOff) + (all.needsYou - world.asking.toSet())).sortedByDescending { io.aide.android.model.instant(it.updatedAt) }))
    // Pinned ones (工单 #295) first, in a section of their own above the others, which show the rest; the tiles count all.
    // 未完成 (工单 #306), from what is last known: those are said there, not under 需要你处理 or 最近 again.
    val unfinished = onMachine(world.interruptions, { it.session.machineId }, picked, ids)
    // 稍后再看: under no heading above until due, but for one at work, which is under 进行中 too, as on the desktop.
    val putOff = on(world.putOff)
    var showPutOff by rememberSaveable { mutableStateOf(false) }
    // DSH's plugin not coming up on a machine (工单 #307, 所有者 2026-12-22): first under 需要你处理, and counted with it.
    val bridges = onMachine(world.silentBridges, { it.machineId }, picked, ids)
    val needs = b.needsYou.size + bridges.size
    val acts by model.interruptionActs.collectAsState()
    var showAllUnfinished by rememberSaveable { mutableStateOf(false) }
    val broken = unfinished.mapTo(HashSet()) { it.session.sessionId }
    val pinned = (b.needsYou + b.unseen + b.inProgress + b.recent).filter { it.pinned }.sortedByDescending { io.aide.android.model.instant(it.updatedAt) }
    val rest = Buckets(b.needsYou.filterNot { it.pinned }, b.unseen.filterNot { it.pinned }, b.inProgress.filterNot { it.pinned }, b.recent.filterNot { it.pinned || it.sessionId in broken })
    // The archive (工单 #242: where 归档全部已完成 puts them), at the list's end on request.
    val archived = on(world.sessions.values.filter { it.status == SessionStatus.ARCHIVED }).sortedByDescending { io.aide.android.model.instant(it.updatedAt) }
    var showArchived by rememberSaveable { mutableStateOf(false) }
    var deleting by remember { mutableStateOf<Session?>(null) }
    deleting?.let { DeleteFromList(model, it) { deleting = null } }
    // 最近 is a short preview on Home (工单 #272): its first RECENT_PREVIEW, the rest one tap away, on every machine filter.
    var showAllRecent by rememberSaveable { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()
    Column(Modifier.fillMaxSize()) {
        // Fluent Home tab (工单 #106): overview, needs you, and live task feed on the default opening screen. Its
        // counts are the Overview's tiles, said there once (工单 #193): no summary under the title repeats them.
        PageTitle(t("Home", "首页"), collapsed = list.collapsed())
        SyncLine(model)
        MachineFilter(world, picked) { picked = it }
        // Pulled down: read again now (the Watch keeps the list current otherwise).
        var refreshing by remember { mutableStateOf(false) }
        val pull = rememberPullToRefreshState()
        PullToRefreshBox(isRefreshing = refreshing, onRefresh = { scope.launch { refreshing = true; model.refresh(); refreshing = false } }, modifier = Modifier.fillMaxSize(), state = pull, indicator = {
            val shown by remember { derivedStateOf { refreshing || pull.distanceFraction > 0f } }
            if (shown) ActivityIndicator(Modifier.align(Alignment.TopCenter).graphicsLayer { translationY = pull.distanceFraction.coerceAtMost(1f) * 56.dp.toPx() - 8.dp.toPx(); alpha = if (refreshing) 1f else pull.distanceFraction.coerceAtMost(1f) }, size = 24.dp)
        }) {
        CompositionLocalProvider(LocalScrolling provides list.isScrollInProgress) {
        val pinnedStart = 1
        val needsStart = pinnedStart + (if (pinned.isEmpty()) 0 else 1 + pinned.size)
        val needsRows = bridges.size + rest.needsYou.size
        val unfinishedStart = needsStart + (if (needsRows == 0) 0 else 1 + needsRows)
        val unseenStart = unfinishedStart + unfinishedItems(unfinished.size, showAllUnfinished) + putOffItems(putOff.size, showPutOff)
        val inProgStart = unseenStart + (if (rest.unseen.isEmpty()) 0 else 1 + rest.unseen.size)
        // A tile whose sessions are all pinned goes to the pinned section.
        val to = { shown: List<Session>, start: Int -> if (shown.isEmpty()) pinnedStart else start }
        val quick: (Session, QuestionItem, String) -> Job = { s, item, label ->
            scope.launch { model.answer(s, listOf(Answer(item.id, listOf(label), "")), decline = false) }
        }
        LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 96.dp)) {
            item(key = "overview") { Column(Modifier.easeSize()) {
                if (picked == null) HomeLinkCard(rememberRoster(world, personas), world.sessions.values, Modifier.padding(top = 6.dp).riseIn("link", 0), connected = link == io.aide.android.connection.Link.Connected)
                SectionHeader(t("Overview", "概览"))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    StatTile(
                        t("Need you", "需要你处理"), "$needs", Modifier.weight(1f).riseIn("tile-needs", 1),
                        tone = if (needs == 0) Tone.Quiet else Tone.Warn, icon = AideIcons.Question,
                        onClick = if (needs > 0) ({ scope.launch { list.animateScrollToItem(if (needsRows > 0) needsStart else if (unfinished.isNotEmpty()) unfinishedStart else pinnedStart) } }) else null,
                    )
                    StatTile(
                        t("At work", "进行中"), "${b.inProgress.size}", Modifier.weight(1f).riseIn("tile-work", 2),
                        tone = if (b.inProgress.isEmpty()) Tone.Quiet else Tone.Live, icon = AideIcons.Bolt, live = b.inProgress.isNotEmpty(),
                        onClick = if (b.inProgress.isNotEmpty()) ({ scope.launch { list.animateScrollToItem(to(rest.inProgress, inProgStart)) } }) else null,
                    )
                    StatTile(
                        t("New results", "新结果"), "${b.unseen.size}", Modifier.weight(1f).riseIn("tile-new", 3),
                        tone = if (b.unseen.isEmpty()) Tone.Quiet else Tone.Good, icon = AideIcons.CheckCircle,
                        onClick = if (b.unseen.isNotEmpty()) ({ scope.launch { list.animateScrollToItem(to(rest.unseen, unseenStart)) } }) else null,
                    )
                }
                SilentBurnAlerts(model, machineFilter = picked, openSession = open)
                if (picked == null) DoorbellAlerts(model)
                BulkBar(model, b.unseen + b.recent)
            } }
            section(t("Pinned", "已置顶"), pinned, world, open, Tone.Quiet, model::archiveFromList, quick, pin = model::togglePinned, later = model::setLater)
            section(t("Needs You", "需要你处理"), rest.needsYou, world, open, Tone.Warn, model::archiveFromList, quick, pin = model::togglePinned, later = model::setLater, total = needsRows, bridges = bridges, openBot = openBot)
            unfinishedSection(unfinished, world, acts, model, showAllUnfinished, { showAllUnfinished = it }, open)
            putOffSection(putOff, world, model, showPutOff, { showPutOff = !showPutOff }, open)
            section(t("New Results", "有新结果未看"), rest.unseen, world, open, Tone.Live, model::archiveFromList, pin = model::togglePinned, later = model::setLater)
            section(t("In Progress", "进行中"), rest.inProgress, world, open, Tone.Live, model::archiveFromList, pin = model::togglePinned, later = model::setLater)
            section(t("Recent", "最近"), if (showAllRecent) rest.recent else rest.recent.take(RECENT_PREVIEW), world, open, Tone.Quiet, model::archiveFromList, total = rest.recent.size, pin = model::togglePinned, later = model::setLater)
            if (rest.recent.size > RECENT_PREVIEW) {
                item(key = "recent-toggle") {
                    Text(
                        if (showAllRecent) t("Show fewer", "收起") else t("Show all ${rest.recent.size}", "查看全部 ${rest.recent.size} 个"),
                        style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.itemMotion(this).dimPress { showAllRecent = !showAllRecent }.padding(vertical = 10.dp, horizontal = 16.dp),
                    )
                }
            }
            if (archived.isNotEmpty()) {
                item(key = "archived-toggle") {
                    Text(
                        if (showArchived) t("Hide archived", "收起已归档") else t("Archived (${archived.size})", "已归档（${archived.size}）"),
                        style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.itemMotion(this).dimPress { showArchived = !showArchived }.padding(vertical = 10.dp, horizontal = 16.dp),
                    )
                }
                if (showArchived) section(t("Archived", "已归档"), archived, world, open, Tone.Quiet, model::unarchiveFromList, delete = { deleting = it })
            }
            // A year of tokens by coding agent or by machine, last as on the desktop's overview (工单 #142).
            item(key = "usage") { Box(Modifier.itemMotion(this)) { UsageCard(model, openSession = open, showSilentBurns = false) } }
            val shownEmpty = b.needsYou.isEmpty() && b.unseen.isEmpty() && b.inProgress.isEmpty() && b.recent.isEmpty() && putOff.isEmpty()
            if (shownEmpty && world.watched) {
                item(key = "empty") {
                    Text(
                        if (picked != null && world.sessions.isNotEmpty()) t("No active sessions on this machine.", "这台机器还没有进行中或最近的会话。")
                        else t("No sessions yet.", "还没有会话。"),
                        Modifier.itemMotion(this).padding(16.dp),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            if (world.next != null) {
                item(key = "older") {
                    PlainButton(onClick = { scope.launch { model.loadOlder() } }, modifier = Modifier.itemMotion(this).padding(8.dp)) { Text(t("Load older sessions", "加载更早的会话")) }
                }
            }
        }
        }
        }
    }
}

/** The sessions waiting for you: open one to answer it there, or tap an inline choice when a single tap suffices. */
@Composable
fun NeedsYouTab(model: AppModel, open: (String) -> Unit) {
    val world by model.world.collectAsState()
    val doorbells by model.doorbells.collectAsState()
    var picked by rememberSaveable { mutableStateOf<String?>(null) }
    val ids = world.machines.map { it.machineId }
    val sessions = onMachine(world.buckets.needsYou, { it.machineId }, picked, ids)
    val list = rememberLazyListState()
    val scope = rememberCoroutineScope()
    val quick: (Session, QuestionItem, String) -> Job = { s, item, label ->
        scope.launch { model.answer(s, listOf(Answer(item.id, listOf(label), "")), decline = false) }
    }
    Column(Modifier.fillMaxSize()) {
        PageTitle(t("Needs you", "需要你"), if (sessions.isEmpty()) null else t("${sessions.size} waiting for an answer", "${sessions.size} 个在等你回答"), collapsed = list.collapsed())
        SyncLine(model)
        MachineFilter(world, picked) { picked = it }
        CompositionLocalProvider(LocalScrolling provides list.isScrollInProgress) {
        LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 24.dp)) {
            // Doorbells first (工单 #228, #229): one to approve, one that doesn't get through.
            if (doorbells.count > 0 && picked == null) item(key = "doorbells") { Box(Modifier.itemMotion(this)) { DoorbellAlerts(model) } }
            if (sessions.isEmpty() && (doorbells.count == 0 || picked != null)) {
                item(key = "nothing") { Text(t("Nothing waits for you.", "没有需要你处理的事。"), Modifier.itemMotion(this).padding(top = 16.dp, start = 16.dp), color = MaterialTheme.colorScheme.onSurfaceVariant) }
            } else if (sessions.isNotEmpty()) {
                section(t("Tasks waiting for you", "需要你处理"), sessions, world, open, Tone.Warn, model::archiveFromList, quick, later = model::setLater)
            }
        }
        }
    }
}

/**
 * 全部标为已读 and 归档全部已完成 (工单 #242), under the overview: what finished well is marked read in one tap, its
 * count going to nothing there and then; what finished goes to the archive (at the list's end), said with an undo. A
 * turn at work, a question waiting or a failure is never taken (model/Bulk.kt).
 */
@Composable
internal fun BulkBar(model: AppModel, sessions: List<Session>) {
    val toRead = sessions.filter(::readable)
    val world by model.world.collectAsState()
    val toArchive = sessions.filter { finished(it, world.unfinishedIds) }
    if (toRead.isEmpty() && toArchive.isEmpty()) return
    Row(Modifier.fillMaxWidth().padding(top = 10.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        TintedButton(onClick = { model.markAllRead(toRead) }, enabled = toRead.isNotEmpty(), modifier = Modifier.weight(1f), contentPadding = PaddingValues(horizontal = 10.dp, vertical = 7.dp)) {
            Text(t("Mark All Read (${toRead.size})", "全部标为已读（${toRead.size}）"), maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        TintedButton(onClick = { model.archiveAllDone(toArchive) }, enabled = toArchive.isNotEmpty(), modifier = Modifier.weight(1f), contentPadding = PaddingValues(horizontal = 10.dp, vertical = 7.dp)) {
            Text(t("Archive All Finished (${toArchive.size})", "归档全部已完成（${toArchive.size}）"), maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** A question of one item, a single non-secret choice with up to 3 compact options, answered in one tap on the list
 *  card. One with more items, optional ones too, is answered on its page, where each shows. */
internal fun quickChoiceItem(q: Question): QuestionItem? {
    val item = q.items.singleOrNull() ?: return null
    return item.takeIf { !it.multiSelect && !it.secret && it.options.size in 1..3 && it.options.all { o -> o.label.length <= 18 } }
}

/** How many of 最近 Home shows before 查看全部 (工单 #272): with the overview above, the section ends on one screen. */
internal const val RECENT_PREVIEW = 5

/** A group of sessions: a heading with its count (total, when only some are shown), then its rows as one card (each row a list item of its own). */
private fun androidx.compose.foundation.lazy.LazyListScope.section(
    title: String,
    sessions: List<Session>,
    world: World,
    open: (String) -> Unit,
    tone: Tone,
    archive: ((Session) -> Unit)? = null,
    quickAnswer: ((Session, QuestionItem, String) -> Job)? = null,
    total: Int = sessions.size,
    pin: ((Session) -> Unit)? = null,
    delete: ((Session) -> Unit)? = null,
    later: ((Session, Instant?) -> Unit)? = null,
    bridges: List<Machine> = emptyList(),
    openBot: (String) -> Unit = {},
) {
    if (sessions.isEmpty() && bridges.isEmpty()) return
    item(key = "h-$title", contentType = "heading") { Box(Modifier.itemMotion(this)) { SectionHeader(title, count = total, tone = tone) } }
    items(bridges, key = { "bridge-${it.machineId}" }, contentType = { "bridge" }) { m ->
        Box(Modifier.itemMotion(this).padding(bottom = 8.dp)) {
            DoorbellCard(
                title = t("DSH’s Aide plugin on ${m.machineName} is not up", "${m.machineName} 上 DSH 的 Aide 插件没上线"),
                detail = bridgeSilentText(m.status?.agents?.firstOrNull { it.name == "deepseek" }?.dshBridge),
                bad = false, action = t("Install it again", "去重新安装"), busy = false, lines = Int.MAX_VALUE,
            ) { openBot("m:${m.machineId}/deepseek") }
        }
    }
    itemsIndexed(sessions, key = { _, s -> s.sessionId }, contentType = { _, _ -> "session" }) { i, s ->
        Column(Modifier.itemMotion(this).groupRow(i, sessions.size, inset = 68.dp)) {
            SessionRow(s, rowWords(s, world), archive?.let { a -> { a(s) } }, quickAnswer?.let { qa -> { item, label -> qa(s, item, label) } }, pin?.let { p -> { p(s) } }, delete?.let { d -> { d(s) } }, later?.let { l -> { at -> l(s, at) } }) { open(s.sessionId) }
        }
    }
}

/**
 * What a session's row says that comes from the rest of the world (who sent it, where, its state's words, its
 * machine), worked out before the row (工单 #288 #14): the row takes only these and redraws only when they change,
 * not on every change anywhere in the world.
 */
@androidx.compose.runtime.Immutable
data class RowWords(val who: String, val status: String, val machine: String?)

fun rowWords(s: Session, world: World): RowWords = RowWords(
    "${world.senderName(s)} → ${agentTitle(s.agent)} · ${world.projectTitle(s.machineId, s.projectId)}",
    statusLine(s, world),
    if (manyMachines(world.machines.size)) world.machineName(s.machineId) else null,
)

@Composable
fun SessionRow(s: Session, world: World, archive: (() -> Unit)? = null, quickAnswer: ((QuestionItem, String) -> Job)? = null, onClick: () -> Unit) =
    SessionRow(s, rowWords(s, world), archive, quickAnswer, onClick = onClick)

@Composable
/** archive: a long press offers it (工单 #165), when given; one that can't be archived now (a turn running) says so. */
@OptIn(ExperimentalLayoutApi::class)
/** quickAnswer: answers the question's one item with an option; its job ends with the answer, the chips taking no tap meanwhile. pin: the long press offers 置顶 / 取消置顶 beside archiving (工单 #295). delete, later, more: RowWithMenu's. */
fun SessionRow(s: Session, words: RowWords, archive: (() -> Unit)? = null, quickAnswer: ((QuestionItem, String) -> Job)? = null, pin: (() -> Unit)? = null, delete: (() -> Unit)? = null, later: ((Instant?) -> Unit)? = null, more: Boolean = false, onClick: () -> Unit) {
    val waits = needsYou(s)
    val quick = if (quickAnswer != null && s.status == SessionStatus.WAITING_INPUT) s.progress?.pendingQuestion?.let(::quickChoiceItem) else null
    var answering by remember(s.progress?.pendingQuestion?.questionId) { mutableStateOf(false) }
    RowWithMenu(s, archive, pin, onClick, delete, later, more) { press ->
        Row(Modifier.fillMaxWidth().then(press).padding(start = 16.dp, end = if (more) 48.dp else 16.dp, top = 11.dp, bottom = 11.dp), verticalAlignment = Alignment.Top) {
            Box {
                AgentFace(s.agent, 40)
                Box(Modifier.align(Alignment.BottomEnd).offset(x = 3.dp, y = 3.dp)) { StatusDot(s) }
            }
            HSpace(12)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(displayTitle(s), style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                    HSpace(8)
                    Text(relativeTime(s.updatedAt), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
                }
                Text(
                    words.who,
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                Row(Modifier.padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                    StatusPill(words.status, sessionTone(s), Modifier.weight(1f, fill = false))
                    BackgroundChip(s, Modifier.padding(start = 8.dp))
                    UnfinishedChip(s, Modifier.padding(start = 8.dp))
                    if (words.machine != null) {
                        HSpace(8)
                        Text(words.machine, style = MaterialTheme.typography.labelSmall, color = aide.faint, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
                if (quick != null && quickAnswer != null) {
                    val prompt = quick.text.ifEmpty { quick.header }
                    if (prompt.isNotEmpty()) {
                        Text(prompt, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 4.dp))
                    }
                    FlowRow(Modifier.padding(top = 6.dp).alpha(if (answering) 0.5f else 1f), horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        quick.options.forEach { o ->
                            Box(
                                // Drawn about 28dp tall; taps land within 48dp of it (工单 #288 #18).
                                Modifier.pressableArea(Modifier.clip(RoundedCornerShape(Radius.Md)).background(aide.card).border(1.dp, aide.controlBorder, RoundedCornerShape(Radius.Md))) {
                                    if (!answering) {
                                        answering = true
                                        quickAnswer(quick, o.label).invokeOnCompletion { answering = false }
                                    }
                                }.padding(horizontal = 11.dp, vertical = 5.dp),
                            ) {
                                Text(o.label, style = IosType.Footnote, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.primary, maxLines = 1)
                            }
                        }
                    }
                }
            }
            if (waits) {
                HSpace(8)
                Box(Modifier.padding(top = 4.dp).width(3.dp).height(32.dp).background(aide.orange, CircleShape))
            }
        }
    }
}

/**
 * A session's row in a list: a tap opens it, a long press offers archive and pin when given, and delete once it is
 * archived (工单 #312); later: 稍后再看 (SessionMenu's); more: a ⋯ at its end opens the same menu. row draws it with that press.
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
internal fun RowWithMenu(s: Session, archive: (() -> Unit)?, pin: (() -> Unit)?, onClick: () -> Unit, delete: (() -> Unit)? = null, later: ((Instant?) -> Unit)? = null, more: Boolean = false, row: @Composable (press: Modifier) -> Unit) {
    var menu by remember { mutableStateOf(false) }
    // A long press is felt, as in a session's own menu (工单 #288).
    val haptic = LocalHapticFeedback.current
    val press = if (archive == null) Modifier.rowPress(onClick)
    else Modifier.combinedClickable(remember { MutableInteractionSource() }, Highlight(aide.pressed), onLongClickLabel = if (s.status == SessionStatus.ARCHIVED) t("Unarchive", "取消归档") else t("Archive", "归档"), onLongClick = { haptic.performHapticFeedback(HapticFeedbackType.LongPress); menu = true }, onClick = onClick)
    Box(Modifier.fillMaxWidth()) {
        if (archive != null) SessionMenu(s, menu, { menu = false }, later, listOfNotNull(
            if (pin != null && s.status != SessionStatus.ARCHIVED) MenuEntry(if (s.pinned) t("Unpin", "取消置顶") else t("Pin", "置顶")) { menu = false; pin() } else null,
            if (s.status == SessionStatus.ARCHIVED) MenuEntry(t("Unarchive", "取消归档")) { menu = false; archive() }
            else MenuEntry(if (isArchivable(s)) t("Archive", "归档") else t("Archive (not while it works or waits for you)", "归档（进行中或等你回答时不能归档）"), enabled = isArchivable(s)) { menu = false; archive() },
            if (delete != null && s.status == SessionStatus.ARCHIVED) MenuEntry(t("Delete", "删除"), destructive = true) { menu = false; delete() } else null,
        ))
        row(press)
        if (more) Box(Modifier.align(Alignment.CenterEnd)) {
            BarButton({ menu = true }) { Icon(AideIcons.More, t("More actions", "更多操作"), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}

/** Between its turns, the work its agent left running in the background, as a chip after its state (工单 #276): 「后台 · 1」. */
@Composable
fun BackgroundChip(s: Session, modifier: Modifier = Modifier) {
    val tasks = backgroundWaiting(s)
    if (tasks.isEmpty()) return
    Row(
        modifier.clip(CircleShape).background(aide.accentSubtle).padding(start = 6.dp, end = 8.dp, top = 2.dp, bottom = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Icon(AideIcons.Clock, null, Modifier.size(12.dp), tint = aide.blueOnSubtle)
        Text(backgroundChip(tasks.size), style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold, color = aide.blueOnSubtle, maxLines = 1)
    }
}

/** Its last turn ended without its work being done (工单 #277), as an orange chip after its state: 「未做完」. */
@Composable
fun UnfinishedChip(s: Session, modifier: Modifier = Modifier) {
    if (unfinishedShown(s).isEmpty()) return
    Row(
        modifier.clip(CircleShape).background(aide.orangeSubtle).padding(start = 6.dp, end = 8.dp, top = 2.dp, bottom = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Icon(AideIcons.Warning, null, Modifier.size(12.dp), tint = aide.orangeText)
        Text(unfinishedChip(), style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold, color = aide.orangeText, maxLines = 1)
    }
}

/** The weight a session's state is said with. */
fun sessionTone(s: Session): Tone = when {
    isDue(s) -> Tone.Warn
    isPutOff(s) && !isLive(s) -> Tone.Quiet
    io.aide.android.push.LiveNotices.failed(s) -> Tone.Bad
    needsYou(s) -> Tone.Warn
    isLive(s) -> Tone.Live
    s.status == SessionStatus.IDLE && s.progress?.lastFailure?.kind == "FAILURE_KIND_INTERRUPTED" -> Tone.Quiet
    s.status == SessionStatus.IDLE -> Tone.Good
    else -> Tone.Quiet
}

/**
 * A session's state as a dot; while it works, a ring grows out of it and fades (the desktop's running ping, 工单 #47):
 * motion only while something runs, none when the system asks for less.
 */
@Composable
fun StatusDot(s: Session) {
    // Put off: a small clock in its state's place, as the desktop's.
    if (isPutOff(s) && !isLive(s)) return Box(Modifier.size(14.dp).background(aide.card, CircleShape), contentAlignment = Alignment.Center) {
        Icon(AideIcons.Clock, null, Modifier.size(12.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    val color = when {
        isDue(s) -> aide.orange
        io.aide.android.push.LiveNotices.failed(s) -> aide.red
        needsYou(s) -> aide.orange
        isLive(s) -> aide.accent
        // Its turn over and nothing waiting: green, on both apps (owner's call, 2026-12-11); an interrupted one stays quiet.
        sessionTone(s) == Tone.Good -> aide.green
        else -> aide.disabled
    }
    val still = reducedMotion()
    // While the list scrolls, the ring stops: nothing moves by itself then (工单 #55 §4).
    val scrolling = LocalScrolling.current
    Box(Modifier.size(12.dp), contentAlignment = Alignment.Center) {
        if (isLive(s) && !still && !scrolling) {
            val ping = androidx.compose.animation.core.rememberInfiniteTransition(label = "live").animateFloat(
                0f, 1f, androidx.compose.animation.core.infiniteRepeatable(androidx.compose.animation.core.tween(Motion.Pulse, easing = Motion.EaseOut)), label = "ping",
            )
            Box(Modifier.size(10.dp).graphicsLayer { scaleX = 1f + ping.value * 1.3f; scaleY = scaleX; alpha = 0.45f * (1f - ping.value) }.background(color, CircleShape))
        }
        Box(Modifier.size(12.dp).background(aide.card, CircleShape).padding(2.dp).easedFill(color, CircleShape))
    }
}

/**
 * A session's state as rows and pages say it, both parts (docs/session-states.md): its status, or, while its
 * machine is not live, what was last known and since when; a running turn quiet past the stall limit says so. One put
 * off says when it comes back, and, due, that it did.
 */
fun statusLine(s: Session, world: World): String {
    if (isDue(s)) return laterDue()
    if (isPutOff(s) && !isLive(s)) return laterBack(s)
    if (s.status != SessionStatus.UNKNOWN && s.status != SessionStatus.RUNNING) return statusText(s)
    val v = world.view(s)
    return when {
        s.status == SessionStatus.UNKNOWN -> stateLine(v)
        v.link == SessionLink.STALLED -> "${statusText(s)} · ${quietText(v)}"
        else -> statusText(s)
    }
}

fun statusText(s: Session): String = when (s.status) {
    SessionStatus.WAITING_INPUT -> t("asks you", "在问你")
    SessionStatus.RUNNING -> s.progress?.currentTool?.takeIf { it.isNotEmpty() }?.let { t("running $it", "正在运行 $it") } ?: t("working", "运行中")
    SessionStatus.PREPARING -> t("preparing", "准备中")
    SessionStatus.QUEUED -> t("queued", "排队中")
    // As the desktop words them (UI 普查): crashed is not interrupted, which is the owner's own stop.
    SessionStatus.CRASHED -> t("crashed", "已崩溃")
    SessionStatus.ARCHIVED -> if (s.workspaceKept) t("archived · worktree kept", "已归档 · 工作区已保留") else t("archived", "已归档")
    SessionStatus.IDLE -> when {
        io.aide.android.push.LiveNotices.failed(s) -> t("failed", "出错")
        s.progress?.lastFailure?.kind == "FAILURE_KIND_INTERRUPTED" -> t("interrupted", "已中断")
        else -> t("done", "完成")
    }
    SessionStatus.UNKNOWN -> t("state unknown", "状态未知")
    else -> ""
}

/** Whether a tab's list has scrolled past its large title: the title then collapses into the bar. */
@Composable
fun LazyListState.collapsed(): Boolean {
    val past by remember(this) { derivedStateOf { firstVisibleItemIndex > 0 || firstVisibleItemScrollOffset > 24 } }
    return past
}

/**
 * A tab's title: the large title over one quiet line of what is on it now; scrolled, the same title smaller, where
 * the large one began (工单 #167). It stays on the page's own background, left-aligned like everything under it, in
 * the large title's weight: no bar of its own, no centred second title, no line under it — the list scrolls under
 * nothing but the page. Every main tab has this one title, so they all change together.
 */
@Composable
fun PageTitle(text: String, summary: String? = null, collapsed: Boolean = false) {
    AnimatedContent(
        collapsed,
        transitionSpec = { (fadeIn(tween(Motion.Medium, easing = Motion.EaseOut)) togetherWith fadeOut(tween(Motion.Short, easing = Motion.EaseOut))) using SizeTransform(clip = false) { _, _ -> Motion.snappy() } },
        label = "title",
    ) { small ->
        if (small) Text(
            text, style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.fillMaxWidth().padding(start = 20.dp, end = 20.dp, top = 10.dp, bottom = 6.dp),
        ) else Column(Modifier.fillMaxWidth().padding(start = 20.dp, end = 20.dp, top = 12.dp, bottom = 6.dp)) {
            Text(text, style = MaterialTheme.typography.headlineLarge)
            summary?.takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}

/**
 * An inset group's header (HIG Lists and tables): Footnote in the secondary label colour above the card, its words in
 * line with the rows' words, its count beside it, and at its [end] what can be done with the group.
 */
@Composable
fun SectionHeader(text: String, color: Color = MaterialTheme.colorScheme.onSurfaceVariant, count: Int? = null, tone: Tone = Tone.Quiet, end: (@Composable () -> Unit)? = null) {
    Row(Modifier.fillMaxWidth().padding(start = 18.dp, end = 16.dp, top = 22.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(text, style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold, letterSpacing = 0.2.sp), color = color)
        count?.let {
            HSpace(6)
            CountBadge(it, tone)
        }
        end?.let {
            Spacer(Modifier.weight(1f))
            it()
        }
    }
}

@Composable
fun Labeled(label: String, value: String) {
    Row(Modifier.fillMaxWidth().padding(vertical = 2.dp), horizontalArrangement = Arrangement.SpaceBetween) {
        Text(label, style = MaterialTheme.typography.bodyMedium)
        Spacer(Modifier.width(12.dp))
        Text(value, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.End)
    }
}
