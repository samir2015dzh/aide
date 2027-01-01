package io.aide.android.ui

import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.foundation.interaction.MutableInteractionSource
import io.aide.android.model.agoText
import io.aide.android.model.stepSummary
import io.aide.android.model.unnamed
import io.aide.android.model.backgroundStoppedLine
import io.aide.android.model.compactedNote
import io.aide.android.model.dshRunsNote
import io.aide.android.model.backgroundStoppedTitle
import io.aide.android.model.backgroundTip
import io.aide.android.model.backgroundTipNote
import io.aide.android.model.backgroundWaiting
import io.aide.android.model.instantOrNull
import io.aide.android.model.wokenTitle
import io.aide.android.model.receiptRedirected
import io.aide.android.model.receiptStateTitle
import io.aide.android.model.receiptTitle
import io.aide.android.model.receiptTurnLine
import io.aide.android.model.receiptWorst
import io.aide.android.model.unfinishedLine
import io.aide.android.model.unfinishedNote
import io.aide.android.model.unfinishedShown
import io.aide.android.model.unfinishedTitle
import io.aide.android.api.ReceiptDelivery
import io.aide.android.api.ReceiptRecipient
import io.aide.android.api.UnfinishedReason
import io.aide.android.model.World
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.size
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import io.aide.android.api.AttachmentInfo
import io.aide.android.model.humanError
import io.aide.android.model.AttachKind
import io.aide.android.model.PendingFile
import io.aide.android.model.replyPictures
import io.aide.android.model.Deliverable
import io.aide.android.model.TurnText
import io.aide.android.model.deliverableFile
import io.aide.android.model.replyDeliverables
import io.aide.android.model.tookText
import io.aide.android.model.turnCopyText
import io.aide.android.model.turnTexts
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.LiveRegionMode
import io.aide.android.model.DSH_AGENT
import io.aide.android.model.modeLabel
import io.aide.android.model.attachKind
import io.aide.android.model.kindWord
import io.aide.android.model.sizeText
import io.aide.android.model.OutboxCodec
import io.aide.android.model.OutboxMessage
import io.aide.android.model.OutboxStatus
import io.aide.android.model.SendWay
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.IntOffset
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.offset
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.runtime.saveable.mapSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.snapshots.SnapshotStateMap
import io.aide.android.api.AntigravitySessionStats
import io.aide.android.api.ApiError
import io.aide.android.api.Question
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.title
import io.aide.android.model.AppModel
import io.aide.android.model.ChecklistState
import io.aide.android.model.ConvParams
import io.aide.android.model.FeedTelemetry
import io.aide.android.model.Item
import io.aide.android.model.SessionFeed
import io.aide.android.model.StageChecklist
import io.aide.android.model.agentTitle
import io.aide.android.model.autoAllowLabel
import io.aide.android.model.autoAllowOptions
import io.aide.android.model.autoAllowTraceLabel
import io.aide.android.model.buildAnswers
import io.aide.android.model.choose
import io.aide.android.model.codingBotState
import io.aide.android.model.displayTitle
import io.aide.android.model.effortFor
import io.aide.android.model.effortLabel
import io.aide.android.model.extractStageChecklist
import io.aide.android.model.ResumeLine
import io.aide.android.model.RollbackAsk
import io.aide.android.model.canRollBack
import io.aide.android.model.rollbackAsks
import io.aide.android.model.autoResumeLine
import io.aide.android.model.resumeSettings
import io.aide.android.model.estimateHint
import io.aide.android.model.failureAdvice
import io.aide.android.model.resetLine
import io.aide.android.model.failureHeadline
import io.aide.android.model.isDSHPreset
import io.aide.android.model.isLive
import io.aide.android.model.listedModel
import io.aide.android.model.lostSpanText
import io.aide.android.model.modeChoice
import io.aide.android.model.modelEfforts
import io.aide.android.model.modelTitle
import io.aide.android.model.nextAsking
import io.aide.android.model.normalizeAutoAllow
import io.aide.android.model.openedNews
import io.aide.android.model.sessionsByProject
import io.aide.android.model.tokensText
import io.aide.android.model.toldApart
import io.aide.android.model.usesPermissionPresets
import io.aide.android.model.withCatalogModels
import io.aide.android.model.withQuote
import java.time.Instant
import java.util.Locale
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
private fun FeedEmptyNote(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        modifier.padding(horizontal = 32.dp).semantics { liveRegion = LiveRegionMode.Polite },
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        style = MaterialTheme.typography.bodyMedium,
        textAlign = androidx.compose.ui.text.style.TextAlign.Center,
    )
}

/**
 * A session's whole conversation, live, with the agent's question to answer and a way to interrupt it; the owner's
 * own goes on from the box at its foot (工单 #91/#92). One tap away, the sessions to switch to, by project; its
 * settings in a sheet of their own (工单 #90).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SessionPage(
    model: AppModel,
    id: String,
    back: () -> Unit,
    open: (String) -> Unit = {},
    initialTurn: Int = 0,
    initialSeq: Long = 0,
    /** The session answered just before: this one, the next asking, came by itself in its place. */
    after: String = "",
    /** Goes on by itself to the next session asking, once this one's question is answered. */
    goOn: ((String) -> Unit)? = null,
    /** Its failure card's 「去设置开启」: the auto-resume switch of its machine's agent (工单 #293 跟进). */
    openResumeSetting: (machineId: String, agent: String) -> Unit = { _, _ -> },
) {
    val world by model.world.collectAsState()
    val s = world.sessions[id]?.let(world::shown)
    val names = remember(world.clients) { world.clients.associate { it.clientId to it.label } }
    val scope = rememberCoroutineScope()
    val feed = remember(id) { SessionFeed(model, id) }
    DisposableEffect(feed) {
        val job = feed.start(scope)
        onDispose { job.cancel() }
    }
    val items by feed.items.collectAsState()
    // What is worked out from the stored items is redone when they change, not for each piece of a draft (工单 #288).
    val stored by feed.stored.collectAsState()
    val feedTel by feed.telemetry.collectAsState()
    val loading by feed.loading.collectAsState()
    val feedError by feed.error.collectAsState()
    // A long conversation shows from its last part; what is before comes in as the owner scrolls up (工单 #308).
    val from by feed.from.collectAsState()
    val earlier by feed.earlier.collectAsState()
    // It opened on its last part: what stands over the list then stays as it is while the earlier parts come in.
    var openedPartly by remember(id) { mutableStateOf(false) }
    if (from > 0) openedPartly = true
    val list = rememberLazyListState()
    // Come by itself, its question takes no tap meant for the one before.
    var settled by remember { mutableStateOf(after.isEmpty()) }
    LaunchedEffect(Unit) { if (!settled) { delay(SETTLE_MS); settled = true } }
    // Scrolled down, the bar folds to its NavBar row; scrolled up, or at the top, it is whole again (工单 #295 条目 4).
    val foldAfter = with(LocalDensity.current) { 24.dp.toPx() }
    val bar = remember(id) { TopBarCollapse(foldAfter) }
    LaunchedEffect(bar, list) { snapshotFlow { list.canScrollBackward }.collect { if (!it) bar.expand() } }
    var switching by remember { mutableStateOf(false) }
    var settings by remember { mutableStateOf(false) }
    var continuing by remember { mutableStateOf(false) }
    var rollback by remember(id) { mutableStateOf<RollbackAsk?>(null) }
    // The changes, open at a turn's (0: all of them).
    var showChanges by remember { mutableStateOf<Int?>(null) }
    var showForward by remember { mutableStateOf(false) }
    var showStats by remember { mutableStateOf(false) }
    var statsData by remember(id) { mutableStateOf<AntigravitySessionStats?>(null) }
    var statsLoading by remember(id) { mutableStateOf(false) }
    var statsError by remember(id) { mutableStateOf<String?>(null) }
    var jumped by remember(id, initialTurn, initialSeq) { mutableStateOf(false) }

    fun loadStats(sid: String) {
        showStats = true
        statsLoading = true
        statsError = null
        scope.launch {
            try {
                statsData = model.api?.getSessionStats(sid)
            } catch (e: ApiError) {
                statsError = humanError(e)
            } finally {
                statsLoading = false
            }
        }
    }

    // In front of the owner: what is new here is seen, on every device.
    val news = s?.let(::openedNews).orEmpty()
    val front by model.foreground.collectAsState()
    LaunchedEffect(id, news, front) {
        if (front && news.isNotEmpty()) world.sessions[id]?.let { model.markSeen(it) }
    }
    // The end followed while the owner is there, and only then (工单 #241); opened at a search hit, it stays there.
    val jumping = initialTurn > 0 || initialSeq > 0
    val follow = rememberFollowEnd(list, remember(items) { messageKeys(items) }, startAtEnd = !jumping)
    var fellBack by remember(id, initialTurn, initialSeq) { mutableStateOf(false) }
    LaunchedEffect(items.size, initialTurn, initialSeq, from, earlier) {
        if (jumped || !jumping || items.isEmpty()) return@LaunchedEffect
        // It may be in what is not read yet: read back to it first (a turn is counted from the conversation's start).
        val at = if (initialSeq > 0) initialSeq else 1L
        val idx = if (from > at) -1 else findJumpIndex(items, initialTurn, initialSeq)
        if (from > at && earlier == SessionFeed.Earlier.Idle) feed.reach(at)
        if (idx >= 0) {
            jumped = true
            follow.hold()
            list.scrollToItem(idx)
        } else if (!fellBack) {
            // Not (yet) there: to the end meanwhile, as a page opened plainly.
            fellBack = true
            follow.toEnd()
        }
    }
    KeepPlaceAsEarlierCome(list, items)
    // Near the top, whoever scrolled there: a screen and more before it is reached. Not on the way to the end as the page opens.
    LaunchedEffect(feed, list) {
        snapshotFlow { from > 0 && earlier == SessionFeed.Earlier.Idle && list.layoutInfo.totalItemsCount > 0 && list.firstVisibleItemIndex < 15 && !(follow.following && list.canScrollForward) }
            .collect { if (it) feed.loadEarlier() }
    }
    val newFrom = rememberNewSince(model, feed, s, stored, earlier, front, follow, jumping)
    // A session the owner started takes the owner's messages, here, as on the desktop.
    val writes = s != null && s.progress?.pendingQuestion == null && s.createdBy == "owner" && s.status != SessionStatus.ARCHIVED
    // Words of a reply on their way into the message box.
    var quote by remember(id) { mutableStateOf<String?>(null) }
    val find = rememberFind(
        id, feed, stored, from, earlier,
        row = { if (follow.following) null else list.firstVisibleItemIndex },
        go = { hit ->
            follow.hold()
            val at = items.indexOfFirst { it.key == hit.key }
            if (at >= 0 && list.layoutInfo.visibleItemsInfo.none { it.index == at }) list.scrollToItem(at)
            // Laid out, a folded message opened for it too: with all of it in view there is no end to go back to.
            withFrameNanos {}
            if (!list.canScrollForward && !list.canScrollBackward) follow.toEnd()
        },
    )
    val checklist = remember(items) { extractStageChecklist(if (openedPartly) items.drop(items.indexOfLast { it is Item.User }.coerceAtLeast(0)) else items) }
    // Each finished turn's words, by its reply's last (工单 #248): what it copies, and what its reply handed over. One
    // whose start is not read yet gives its last message alone, not as the whole of it.
    val turns = remember(stored, s?.status, from) {
        val all = turnTexts(stored, s != null && isLive(s))
        val cut = feed.cutTurn
        if (cut.isEmpty()) all else all.mapValues { (key, words) -> stored.firstOrNull { it.key == key }.let { if (it is Item.Agent && it.turnId == cut) TurnText("", it.text) else words } }
    }
    val userTurnOrdinal = remember(stored, from) {
        var n = 0
        stored.mapNotNull { it as? Item.User }.associate { u ->
            n++
            u.key to (if (u.turn > 0) u.turn else if (from > 0) 0 else n)
        }
    }

    Scaffold(
        snackbarHost = { PageFeedback(model) },
        topBar = {
            Column {
                NavBar(
                    back,
                    actions = {
                        if (s != null) {
                            NextPendingButton(world, s.sessionId, open)
                            BarButton(onClick = { switching = true }) { Icon(AideIcons.List, t("Sessions", "会话列表")) }
                            BarButton(onClick = { settings = true }) { Icon(AideIcons.Settings, t("Session settings", "会话设置")) }
                            SessionMoreMenu(s, { model.setLater(s, it) }, onFind = { find.open = true }, onContinue = if (continuable(world, s)) ({ continuing = true }) else null)
                        }
                    },
                    lead = s?.let { x -> { SessionLead(x.agent) { StatusDot(x) } } },
                ) {
                    if (s == null) Text(id.take(12), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    else SessionTitle(
                        displayTitle(s),
                        // Both parts of its state, and when its machine was last out of touch (docs/session-states.md);
                        // then what runs it. The project is said once, in the strip under the bar (工单 #288 #40), and
                        // here only when that strip has no project to show.
                        subLine(
                            statusLine(s, world),
                            lostSpanText(world.machines.firstOrNull { it.machineId == s.machineId }, s),
                            s.model.takeIf { it.isNotEmpty() }?.let { modelTitle(it) }.orEmpty(),
                            if (world.projects.any { it.machineId == s.machineId && it.projectId == s.projectId && it.title().isNotEmpty() }) ""
                            else world.projectTitle(s.machineId, s.projectId),
                        ),
                        world,
                        s.machineId,
                        showSub = !bar.collapsed,
                    )
                }
                Reveal(find.open) { FindBar(find, earlier, whole = from == 0L) { feed.reach(1) } }
                if (s != null) {
                    val project = world.projects.firstOrNull { it.machineId == s.machineId && it.projectId == s.projectId }
                    Reveal(!bar.collapsed) {
                        SessionContextStrip(subLine(project?.title().orEmpty(), project?.path.orEmpty()))
                    }
                }
            }
        },
        bottomBar = {
            if (s != null) {
                val q = s.progress?.pendingQuestion
                val sendWay = rememberSendWay(s)
                Column(
                    Modifier.windowInsetsPadding(
                        androidx.compose.foundation.layout.WindowInsets.navigationBars.union(androidx.compose.foundation.layout.WindowInsets.ime),
                    ),
                ) {
                    // Each in the other's place: a question asked, answered, the turn's end.
                    val foot = when {
                        q != null -> Foot.Question
                        isLive(s) && !writes -> Foot.Run
                        s.status == SessionStatus.ARCHIVED && s.workspaceKept && s.continuedToSessionId.isEmpty() -> Foot.Kept
                        else -> Foot.None
                    }
                    Swap(foot to q, Modifier.fillMaxWidth(), Alignment.BottomCenter, key = { it.first }) { (foot, q) -> when (foot) {
                        Foot.Question -> if (q != null) QuestionPanel(model, s, q, settled) {
                            // Answered: on to the next asking, but not away from words still in the message box.
                            val w = model.world.value
                            val next = if (w.sessions[id]?.draft?.text.isNullOrBlank()) nextAsking(w.sessions.values.map(w::shown), id) else null
                            if (next != null && goOn != null) { goOn(next.sessionId); true } else false
                        }
                        Foot.Run -> CompositionLocalProvider(LocalScrolling provides list.isScrollInProgress) { RunBar(statusLine(s, world), { scope.launch { model.interrupt(s) } }) }
                        // Archived with its worktree kept (Session.workspace_kept): said here, as on the desktop.
                        Foot.Kept -> Column(Modifier.background(aide.bar)) {
                            Hairline()
                            Text(
                                t("Archived: read-only. Its worktree is kept: it had uncommitted changes, not in the last turn's snapshot. Unarchiving goes on with them.",
                                    "已归档：只读。工作区保留着：归档时里面有未提交、不在最后一轮快照里的改动，取消归档即可接着用。"),
                                Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp),
                                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Foot.None -> Box(Modifier.fillMaxWidth())
                    } }
                    if (s.agent == "antigravity" && s.status != SessionStatus.ARCHIVED) {
                        AntigravityCacheBar(model, s)
                    }
                    Reveal(writes) { CompositionLocalProvider(LocalScrolling provides list.isScrollInProgress) { SessionComposer(model, s, open, sendWay, feedTel, lastSeq = { feed.lastSeq }, quote = quote) { quote = null } } }
                }
            }
        },
    ) { pad ->
        if (s != null && switching) SwitchSheet(model, s, open) { switching = false }
        if (s != null && settings) SettingsSheet(
            model,
            s,
            onOpenStats = if (s.agent == "antigravity") ({ settings = false; loadStats(s.sessionId) }) else null,
            onOpenChanges = { settings = false; showChanges = 0 },
            onForward = { settings = false; showForward = true },
            onRestart = {
                settings = false
                scope.launch {
                    val res = model.restartSession(s.sessionId)
                    if (res != null) {
                        model.say(t("Engine restarted (PID ${res.previousPid} → ${res.newPid})", "底层引擎已重启（PID ${res.previousPid} → ${res.newPid}）"))
                    }
                }
            },
        ) { settings = false }
        showChanges?.let { turn -> if (s != null) ChangesSheet(model, s, turn) { showChanges = null } }
        if (s != null && showForward) ForwardMessageSheet(model, s, items) { showForward = false }
        if (showStats) AntigravityStatsSheet(stats = statsData, loading = statsLoading, error = statsError) { showStats = false }
        rollback?.let { ask -> if (s != null) RollbackSheet(model, s, ask) { rollback = null } }
        if (s != null && continuing) ContinueSheet(model, s) { continuing = false }
        Column(Modifier.fillMaxSize().padding(pad)) {
            if (s != null) Column(Modifier.easeSize()) { ContinueStrip(model, s, world, open) }
            // The notes over the talk, folded into one line on a short screen (工单 #288 #34).
            if (s != null) {
                val notes = buildList {
                    if (after.isNotEmpty()) add(PageNote(wentOnText()) { WentOnNote(if (after in world.sessions) ({ open(after) }) else null) })
                    if (s.forkedFromSessionId.isNotEmpty()) {
                        val parentTitle = world.sessions[s.forkedFromSessionId]?.let(::displayTitle) ?: s.forkedFromSessionId.take(12)
                        val turnPart = if (s.forkedFromTurn > 0) t(" · Turn ${s.forkedFromTurn}", " · 第 ${s.forkedFromTurn} 轮") else ""
                        val nativePart = if (s.forkNative) t(" · native fork", " · 原生分支") else ""
                        val words = t("Branched from “$parentTitle”$turnPart$nativePart", "分支自「$parentTitle」$turnPart$nativePart")
                        val parent = s.forkedFromSessionId
                        add(PageNote(words) { LinkNote(words, MaterialTheme.colorScheme.primary, if (parent in world.sessions) ({ open(parent) }) else null) })
                    }
                    if (s.rescuedFromSessionId.isNotEmpty() && (openedPartly || items.none { it is Item.Rescued })) {
                        val parentTitle = world.sessions[s.rescuedFromSessionId]?.let(::displayTitle) ?: s.rescuedFromSessionId.take(12)
                        val words = t("Rescued from “$parentTitle”", "救援恢复自「$parentTitle」")
                        val parent = s.rescuedFromSessionId
                        add(PageNote(words) { LinkNote(words, Positive, if (parent in world.sessions) ({ open(parent) }) else null) })
                    }
                    val background = backgroundWaiting(s)
                    if (background.isNotEmpty()) add(PageNote(backgroundTip(background)) { BackgroundTip(background) })
                    val unfinished = unfinishedShown(s)
                    if (unfinished.isNotEmpty()) add(PageNote(unfinishedTitle()) { UnfinishedTip(unfinished) })
                }
                PageNotes(notes)
            }
            RevealOf(checklist) { StageChecklistCard(it) }
            Box(Modifier.weight(1f).fillMaxWidth()) {
                val outboxAll by model.outbox.collectAsState()
                val memoryOnly by model.outboxMemoryOnly.collectAsState()
                val sid = s?.sessionId.orEmpty()
                val queued = remember(outboxAll, sid) { if (sid.isEmpty()) emptyList() else OutboxCodec.forSession(outboxAll, sid) }
                // The owner's own message, sent from here: back to the end with it, however far up they were
                // (所有者裁定 2026-12-04, 工单 #241). Only a message new since the page opened; what was queued before is not.
                var queuedSeen by remember(sid) { mutableStateOf<Set<String>?>(null) }
                LaunchedEffect(queued) {
                    val ids = queued.mapTo(HashSet()) { it.id }
                    val was = queuedSeen
                    queuedSeen = ids
                    if (was != null && ids.any { it !in was }) follow.toEnd(smooth = true)
                }
                val machineOnline = s != null && world.machines.firstOrNull { it.machineId == s.machineId }?.let { it.online || it.local } == true
                // Whether a sent message reached the session shows in the events after it: they are read back to it before
                // it can be said not to have (工单 #308).
                val sentAfter = remember(queued) { queued.filter { it.status == OutboxStatus.SENT }.minOfOrNull { (it.afterSeq ?: 0L) + 1 } }
                val behind = sentAfter != null && from > sentAfter
                LaunchedEffect(sentAfter, behind, earlier) {
                    if (sentAfter != null && behind && earlier == SessionFeed.Earlier.Idle) feed.reach(sentAfter)
                }
                val caughtUp = s != null && !behind && feed.lastSeq >= (s.progress?.lastEventSeq ?: 0L)
                val idleAndEmpty = machineOnline && caughtUp &&
                    (s.status == SessionStatus.IDLE || s.status == SessionStatus.CRASHED || s.status == SessionStatus.ARCHIVED)
                val oldestSentMs = remember(queued) {
                    queued.filter { it.status == OutboxStatus.SENT }
                        .minOfOrNull { runCatching { Instant.parse(it.updatedAt).toEpochMilli() }.getOrDefault(0L) }
                }
                LaunchedEffect(sid, idleAndEmpty, oldestSentMs) {
                    if (sid.isEmpty() || !idleAndEmpty || oldestSentMs == null) return@LaunchedEffect
                    val graceMs = 5000L
                    val waitMs = (oldestSentMs + graceMs - System.currentTimeMillis()).coerceAtLeast(0L)
                    if (waitMs > 0L) delay(waitMs)
                    model.reconcileOutboxIdle(sid, true, t("Not delivered", "未送达"), graceMs)
                }
                val blank = items.isEmpty() && queued.isEmpty()
                // Read, not there, or its messages: each fades in for the other.
                Swap(if (loading && blank) 0 else if (blank && (feedError != null || (s == null && world.watched))) 1 else 2, Modifier.fillMaxSize()) { shows ->
                if (shows == 0) {
                    Centered { ActivityIndicator(size = 28.dp) }
                } else if (shows == 1) {
                    // Nothing to show, and why: not a blank page. The feed keeps retrying by itself (SessionFeed's backoff).
                    FeedEmptyNote(
                        if (feedError != null) t("Couldn't load this session: $feedError. Retrying…", "加载这个会话失败：$feedError。正在重试…")
                        else t("This session isn't here. It may have been deleted, or not synced yet.", "找不到这个会话。它可能已被删除，或还没有同步过来。"),
                        Modifier.fillMaxSize().wrapContentHeight(),
                    )
                } else {
                    // Its last failure not signed in, while Claude Code still is not: signed in from here (工单 #51, #108).
                    val m = world.machines.firstOrNull { it.machineId == s?.machineId }
                    val signIn = items.lastOrNull { it is Item.Error && it.auth || it is Item.TurnEnd && it.auth }?.key
                        ?.takeIf { s?.agent == "claude" && m != null && codingBotState(m, "claude", Instant.now())?.login == true }
                    // Its current failure's card (its last turn failed) says when it can be tried again and, its quota's,
                    // whether its machine resumes it by itself then (工单 #293).
                    val resume = s?.let { autoResumeLine(it, m?.status?.agents?.firstOrNull { a -> a.name == it.agent }?.quotaRecovery?.autoResumeOnReset, Instant.now()) }
                    val toResumeSetting: () -> Unit = remember(s?.machineId, s?.agent) { { if (s != null) openResumeSetting(s.machineId, s.agent) } }
                    val failedKey = items.lastOrNull { it is Item.Error || it is Item.TurnEnd && it.failed }?.key?.takeIf { s?.progress?.lastFailure != null }
                    // Its pictures come from its machine (工单 #156, #158).
                    val pictures = remember(sid) { if (sid.isEmpty()) null else PictureSource(sid, model::readAttachment) }
                    val canFork = s != null && s.status != SessionStatus.ARCHIVED && !isLive(s) && (s.workspace != "WORKSPACE_IN_PLACE" || s.agent == "antigravity")
                    val shareWs = s?.agent == "antigravity"
                    // The messages it can be rolled back to before (工单 #310), as the desktop offers them.
                    val rollbacks = remember(stored, s, m) { if (s != null && canRollBack(s, m)) rollbackAsks(stored, s.progress?.turnCount ?: 0) else emptyMap() }
                    val onRescue: (() -> Unit)? = if (s != null && s.status != SessionStatus.ARCHIVED && !isLive(s)) ({
                        scope.launch {
                            model.rescueSession(s).fold(
                                { rescued ->
                                    model.say(t("Rescued in a new session", "已在新会话中救援恢复"))
                                    open(rescued.sessionId)
                                },
                                { e -> model.say(humanError(e)) },
                            )
                        }
                    }) else null
                    CompositionLocalProvider(LocalPictureSource provides pictures, LocalScrolling provides list.isScrollInProgress) {
                        LazyColumn(state = list, modifier = Modifier.fillMaxSize().nestedScroll(bar), contentPadding = PaddingValues(vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            items(items, key = { it.key }, contentType = { it::class }) {
                                val userTurn = userTurnOrdinal[it.key] ?: 0
                                Column(Modifier.itemMotion(this)) {
                                    if (it.key == newFrom) NewSinceLine()
                                    CompositionLocalProvider(LocalFound provides find.found(it.key)) { ItemView(
                                        it,
                                        turn = turns[it.key],
                                        say = { text -> model.say(text) },
                                        starter = s?.createdBy.orEmpty(),
                                        names = names,
                                        agent = agentTitle(s?.agent.orEmpty()),
                                        onBranchHere = if (canFork && it is Item.User && userTurn > 0) ({
                                            scope.launch {
                                                model.forkSession(s, turn = userTurn, prompt = "", shareWorkspace = shareWs).fold(
                                                    { forked -> open(forked.sessionId) },
                                                    { e -> model.say(humanError(e)) },
                                                )
                                            }
                                        }) else null,
                                        onRollback = rollbacks[it.key]?.let { ask -> { rollback = ask } },
                                        onEditAndBranch = if (canFork && it is Item.User && userTurn > 0) ({ edited ->
                                            scope.launch {
                                                model.forkSession(s, turn = (userTurn - 1).coerceAtLeast(0), prompt = edited, shareWorkspace = shareWs).fold(
                                                    { forked -> open(forked.sessionId) },
                                                    { e -> model.say(humanError(e)) },
                                                )
                                            }
                                        }) else null,
                                        onRescue = onRescue,
                                        onQuote = if (writes) ({ words -> quote = words }) else null,
                                        onChanges = { turn -> showChanges = turn },
                                        current = it.key == failedKey,
                                        resume = resume.takeIf { _ -> it.key == failedKey },
                                        onResumeSetting = toResumeSetting,
                                    ) }
                                    if (it.key == signIn && m != null) Column(Modifier.padding(horizontal = 12.dp)) {
                                        Text(
                                            t("Tasks Aide hands out run with the Claude Code command line, which is not signed in on that machine (the Claude desktop app's sign-in does not carry over). The sign-in button below gives a sign-in address to open on any device; sign in, enter the code back, then send a message to go on.",
                                                "Aide 派出的任务用 Claude Code 命令行跑，它在那台机器上没登录（Claude Desktop 的登录不会续给它）。点下面的登录按钮会给出登录地址，在任意设备上打开、登录并填回授权码，再发一条消息即可继续。"),
                                            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                        AgentSignIn(model, m)
                                    }
                                }
                            }
                            // What the machine has waiting for the next turn (工单 #302), as it says; what has not reached it, after.
                            val waiting = s?.queuedMessages.orEmpty()
                            items(waiting, key = { "queued:${it.clientMessageIds.firstOrNull() ?: waiting.indexOf(it)}" }) { q ->
                                QueuedMessageRow(q, writtenBy(q.from, q.fromName, s?.createdBy.orEmpty(), names))
                            }
                            items(queued.filter { m -> waiting.none { m.id in it.clientMessageIds } }, key = { "outbox:${it.id}" }) { msg ->
                                OutboxItemView(
                                    msg = msg,
                                    // null: the queue could not be written at all; then none of it outlasts the app.
                                    inMemoryOnly = memoryOnly?.contains(msg.id) ?: true,
                                    onRetry = { model.retryOutbox(msg.id) },
                                    onCancel = { model.removeOutbox(msg.id) },
                                )
                            }
                            item { Box(Modifier.heightIn(min = 8.dp)) }
                        }
                    }
                }
                }
                EarlierPill(earlier, near = from > 0 && !follow.following, list, Modifier.align(Alignment.TopCenter).padding(top = 10.dp)) { feed.loadEarlier() }
                // Over the list's foot, above the composer (the bottom bar): never over it (工单 #241).
                ToBottomPill(follow, Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp), streaming = s != null && isLive(s))
            }
        }
    }
}

/** What stands at the foot of a session over its message box. */
private enum class Foot { Question, Run, Kept, None }

/** Under the header while the session waits on work its agent left running in the background (工单 #276). */
@Composable
internal fun BackgroundTip(tasks: List<String>) {
    if (tasks.isEmpty()) return
    Row(Modifier.fillMaxWidth().background(aide.accentSubtle).padding(horizontal = 16.dp, vertical = 10.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Icon(AideIcons.Clock, null, Modifier.padding(top = 2.dp).size(16.dp), tint = aide.blueOnSubtle)
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(backgroundTip(tasks), style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.SemiBold, color = aide.blueOnSubtle)
            Text(backgroundTipNote(), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/** One note over a conversation: [summary] is its one line when the notes are folded; [show] draws it in full. */
internal class PageNote(val summary: String, val show: @Composable () -> Unit)

/**
 * The notes over a conversation (where it branched or was rescued from, work left in the background, a turn that ended
 * unfinished). On a short screen they fold into one line, the first note's words and how many more, opened on a tap,
 * so the talk keeps its room (工单 #288 #34); elsewhere each shows in full, as before.
 */
@Composable
internal fun PageNotes(notes: List<PageNote>) = Column(Modifier.easeSize()) {
    if (notes.isEmpty()) return@Column
    if (!shortScreen()) {
        notes.forEach { it.show() }
        return@Column
    }
    var open by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().background(aide.fill).padding(horizontal = 14.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            if (notes.size > 1) t("${notes.first().summary} · ${notes.size - 1} more", "${notes.first().summary} · 另有 ${notes.size - 1} 条") else notes.first().summary,
            Modifier.weight(1f), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        ExpandLink(if (open) t("Fold", "收起") else t("Show", "展开"), open, style = MaterialTheme.typography.labelSmall) { open = !open }
    }
    if (open) notes.forEach { it.show() }
}

/** A one-line note that names another session, opened on a tap when it is here to open. */
@Composable
private fun LinkNote(words: String, color: Color, onOpen: (() -> Unit)?) {
    Row(
        Modifier.fillMaxWidth().background(aide.fill)
            .then(if (onOpen != null) Modifier.clickable(onClick = onOpen) else Modifier)
            .padding(horizontal = 14.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(words, style = MaterialTheme.typography.labelSmall, color = color, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

private fun wentOnText() = t("Answered. This is the next one.", "已回答，这是下一个")

/** Under the header of a session that came by itself as the one before was answered: that, and the way back to it. */
@Composable
private fun WentOnNote(onBack: (() -> Unit)?) {
    Row(Modifier.fillMaxWidth().background(aide.fill).padding(horizontal = 14.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(wentOnText(), Modifier.weight(1f).padding(vertical = 6.dp), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        if (onBack != null) Text(
            t("Back to the last one", "回到上一个"), Modifier.dimPress(onClick = onBack).padding(start = 12.dp, top = 6.dp, bottom = 6.dp),
            style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary,
        )
    }
}

/** Under the header while its last turn ended without its work being done (工单 #277): why, and what to do. */
@Composable
internal fun UnfinishedTip(reasons: List<UnfinishedReason>) {
    if (reasons.isEmpty()) return
    Row(
        Modifier.fillMaxWidth().background(aide.orangeSubtle).padding(horizontal = 16.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Icon(AideIcons.Warning, null, Modifier.padding(top = 2.dp).size(16.dp), tint = Warning)
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(unfinishedTitle(), style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.SemiBold, color = Warning)
            reasons.forEach { Text(unfinishedLine(it), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface) }
            Text(unfinishedNote(), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/** A turn the session began by itself as work its agent left in the background ended (工单 #276): a divider, and what ended. */
@Composable
private fun WokenLine(item: Item.Woken, pad: Modifier) {
    Column(pad.fillMaxWidth().padding(vertical = 4.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Box(Modifier.weight(1f).height(1.dp).background(aide.separator))
            Icon(AideIcons.Woken, null, Modifier.size(13.dp), tint = aide.blueOnSubtle)
            Text(wokenTitle(item.turn, item.by), style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, color = aide.blueOnSubtle, textAlign = TextAlign.Center)
            Box(Modifier.weight(1f).height(1.dp).background(aide.separator))
        }
        if (item.by.isNotEmpty()) Text(item.by, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
    }
}

/** A card's head, as the desktop's .msg-head: a small grey icon, then its title in semibold. */
@Composable
private fun CardHead(icon: androidx.compose.ui.graphics.vector.ImageVector, title: String) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Icon(icon, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        Spacer(Modifier.width(6.dp))
        Text(title, style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.onSurface, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/**
 * A quiet note in the conversation (an agent stopped it for the owner, a rollback, a cache warmup), as the desktop's
 * .tnote: a grey pill in the middle, not a line of loose text.
 */
@Composable
private fun NotePill(text: String, pad: Modifier, icon: androidx.compose.ui.graphics.vector.ImageVector? = null, warn: Boolean = false) {
    Box(pad.fillMaxWidth(), contentAlignment = Alignment.Center) {
        Row(
            Modifier.clip(RoundedCornerShape(50)).background(aide.fill).padding(horizontal = 12.dp, vertical = 5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val color = if (warn) Warning else MaterialTheme.colorScheme.onSurfaceVariant
            if (icon != null) { Icon(icon, null, Modifier.size(12.dp), tint = color); Spacer(Modifier.width(5.dp)) }
            Text(text, style = MaterialTheme.typography.labelMedium, color = color, textAlign = TextAlign.Center)
        }
    }
}

/** Pinned stage checklist card extracted from assistant Markdown task lists (#209). */
@Composable
internal fun StageChecklistCard(checklist: StageChecklist) {
    // On a short screen (a phone on its side) it starts folded, and opens shorter, so the talk keeps its room (工单 #288).
    val short = shortScreen()
    var expanded by remember(checklist.allDone) { mutableStateOf(!checklist.allDone && !short) }
    val turn by animateFloatAsState(if (expanded) 90f else 0f, tween(Motion.Short, easing = Motion.EaseOut), label = "checklistChevron")
    val activeItem = checklist.items.firstOrNull { it.state == ChecklistState.InProgress }
        ?: checklist.items.firstOrNull { it.state == ChecklistState.Pending }
    // The page's one card style (工单 #288 #39), not a hand-made one.
    Box(Modifier.padding(horizontal = 12.dp, vertical = 6.dp).fillMaxWidth().aideCard()) {
        Column(Modifier.fillMaxWidth()) {
            Row(
                Modifier.fillMaxWidth().clickable(onClickLabel = if (expanded) t("Collapse", "收起") else t("Expand", "展开")) { expanded = !expanded }
                    .semantics { stateDescription = if (expanded) t("Expanded", "已展开") else t("Collapsed", "已收起") }
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(AideIcons.ChevronRight, null, Modifier.size(16.dp).graphicsLayer { rotationZ = turn }, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Spacer(Modifier.width(6.dp))
                Text(t("Stage Checklist", "阶段清单"), style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
                HSpace(8)
                StatusPill("${checklist.completed}/${checklist.total}", if (checklist.allDone) Tone.Good else Tone.Live)
                HSpace(8)
                Text(
                    when {
                        checklist.allDone -> t("All done", "全部完成")
                        !expanded && activeItem != null -> activeItem.text
                        else -> ""
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }
            Reveal(expanded) {
                Column(
                    Modifier.padding(start = 12.dp, end = 12.dp, bottom = 10.dp).heightIn(max = if (short) 96.dp else 180.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Hairline()
                    checklist.items.forEach { item ->
                        Row(Modifier.fillMaxWidth().padding(vertical = 2.dp), verticalAlignment = Alignment.CenterVertically) {
                            val tint = when (item.state) {
                                ChecklistState.Completed -> Positive
                                ChecklistState.InProgress -> MaterialTheme.colorScheme.primary
                                ChecklistState.Pending -> MaterialTheme.colorScheme.onSurfaceVariant
                            }
                            Box(Modifier.width(18.dp), contentAlignment = Alignment.CenterStart) {
                                StepMark(done = item.state == ChecklistState.Completed, going = item.state == ChecklistState.InProgress, tint = tint)
                            }
                            Text(
                                item.text,
                                style = MaterialTheme.typography.bodySmall,
                                fontWeight = if (item.state == ChecklistState.InProgress) FontWeight.SemiBold else FontWeight.Normal,
                                color = if (item.state == ChecklistState.Completed) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onSurface,
                            )
                        }
                    }
                }
            }
        }
    }
}

/** Antigravity prompt-cache warmth countdown, manual warmup button, and auto-warmup toggle (#214). */
@Composable
private fun AntigravityCacheBar(model: AppModel, s: Session) {
    val scope = rememberCoroutineScope()
    val cs = s.cacheStatus
    val expEpochSec = remember(cs?.expiresAt) {
        cs?.expiresAt?.takeIf { it.isNotEmpty() }?.let { runCatching { Instant.parse(it).epochSecond }.getOrNull() } ?: 0L
    }
    var nowEpochSec by remember(expEpochSec) { mutableStateOf(Instant.now().epochSecond) }
    var warming by remember(s.sessionId) { mutableStateOf(false) }

    LaunchedEffect(expEpochSec) {
        while (expEpochSec > Instant.now().epochSecond) {
            nowEpochSec = Instant.now().epochSecond
            delay(1_000)
        }
        nowEpochSec = Instant.now().epochSecond
    }

    val remSec = (expEpochSec - nowEpochSec).coerceAtLeast(0L)
    val warmNow = remSec > 0L || cs?.warmth?.let { it.contains("warm", ignoreCase = true) || it.contains("hot", ignoreCase = true) } == true
    val statusWord = when {
        remSec > 0L -> {
            val clock = String.format(Locale.US, "%02d:%02d", remSec / 60, remSec % 60)
            t("Cache warm · $clock", "缓存保鲜 · $clock")
        }
        warmNow -> t("Cache warm", "缓存热态")
        cs != null && (cs.contextTokens > 0 || cs.warmth.contains("cold", ignoreCase = true) || cs.warmth.contains("cool", ignoreCase = true)) -> t("Cache cooled", "缓存已冷却")
        else -> t("Prompt cache", "提示词缓存")
    }
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            statusWord,
            style = MaterialTheme.typography.labelSmall,
            color = if (warmNow) Positive else MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        PlainButton(
            onClick = {
                if (warming) return@PlainButton
                warming = true
                scope.launch {
                    val err = model.warmSessionCache(s)
                    warming = false
                    model.say(err ?: t("Cache warmed", "已完成一次缓存预热"))
                }
            },
            enabled = !warming,
            contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp),
        ) {
            Text(if (warming) t("Warming…", "预热中…") else t("Warm once", "预热一次"), style = MaterialTheme.typography.labelSmall)
        }
        val press = remember { MutableInteractionSource() }
        Row(
            Modifier.heightIn(min = 48.dp).switchRow(cs?.autoWarmup == true, interaction = press) { on -> scope.launch { model.setSessionAutoWarmup(s, on)?.let(model::say) } }
                .padding(horizontal = 4.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(t("Auto warmup", "自动预热"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            IosSwitch(checked = cs?.autoWarmup == true, onCheckedChange = null, interaction = press)
        }
    }
}

/** The box under the owner's own session (工单 #91/#92, #218): data-driven Model, Effort, and Mode controls. */
@Composable
private fun SessionComposer(model: AppModel, s: Session, open: (String) -> Unit, sendWayNow: SendWayChoice?, feedTel: FeedTelemetry = FeedTelemetry(), lastSeq: () -> Long = { 0L }, quote: String? = null, quoted: () -> Unit = {}) {
    val scope = rememberCoroutineScope()
    var text by rememberSaveable(s.sessionId) { mutableStateOf("") }
    // Followed across the owner's devices through the session's machine (工单 #296).
    FollowSessionDraft(model, s, text) { text = it }
    TakePrefill(model, s, text) { text = it }
    var quotes by remember(s.sessionId) { mutableStateOf<Int?>(null) }
    LaunchedEffect(quote) { if (quote != null) { text = withQuote(text, quote); quotes = (quotes ?: 0) + 1; quoted() } }
    var state by remember(s.sessionId) { mutableStateOf<ComposerState>(ComposerState.Idle) }
    val attach = rememberAttachments(s.sessionId)
    val world by model.world.collectAsState()
    val a = withCatalogModels(world.machines.firstOrNull { it.machineId == s.machineId }?.status?.agents?.firstOrNull { it.name == s.agent })
    val project = world.projects.firstOrNull { it.machineId == s.machineId && it.projectId == s.projectId }
    val runsModel = listedModel(s.model, a?.models.orEmpty())
    val runsEffort = s.effort
    val runsMode = s.mode
    var chosenModel by remember(s.sessionId, runsModel) { mutableStateOf(runsModel) }
    var chosenEffort by remember(s.sessionId, runsEffort) { mutableStateOf(runsEffort) }
    var chosenMode by remember(s.sessionId, runsMode) { mutableStateOf(runsMode) }
    val sendKey = rememberSendKey(s.sessionId)

    val canLiveMode = (a?.capabilities?.selectMode ?: (s.agent != DSH_AGENT)) && s.agent != DSH_AGENT
    // An ACP agent that switches models within a session takes a model or effort in place, in this conversation (工单
    // #296); another's next message with them starts a follow-on session.
    val switchInPlace = a != null && (a.protocolVersion > 0 || s.agent !in listOf("claude", "codex", "fake")) && a.capabilities?.switchModelInSession == true
    fun setInPlace(nextModel: String, nextEffort: String, done: String) {
        scope.launch { model.say(model.setModel(s, nextModel, nextEffort) ?: done) }
    }
    val modeNeedsFollowOn = chosenMode != runsMode && (!canLiveMode || chosenMode.isEmpty())
    val other = (chosenModel != runsModel) || (chosenEffort != runsEffort) || modeNeedsFollowOn
    // A follow-on session's first message has no running turn to go into.
    val sendWay = sendWayNow.takeIf { !other }

    val permission = modeChoice(s.agent, chosenMode, project, a?.modes.orEmpty())
    val ownMode = a?.own?.mode.orEmpty().let { id -> if (id.isEmpty()) "" else modeLabel(s.agent, a?.modes?.firstOrNull { it.id == id } ?: io.aide.android.api.AgentMode(id)) }
    val modeOptions = if (a != null && a.modes.isNotEmpty()) {
        listOf(ParamOption("", permission.defaultLabel ?: if (ownMode.isNotEmpty()) t("Default · $ownMode", "默认 · $ownMode") else t("Default mode", "默认模式"))) +
            a.modes.map { ParamOption(it.id, modeLabel(s.agent, it)) }
    } else emptyList()
    val modeTitle = if (a?.modes.orEmpty().any { isDSHPreset(it.id) } || usesPermissionPresets(s.agent)) t("Permission", "权限") else t("Mode", "模式")
    val caution = permission.above != null || chosenMode == "danger-full-access" || chosenMode == "bypassPermissions"
    val effortWhy = if (chosenModel.isNotEmpty() && a?.models.orEmpty().any { it.efforts.isNotEmpty() }) {
        t("The chosen model takes no reasoning effort: to set one, first pick a model under Model that takes it", "所选模型不分推理强度：要调强度，先在「模型」里换一个分强度的模型")
    } else null

    fun send() {
        if (state == ComposerState.Sending || (text.isBlank() && attach.files.isEmpty())) return
        state = ComposerState.Sending
        // What goes: written on meanwhile, the words stay once it went (工单 #297 #43).
        val sent = text
        scope.launch {
            if (other) {
                val p = ConvParams(s.projectId, chosenModel, chosenEffort, chosenMode)
                val key = sendKey.of(sent, p.toString(), *attach.files.map { it.id }.toTypedArray())
                model.converse(s.machineId, s.agent, null, p, sent, key, attach.wire()).fold({ n ->
                    model.chooseConversation("m:${s.machineId}/${s.agent}", n.sessionId)
                    text = afterSend(text, sent); attach.clear(); sendKey.taken(); state = ComposerState.Idle
                    model.say(t("Started follow-on session with new parameters", "已按新参数开启接续会话"))
                    open(n.sessionId)
                }, { e -> state = ComposerState.Failed(humanError(e)) { send() } })
                return@launch
            }
            model.enqueueMessage(s.sessionId, sent, attach.wire(), afterSeq = lastSeq(), way = sendWay?.way)
            text = afterSend(text, sent); attach.clear(); state = ComposerState.Idle
        }
    }

    val why = when {
        other && permission.above != null -> ComposerWhy("${permission.above} · ${t("Parameters changed: the next message starts a follow-on session", "将按新参数开启接续会话")}", warn = true)
        other -> ComposerWhy(t("Parameters changed: the next message starts a follow-on session", "将按新参数开启接续会话"))
        permission.above != null -> ComposerWhy(permission.above, warn = true)
        else -> null
    }

    val canPickModel = a != null && (a.models.isNotEmpty() || a.allModels) && (a.capabilities?.let { it.selectModel || it.switchModelInSession } ?: true)
    val efforts = modelEfforts(a, chosenModel)

    Composer(
        text, { text = it; if (state is ComposerState.Failed) state = ComposerState.Idle }, { send() },
        t("Message to ${agentTitle(s.agent)}", "发给 ${agentTitle(s.agent)} 的消息"), state,
        goOn = quotes,
        attach = attach,
        images = a?.capabilities?.images ?: true,
        commands = listOfNotNull(
            SlashCommand("plan", t("Plan only: no changes until you say so", "只做计划：你点头前不改任何东西")) { text = "!plan " },
            SlashCommand("implement", t("Implement it, run the tests, and sum up", "直接实现，跑测试，最后小结")) { text = "!implement " },
            SlashCommand("restart", t("Restart engine process (keeps history and draft)", "原地重启编码引擎进程（保留历史与草稿）")) {
                scope.launch {
                    val res = model.restartSession(s.sessionId)
                    if (res != null) {
                        model.say(t("Engine restarted (PID ${res.previousPid} → ${res.newPid})", "底层引擎已重启（PID ${res.previousPid} → ${res.newPid}）"))
                    }
                }
            },
            if (isLive(s)) SlashCommand("stop", t("Interrupt this turn", "打断这一轮")) { scope.launch { model.interrupt(s) } } else null,
            SlashCommand("archive", t("Archive this session", "归档这个会话")) { scope.launch { model.archive(s, true)?.let { state = ComposerState.Failed(it) } } },
        ),
        why = why,
        way = sendWay,
        agent = agentTitle(s.agent),
        running = isLive(s),
        interrupt = if (isLive(s)) ({ scope.launch { model.interrupt(s) } }) else null,
        chips = {
            if (!canPickModel) Text(sessionParams(s), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (canPickModel || efforts.isNotEmpty() || modeOptions.isNotEmpty()) ParamPill(listOfNotNull(
                if (canPickModel) modelParam(s.agent, a, chosenModel, ranHere = true) {
                    if (switchInPlace && it.isNotEmpty() && chosenModel == runsModel && chosenEffort == runsEffort) {
                        if (it != runsModel) setInPlace(it, effortFor(a, it, chosenEffort), t("Model is now $it: the next turn runs on it, in this session", "模型已改为 $it：下一轮起按它跑，仍在本会话"))
                    } else {
                        chosenModel = it
                        chosenEffort = effortFor(a, it, chosenEffort)
                    }
                } else null,
                effortParam(s.agent, efforts, chosenEffort, effortWhy) {
                    if (switchInPlace && it.isNotEmpty() && chosenModel == runsModel && chosenEffort == runsEffort) {
                        if (it != runsEffort) setInPlace("", it, t("Reasoning effort is now ${effortLabel(it)}: the next turn runs with it, in this session", "推理强度已改为 ${effortLabel(it)}：下一轮起按它跑，仍在本会话"))
                    } else {
                        chosenEffort = it
                    }
                },
                if (modeOptions.isNotEmpty()) modeParam(s.agent, modeTitle, chosenMode, modeOptions, caution) { nextMode ->
                    val prevMode = chosenMode
                    chosenMode = nextMode
                    if (canLiveMode && chosenModel == runsModel && chosenEffort == runsEffort && nextMode.isNotEmpty() && nextMode != s.mode) {
                        scope.launch {
                            val label = modeOptions.firstOrNull { it.value == nextMode }?.label ?: nextMode
                            val err = model.setMode(s, nextMode)
                            if (err != null) {
                                if (chosenMode == nextMode) chosenMode = prevMode
                                model.say(err)
                            } else {
                                model.say(t("Mode is now $label", "权限档已改为 $label"))
                            }
                        }
                    }
                } else null,
            ))
        },
        telemetry = {
            ComposerTelemetryBar(agent = a, modelId = chosenModel, session = if (other) null else s, feedTelemetry = if (other) null else feedTel, model = model, machineId = s.machineId)
        },
    )
}


/** Who wrote a message, when that is not who the conversation belongs to. */
private fun writtenBy(from: String, fromName: String, starter: String, names: Map<String, String>): String? = when {
    from.isEmpty() || from == starter -> null
    from == "owner" -> t("You", "你")
    // By the name its connection has now, not the one kept with the message (工单 #101: "Muse (<its address>)" from before #85).
    else -> names[from]?.ifEmpty { null } ?: fromName.ifEmpty { from }
}

private fun wayWord(way: SendWay?) = when (way) {
    SendWay.STEER -> t("Steer", "插话") + " · "
    SendWay.QUEUE -> t("Queue", "排队") + " · "
    null -> ""
}

/** Local outbound queue item rendered inline with truthful delivery state (工单 #115, Fluent #106). */
@Composable
private fun OutboxItemView(msg: OutboxMessage, inMemoryOnly: Boolean, onRetry: () -> Unit, onCancel: () -> Unit) {
    val statusLabel = when (msg.status) {
        OutboxStatus.SENDING -> t("Sending…", "发送中…")
        OutboxStatus.SENT -> t("Delivered", "已送达")
        OutboxStatus.FAILED -> t("Failed to send", "发送失败")
        OutboxStatus.PENDING -> if (msg.error != null) t("Queued · waiting to reconnect", "待发 · 等待重连") else t("Queued", "待发")
    }
    val failed = msg.status == OutboxStatus.FAILED
    val bubbleShape = RoundedCornerShape(topStart = Radius.Bubble, topEnd = Radius.Bubble, bottomStart = Radius.Bubble, bottomEnd = Radius.BubbleTail)
    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp), horizontalArrangement = Arrangement.End) {
        Surface(
            shape = bubbleShape,
            color = if (failed) aide.card else Color.Transparent,
            contentColor = if (failed) MaterialTheme.colorScheme.onSurface else aide.onBubble,
            modifier = Modifier.widthIn(max = 310.dp).then(if (failed) Modifier else Modifier.background(bubbleBrush(), bubbleShape)),
        ) {
            Column(Modifier.padding(horizontal = 14.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                if (msg.text.isNotBlank()) {
                    Text(msg.text, style = MaterialTheme.typography.bodyLarge, color = if (failed) MaterialTheme.colorScheme.onSurface else aide.onBubble)
                }
                if (msg.attachments.isNotEmpty()) {
                    Text(
                        t("${msg.attachments.size} attachment(s)", "${msg.attachments.size} 个附件"),
                        style = MaterialTheme.typography.labelSmall,
                        color = if (failed) MaterialTheme.colorScheme.onSurfaceVariant else aide.onBubble,
                    )
                }
                if (msg.attachmentsLost) {
                    Text(
                        t("The files were too large to keep and were lost when the app restarted: cancel and attach them again", "附件太大没能存下，重启后已丢失：请取消后重新附加"),
                        style = MaterialTheme.typography.bodySmall,
                        color = if (failed) aide.redText else aide.onBubble,
                    )
                } else if (inMemoryOnly && msg.status != OutboxStatus.SENT) {
                    Text(
                        t("Kept in memory only: lost if the app closes before it goes", "只在内存里：关闭应用前没发出就会丢失"),
                        style = MaterialTheme.typography.bodySmall,
                        color = if (failed) MaterialTheme.colorScheme.onSurfaceVariant else aide.onBubble,
                    )
                }
                Text(
                    "#${msg.clientSeq} · ${wayWord(msg.way)}$statusLabel",
                    style = MaterialTheme.typography.labelSmall,
                    color = if (failed) aide.redText else aide.onBubble,
                )
                if (!msg.error.isNullOrBlank() && msg.status != OutboxStatus.SENT) {
                    Text(
                        msg.error,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (failed) MaterialTheme.colorScheme.onSurfaceVariant else aide.onBubble,
                    )
                }
                if (msg.status == OutboxStatus.FAILED || msg.status == OutboxStatus.PENDING) {
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        if (!msg.attachmentsLost) {
                            PlainButton(onClick = onRetry, contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp)) {
                                Text(t("Retry", "重试"), style = MaterialTheme.typography.labelSmall, color = if (failed) MaterialTheme.colorScheme.primary else aide.onBubble)
                            }
                        }
                        // A send tried before may have reached the machine without its answer coming back: said so.
                        PlainButton(onClick = onCancel, contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp)) {
                            Text(
                                if (msg.attempted) t("Stop resending (may have arrived)", "不再重发（可能已送达）") else t("Cancel", "取消"),
                                style = MaterialTheme.typography.labelSmall,
                                color = if (failed) MaterialTheme.colorScheme.onSurfaceVariant else aide.onBubble,
                            )
                        }
                    }
                }
            }
        }
    }
}
// The model it runs, as the agent reported it: its specific one, as people call it and in full (工单 #99).
private fun sessionParams(s: Session) = listOf(s.model.ifEmpty { t("as ${agentTitle(s.agent)} is set", "跟随 ${agentTitle(s.agent)}") }.let { id -> modelTitle(id).let { if (it == id) id else "$it · $id" } }, effortLabel(s.effort)).filter { it.isNotEmpty() }.joinToString(" · ")

/** The sessions to switch to (工单 #90): this agent's on this machine, by project; a tap opens one. */
@Composable
private fun SwitchSheet(model: AppModel, s: Session, open: (String) -> Unit, close: () -> Unit) {
    val world by model.world.collectAsState()
    IosSheet(onDismissRequest = close, title = t("Sessions", "会话列表")) {
        LazyColumn(Modifier.fillMaxWidth().heightIn(max = 520.dp), contentPadding = PaddingValues(horizontal = 16.dp)) {
            sessionsByProject(s, world.sessions.values).forEach { g ->
                item(key = "p:" + g.projectId) {
                    SectionHeader(world.projects.firstOrNull { it.machineId == s.machineId && it.projectId == g.projectId }?.title() ?: g.projectId)
                }
                itemsIndexed(g.sessions, key = { _, x -> x.sessionId }) { i, x ->
                    val cur = x.sessionId == s.sessionId
                    Row(
                        Modifier.groupRow(i, g.sessions.size, inset = 38.dp).rowPress { close(); if (!cur) open(x.sessionId) }.padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        StatusDot(x)
                        Spacer(Modifier.width(10.dp))
                        Text(displayTitle(x), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, fontWeight = if (cur) FontWeight.SemiBold else FontWeight.Normal, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(relativeTime(x.updatedAt), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        if (cur) { HSpace(8); Icon(CheckMark, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.primary) }
                    }
                }
            }
            item { Spacer(Modifier.heightIn(min = 24.dp)) }
        }
    }
}

/** The session's settings (工单 #90, #208, #210): who started it, which agent on which machine, in which project, with what. */
@Composable
private fun SettingsSheet(
    model: AppModel,
    s: Session,
    onOpenStats: (() -> Unit)? = null,
    onOpenChanges: (() -> Unit)? = null,
    onForward: (() -> Unit)? = null,
    onRestart: (() -> Unit)? = null,
    close: () -> Unit,
) {
    val world by model.world.collectAsState()
    IosSheet(onDismissRequest = close, title = t("Session settings", "会话设置")) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            GroupRows(
                listOf(
                    t("Started by", "发起") to world.senderName(s),
                    t("Agent", "执行") to agentTitle(s.agent),
                    t("Machine", "机器") to world.machineName(s.machineId),
                    t("Project", "项目") to (world.projects.firstOrNull { it.machineId == s.machineId && it.projectId == s.projectId }?.title() ?: s.projectId),
                    t("Model", "模型") to sessionParams(s),
                ),
                Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp),
            ) { (k, v) ->
                Row(Modifier.padding(horizontal = 16.dp, vertical = 11.dp)) {
                    Text(k, Modifier.widthIn(min = 72.dp), style = MaterialTheme.typography.bodyLarge)
                    Text(v, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.End, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            }
            if (onOpenChanges != null) {
                Box(Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp)) {
                    Row(
                        Modifier.fillMaxWidth().aideCard().rowPress(onOpenChanges).padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(t("Changes (Read-only)", "查看变更（只读）"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                        Chevron()
                    }
                }
            }
            if (onForward != null) {
                Box(Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp)) {
                    Row(
                        Modifier.fillMaxWidth().aideCard().rowPress(onForward).padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(t("Forward message", "转发消息"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                        Chevron()
                    }
                }
            }
            if (onRestart != null && s.status != SessionStatus.ARCHIVED) {
                Box(Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp)) {
                    Row(
                        Modifier.fillMaxWidth().aideCard().rowPress(onRestart).padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(t("Restart engine process", "重启引擎进程"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                        Chevron()
                    }
                }
            }
            if (onOpenStats != null) {
                Box(Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp)) {
                    Row(
                        Modifier.fillMaxWidth().aideCard().rowPress(onOpenStats).padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(t("Session Stats", "会话细账"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                        Chevron()
                    }
                }
            }
            s.receipt?.let { r -> if (r.recipients.isNotEmpty()) ReceiptCard(r, world) }
            if (s.agent != DSH_AGENT) {
                AutoAllowRow(model, s)
            }
            ModeRow(model, s, world.machines.firstOrNull { it.machineId == s.machineId }?.status?.agents?.firstOrNull { it.name == s.agent }?.modes.orEmpty())
        }
    }
}

/**
 * Where its last turn's receipt went (工单 #277), as the desktop's inspector card: the worst state as a badge, then
 * each agent it was for, whether the post office took it, why not, and that it followed the agent to a new connection.
 */
@Composable
private fun ReceiptCard(r: ReceiptDelivery, world: World) {
    @Composable
    fun tone(state: String): Color = when (state) {
        ReceiptRecipient.SENT, ReceiptRecipient.HANDLED -> Positive
        ReceiptRecipient.DROPPED -> MaterialTheme.colorScheme.error
        else -> MaterialTheme.colorScheme.onSurfaceVariant
    }
    val worst = receiptWorst(r.recipients)
    Box(Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp)) {
        Column(Modifier.fillMaxWidth().aideCard().padding(horizontal = 16.dp, vertical = 11.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(receiptTitle(), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                StatusPill(receiptStateTitle(worst), when (worst) { ReceiptRecipient.SENT, ReceiptRecipient.HANDLED -> Tone.Good; ReceiptRecipient.DROPPED -> Tone.Bad; else -> Tone.Quiet })
            }
            r.recipients.forEach { x ->
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Icon(
                        when (x.state) { ReceiptRecipient.SENT, ReceiptRecipient.HANDLED -> AideIcons.Check; ReceiptRecipient.DROPPED -> AideIcons.Close; else -> AideIcons.Clock },
                        null, Modifier.padding(top = 2.dp).size(14.dp), tint = tone(x.state),
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        val who = world.clients.firstOrNull { it.clientId == x.inbox }?.label ?: t("Disconnected agent", "已断开的 Agent")
                        Text(
                            listOf(who, x.name, receiptStateTitle(x.state)).filter { it.isNotEmpty() }.joinToString(" · "),
                            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurface,
                        )
                        if (x.reason.isNotEmpty()) Text(x.reason, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        if (x.redirectedFrom.isNotEmpty()) Text(receiptRedirected(), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
            Text(receiptTurnLine(r.turn, r.kind), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/** Session-level ACP auto-allow selector (#210): Off / Read-only / Session similar. */
@Composable
private fun AutoAllowRow(model: AppModel, s: Session) {
    val scope = rememberCoroutineScope()
    var open by remember { mutableStateOf(false) }
    val archived = s.status == SessionStatus.ARCHIVED
    val current = normalizeAutoAllow(s.acpAutoAllow)
    Box(Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp)) {
        Column(Modifier.fillMaxWidth().aideCard().then(if (!archived) Modifier.rowPress { open = true } else Modifier).padding(horizontal = 16.dp, vertical = 11.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(t("Auto-allow", "自动放行"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                Text(autoAllowLabel(current), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (!archived) {
                    HSpace(4)
                    Chevron()
                }
            }
            Text(
                t("Automatically approve low-risk read-only or repeated similar tool calls in this session.", "在本会话内自动放行低风险只读调用或已确认过的同类工具调用。"),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        IosMenu(open, { open = false }, autoAllowOptions().map { (id, label) ->
            MenuEntry(label, checked = id == current) {
                open = false
                if (id != current) {
                    scope.launch {
                        model.say(model.setSessionAutoAllow(s, id) ?: t("Auto-allow is now $label", "自动放行已改为 $label"))
                    }
                }
            }
        })
    }
}

/**
 * Its mode, changed while it runs (工单 #170): Antigravity's from its next
 * tool call, another ACP agent's as it takes it. DSH chooses its preset when
 * its session starts, so it is shown and said to be fixed.
 */
@Composable
private fun ModeRow(model: AppModel, s: Session, modes: List<io.aide.android.api.AgentMode>) {
    if (modes.isEmpty() && s.mode.isEmpty()) {
        Spacer(Modifier.heightIn(min = 32.dp))
        return
    }
    val scope = rememberCoroutineScope()
    var open by remember { mutableStateOf(false) }
    val fixed = s.agent == DSH_AGENT
    val archived = s.status == SessionStatus.ARCHIVED
    val can = !fixed && !archived && modes.isNotEmpty()
    fun name(id: String) = if (id.isEmpty()) t("Default", "默认") else modeLabel(s.agent, modes.firstOrNull { it.id == id } ?: io.aide.android.api.AgentMode(id))
    Box(Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 32.dp)) {
        Column(Modifier.fillMaxWidth().aideCard().then(if (can) Modifier.rowPress { open = true } else Modifier).padding(horizontal = 16.dp, vertical = 11.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(t("Mode", "权限档"), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                Text(name(s.mode), style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (can) {
                    HSpace(4)
                    Chevron()
                }
            }
            Text(
                when {
                    fixed -> t("DSH chooses it when its session starts and can't change it while it runs: start a new session for another.", "DSH 在开会话时选定权限档，之后不能改：要换档请开新会话")
                    archived -> t("Archived: unarchive it to change its mode.", "已归档：取消归档后才能改")
                    else -> t("A change applies from its next tool call; what it was already allowed stays done.", "改后从下一次工具调用起生效；已经放行的不追溯")
                },
                style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        IosMenu(open, { open = false }, modes.map { m ->
            MenuEntry(modeLabel(s.agent, m), checked = m.id == s.mode) {
                open = false
                if (m.id != s.mode) scope.launch { model.say(model.setMode(s, m.id) ?: t("Mode is now ${modeLabel(s.agent, m)}", "权限档已改为 ${modeLabel(s.agent, m)}")) }
            }
        })
    }
}

/** The lines a folded message of the owner's shows (工单 #292 条目 3), as the desktop's (userFold.ts). */
internal const val USER_FOLD_LINES = 6

/**
 * One conversation row. A message from someone other than the session's
 * starter (the owner in a session an agent started; another agent) is
 * named; dsh: a DSH session's page, where every message is the owner's and
 * those sent from Aide are marked so.
 */
@Composable
internal fun ItemView(
    item: Item,
    turn: TurnText? = null,
    say: (String) -> Unit = {},
    starter: String = "",
    dsh: Boolean = false,
    names: Map<String, String> = emptyMap(),
    agent: String = "",
    onBranchHere: (() -> Unit)? = null,
    onRollback: (() -> Unit)? = null,
    onEditAndBranch: ((String) -> Unit)? = null,
    onRescue: (() -> Unit)? = null,
    onQuote: ((String) -> Unit)? = null,
    onChanges: ((Int) -> Unit)? = null,
    current: Boolean = false,
    resume: ResumeLine? = null,
    onResumeSetting: () -> Unit = {},
) {
    val pad = Modifier.padding(horizontal = 12.dp)
    when (item) {
        is Item.User -> Column(pad.fillMaxWidth(), horizontalAlignment = Alignment.End) {
            var editing by remember(item.key) { mutableStateOf(false) }
            var draftText by remember(item.key, item.text) { mutableStateOf(item.text) }
            val by = when {
                dsh -> when (item.from) {
                    "owner" -> t("Sent from Aide", "经 Aide 发送")
                    "" -> null
                    else -> item.fromName.ifEmpty { item.from }.let { t("$it via Aide", "$it 经 Aide 发送") }
                }
                else -> writtenBy(item.from, item.fromName, starter, names)
            }
            by?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(end = 6.dp, bottom = 2.dp)) }
            WayLabel(item.route)
            // Fluent #106 user bubble: #0078d4 accent fill + white text + 18dp radius with 6dp bottom-end tail (both light & dark).
            val shape = RoundedCornerShape(topStart = Radius.Bubble, topEnd = Radius.Bubble, bottomStart = Radius.Bubble, bottomEnd = Radius.BubbleTail)
            // The files that went with it (工单 #143), over its words: a picture sent from this phone as its thumbnail.
            if (item.files.isNotEmpty()) SentFiles(item.files)
            if (editing && onEditAndBranch != null) {
                // Back leaves the editing, not the page; with changes, it asks first (工单 #288).
                DiscardGuard(enabled = true, dirty = draftText != item.text) { editing = false; draftText = item.text }
                Column(Modifier.widthIn(max = 330.dp).aideCard().padding(10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    IosField(
                        value = draftText,
                        onValueChange = { draftText = it },
                        modifier = Modifier.fillMaxWidth(),
                        singleLine = false,
                    )
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End)) {
                        PlainButton(onClick = { editing = false; draftText = item.text }) {
                            Text(t("Cancel", "取消"))
                        }
                        FilledButton(
                            onClick = {
                                val trimmed = draftText.trim()
                                if (trimmed.isNotEmpty()) {
                                    editing = false
                                    onEditAndBranch(trimmed)
                                }
                            },
                            enabled = draftText.isNotBlank(),
                        ) {
                            Text(t("Resend in New Branch", "在新分支重发"))
                        }
                    }
                }
            } else {
                // Its actions on a long press (所有者 2026-12-16: the desktop shows them only on hover; under every message
                // they were clutter): Copy, Edit & Branch, Branch here, Roll back, Select Text.
                if (item.text.isNotEmpty()) {
                    var selecting by remember(item.key) { mutableStateOf(false) }
                    var unfolded by rememberSaveable(item.key) { mutableStateOf(false) }
                    var long by remember(item.key, item.text) { mutableStateOf(false) }
                    val context = LocalContext.current
                    PressMenu(
                        t("Message actions", "消息操作"),
                        buildList {
                            add(MenuEntry(t("Copy", "拷贝")) { copyText(context, "message", item.text); say(t("Copied", "已拷贝")) })
                            if (!dsh && onEditAndBranch != null) add(MenuEntry(t("Edit & Branch", "原位编辑")) { draftText = item.text; editing = true })
                            if (!dsh && onBranchHere != null) add(MenuEntry(t("Branch here", "从此轮分支"), onClick = onBranchHere))
                            if (!dsh && onRollback != null) add(MenuEntry(t("Roll back to before this message", "回滚到这条消息之前"), destructive = true, onClick = onRollback))
                            add(MenuEntry(t("Select Text", "选择文字")) { selecting = true })
                        },
                    ) {
                        Surface(color = Color.Transparent, contentColor = aide.onBubble, shape = shape, modifier = Modifier.widthIn(max = 320.dp).background(bubbleBrush(), shape)) {
                            // Past six lines as drawn (a long line wraps into several), folded until opened (工单 #292 条目 3).
                            FoundText(
                                remember(item.text) { AnnotatedString(item.text) },
                                0,
                                modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                                style = MaterialTheme.typography.bodyLarge,
                                color = aide.onBubble,
                                maxLines = if (unfolded) Int.MAX_VALUE else USER_FOLD_LINES,
                                onTextLayout = { if (!unfolded) long = it.hasVisualOverflow },
                            )
                        }
                    }
                    if (long) Text(
                        if (unfolded) t("Show less", "收起") else t("Show all", "展开"),
                        Modifier.padding(top = 2.dp, end = 6.dp).clip(RoundedCornerShape(Radius.Md))
                            .clickable(onClickLabel = if (unfolded) t("Collapse", "收起") else t("Expand", "展开")) { unfolded = !unfolded }
                            .semantics { stateDescription = if (unfolded) t("Expanded", "已展开") else t("Collapsed", "已收起") }
                            .padding(horizontal = 6.dp, vertical = 4.dp),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.primary,
                    )
                    if (selecting) SelectTextSheet(item.text, markdown = false) { selecting = false }
                }
            }
        }
        is Item.Agent -> Column(pad) {
            // Its actions on a long press, as the owner's message's (所有者 2026-12-16): Copy, Copy Turn when it ends a
            // finished turn (工单 #248), Select Text.
            var selecting by remember(item.key) { mutableStateOf(false) }
            val context = LocalContext.current
            PressMenu(
                t("Reply actions", "回复操作"),
                buildList {
                    add(MenuEntry(t("Copy", "拷贝")) { copyText(context, "reply", turn?.reply ?: item.text); say(t("Copied", "已拷贝")) })
                    if (turn != null) add(MenuEntry(t("Copy Turn", "拷贝整轮")) {
                        copyText(context, "turn", turnCopyText(turn, t("Question:", "提问："), t("Answer:", "回答：")))
                        say(t("Copied the question and answer", "已拷贝这一轮的提问和回答"))
                    })
                    if (onQuote != null) add(MenuEntry(t("Quote", "引用")) { onQuote(item.text) })
                    add(MenuEntry(t("Select Text", "选择文字")) { selecting = true })
                },
                Modifier.fillMaxWidth(),
            ) { MarkdownText(item.text, selectable = false) }
            if (selecting) SelectTextSheet(item.text, markdown = true, onQuote = onQuote) { selecting = false }
            // The pictures it shows (工单 #158), each once, under it.
            val pictures = remember(item.text, item.kept) { replyPictures(item.text, item.kept) }
            ReplyPictures(pictures, Modifier.padding(top = 6.dp))
            // The last words of a finished turn (工单 #248): what it handed over (Copy and Copy Turn are on a long press).
            if (turn != null) TurnFoot(turn, say)
        }
        is Item.Draft -> MarkdownText(item.text, pad, color = MaterialTheme.colorScheme.onSurfaceVariant, selectable = false)
        is Item.Tools -> ToolsView(item)
        // A question the agent asked, as the desktop's card shows it: what it asked, then what became of it.
        is Item.Asked -> Column(pad.fillMaxWidth().aideCard()
            .padding(horizontal = 14.dp, vertical = 10.dp)) {
            CardHead(AideIcons.Question, t("Agent asked", "Agent 提问"))
            Spacer(Modifier.height(4.dp))
            item.question.items.forEachIndexed { i, it -> FoundText(AnnotatedString(it.text.ifEmpty { it.header }), i, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurface) }
            item.resolution?.let {
                Text(resolutionText(it), Modifier.padding(top = 4.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        // A message between this session and another of the owner's agents, as the desktop shows it (所有者 2026-12-16:
        // 「这个界面也挺丑的，桌面端不是挺好看的吗」): a card, who it is from or to over it, the words as the agent's are.
        is Item.Message -> Column(
            pad.fillMaxWidth().aideCard()
                .padding(horizontal = 14.dp, vertical = 10.dp),
        ) {
            CardHead(AideIcons.Mail, if (item.sent) t("Message to ${item.from}", "发给 ${item.from} 的消息") else t("Message from ${item.from}", "来自 ${item.from} 的消息"))
            Spacer(Modifier.height(4.dp))
            MarkdownText(item.text)
            // The files that came with it (工单 #240), as the owner's own are shown.
            if (item.files.isNotEmpty()) SentFiles(item.files)
        }
        // A managed workspace's request, a card as a message is (the desktop's): what is asked, where it stands and who asked.
        is Item.Workspace -> Column(pad.fillMaxWidth().aideCard()
            .padding(horizontal = 14.dp, vertical = 10.dp)) {
            val r = item.request
            val by = if (r.from == "agent") t("asked by this task’s agent", "由这个任务的 Agent 提出") else r.fromName.ifEmpty { r.from }
            CardHead(AideIcons.Mail, t("Workspace request: ", "工作区申请：") + workspaceKind(r.kind) + " " + r.item)
            Text(workspaceStatus(r.status) + " · " + by, Modifier.padding(start = 20.dp), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (r.note.isNotBlank()) { Spacer(Modifier.height(4.dp)); MarkdownText(r.note) }
        }
        // An earlier failure's times are gone by, but a retry still waiting (工单 #293 #4).
        is Item.Error -> FailureView(item.kind, item.provider, item.text, agent, onRescue = onRescue, resume = resume, onResumeSetting = onResumeSetting,
            resetsAt = item.resetsAt.takeIf { current || item.resetSource == "RESET_SOURCE_RETRY" }.orEmpty(), resetSource = item.resetSource)
        is Item.TurnEnd -> FailureView(item.kind, item.provider, item.text, agent, onRescue = onRescue, resume = resume, onResumeSetting = onResumeSetting,
            resetsAt = item.resetsAt.takeIf { current }.orEmpty(), resetSource = item.resetSource)
        is Item.TurnSum -> TurnSumLine(item, pad, onChanges)
        is Item.Controlled -> {
            // 工单 #284: the owner sees their agent did it, and when, not a session gone quiet.
            val at = instantOrNull(item.ts)
            val what = if (item.archived) t("${item.name}, your agent, archived this session for you.", "你的 Agent ${item.name} 代你归档了这个会话。")
            else t("${item.name}, your agent, stopped this session for you.", "你的 Agent ${item.name} 代你停下了这个会话。")
            NotePill(if (at != null) "$what · ${agoText(at, Instant.now())}" else what, pad)
        }
        is Item.Compacted -> NotePill(compactedNote(), pad)
        is Item.DshRuns -> NotePill(dshRunsNote(item.inDesktop), pad)
        is Item.Rollback -> NotePill(
            t("Rolled back to turn ${item.turn}: turns ${item.turn + 1} to ${item.lastTurn} above were discarded.", "已回滚到第 ${item.turn} 轮：上面第 ${item.turn + 1}–${item.lastTurn} 轮已丢弃。"),
            pad,
        )
        is Item.Rescued -> {
            val r = item.info
            Box(pad.fillMaxWidth().aideCard()) {
                Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    val src = r.fromTitle.ifEmpty { r.fromSessionId.take(12) }
                    Text(
                        t("Rescued from “$src” · ${r.recoveredTurns} turn(s) recovered", "已从「$src」救援恢复 · 提取了 ${r.recoveredTurns} 轮上下文"),
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = Positive,
                    )
                    if (r.modifiedFiles.isNotEmpty()) {
                        Text(
                            t("Modified files: ${r.modifiedFiles.joinToString(", ")}", "已改动文件：${r.modifiedFiles.joinToString("、")}"),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (r.recoveredItems.isNotEmpty()) {
                        Text(
                            t("Recovered: ${r.recoveredItems.joinToString(", ")}", "已恢复：${r.recoveredItems.joinToString("、")}"),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (r.missingItems.isNotEmpty()) {
                        Text(
                            t("Missing: ${r.missingItems.joinToString(", ")}", "未恢复：${r.missingItems.joinToString("、")}"),
                            style = MaterialTheme.typography.labelSmall,
                            color = Warning,
                        )
                    }
                }
            }
        }
        is Item.Woken -> WokenLine(item, pad)
        is Item.Stopped -> Column(
            pad.fillMaxWidth().clip(RoundedCornerShape(Radius.Md)).background(aide.orangeSubtle).padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(backgroundStoppedTitle(), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, color = Warning)
            Text(backgroundStoppedLine(item.info.tasks, item.info.reason), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface)
        }
        is Item.Warmup -> {
            val w = item.info
            val kind = if (w.auto) t("Auto cache warmup", "自动缓存预热") else t("Cache warmup", "手动缓存预热")
            val detail = when {
                w.error.isNotEmpty() -> t("failed: ${w.error}", "失败：${w.error}")
                w.hit -> t("hit (${tokensText(w.usage?.cacheReadTokens ?: 0)} read)", "命中（读取 ${tokensText(w.usage?.cacheReadTokens ?: 0)}）")
                else -> t("done", "完成")
            }
            NotePill("$kind · $detail", pad, icon = if (w.error.isEmpty()) AideIcons.Bolt else null, warn = w.error.isNotEmpty())
        }
    }
}

/** What a turn came to (#325), in one quiet line: how long it went, and the files it changed, which a tap shows. */
@Composable
private fun TurnSumLine(item: Item.TurnSum, pad: Modifier, onChanges: ((Int) -> Unit)?) {
    val open = onChanges?.takeIf { item.files > 0 }?.let { o -> { o(item.turn) } }
    Row(
        pad.then(if (open != null) Modifier.clip(RoundedCornerShape(Radius.Md)).clickable(onClickLabel = t("See what this turn changed", "看这一轮改了什么"), onClick = open) else Modifier)
            .heightIn(min = 32.dp).padding(horizontal = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        val style = MaterialTheme.typography.bodySmall
        val quiet = MaterialTheme.colorScheme.onSurfaceVariant
        val files = if (item.files > 0) t("${item.files} ${if (item.files == 1) "file" else "files"} changed", "改了 ${item.files} 个文件") else null
        Text(listOfNotNull(item.took?.let { t("Took ${tookText(it)}", "用时 ${tookText(it)}") }, files).joinToString(" · "), style = style, color = quiet)
        if (item.files > 0 && item.insertions > 0) Text("+${item.insertions}", style = style, color = aide.greenText)
        if (item.files > 0 && item.deletions > 0) Text("−${item.deletions}", style = style, color = aide.redText)
        if (open != null) Chevron()
    }
}

/**
 * Under a finished turn's reply (工单 #248, after hermesh #144 / #147): the files and pages it handed over as tags (a page
 * opens in the browser; a file's path is copied, the phone having no changes to open it in), then Copy (the whole
 * reply) and Copy Turn (the question with it).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun TurnFoot(turn: TurnText, say: (String) -> Unit) {
    val context = LocalContext.current
    val uri = LocalUriHandler.current
    val handed = remember(turn.reply) { replyDeliverables(turn.reply) }
    fun copy(label: String, text: String, done: String) {
        copyText(context, label, text)
        say(done)
    }
    if (handed.isNotEmpty()) {
        val what = t("Files and links this turn handed over", "这一轮交付的文件和链接")
        FlowRow(Modifier.padding(top = 6.dp).semantics { contentDescription = what }, horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            handed.forEach { d ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    DeliverableTag(d) {
                        if (d.kind == Deliverable.Kind.LINK) runCatching { uri.openUri(d.target) }.onFailure { say(t("Couldn't open the link.", "无法打开这个链接。")) }
                        else copy("path", d.target, t("Path copied: ${d.target}", "已拷贝路径：${d.target}"))
                    }
                    // A page can be seen rendered too (工单 #295).
                    if (d.kind == Deliverable.Kind.FILE && deliverableFile(d.target) == "page") PagePreviewButton(d.target, d.label)
                }
            }
        }
    }
}

private fun copyText(context: Context, label: String, text: String) {
    (context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager)?.setPrimaryClip(ClipData.newPlainText(label, text))
}

/**
 * A message's actions on a long press (所有者 2026-12-16: 「收进长按菜单吧」): the menu where the finger is, a tick of
 * the phone as it opens; for TalkBack, the long-click action by its label. An entry closes the menu as it acts.
 */
@Composable
private fun PressMenu(label: String, entries: List<MenuEntry>, modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    var open by remember { mutableStateOf(false) }
    var at by remember { mutableStateOf(Offset.Zero) }
    val haptic = LocalHapticFeedback.current
    Box(
        modifier
            .pointerInput(Unit) { detectTapGestures(onLongPress = { haptic.performHapticFeedback(HapticFeedbackType.LongPress); at = it; open = true }) }
            .semantics { onLongClick(label) { at = Offset.Zero; open = true; true } },
    ) {
        content()
        Box(Modifier.offset { IntOffset(at.x.toInt(), at.y.toInt()) }.size(1.dp)) {
            IosMenu(open, { open = false }, entries.map { e -> e.copy(onClick = { open = false; e.onClick() }) })
        }
    }
}

/** A message's words to select a part of, in a sheet (what a long press did before it opened the menu); onQuote: what it can be quoted by. */
@Composable
private fun SelectTextSheet(text: String, markdown: Boolean, onQuote: ((String) -> Unit)? = null, close: () -> Unit) {
    IosSheet(close, title = t("Select Text", "选择文字")) {
        Box(Modifier.fillMaxWidth().heightIn(max = 520.dp).verticalScroll(rememberScrollState()).padding(start = 20.dp, end = 20.dp, bottom = 28.dp)) {
            if (markdown) CompositionLocalProvider(LocalFound provides null) {
                if (onQuote == null) MarkdownText(text) else QuoteSelection({ onQuote(it); close() }) { MarkdownText(text) }
            } else SelectionContainer { Text(text, style = MaterialTheme.typography.bodyLarge) }
        }
    }
}

/** One deliverable's tag: what kind it is, its name (a file's in monospace), and that it opens. Control-sized: the control radius, not a status pill's (#106 稿). */
@Composable
private fun DeliverableTag(d: Deliverable, onClick: () -> Unit) {
    val file = d.kind == Deliverable.Kind.FILE
    // A line icon, as everywhere else, not a typed glyph (工单 #288 #39): a link, a folder for a package, else a file.
    val mark = if (!file) AideIcons.Link else when (deliverableFile(d.target)) { "package" -> AideIcons.Folder; else -> AideIcons.File }
    Surface(
        color = aide.card,
        shape = RoundedCornerShape(Radius.Inner),
        modifier = Modifier.widthIn(max = 260.dp).border(1.dp, aide.cardEdge, RoundedCornerShape(Radius.Inner)).dimPress(onClick = onClick),
    ) {
        Row(Modifier.padding(horizontal = 9.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Icon(mark, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.primary)
            Text(
                d.label, maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.labelMedium.let { if (file) it.copy(fontFamily = FontFamily.Monospace) else it },
            )
        }
    }
}

private fun workspaceKind(k: String) = when (k) {
    "tool" -> t("tool", "工具")
    "permission" -> t("permission", "权限")
    "info" -> t("information", "信息")
    "system_change" -> t("system change", "系统变更")
    else -> k
}

private fun workspaceStatus(s: String) = when (s) {
    "pending" -> t("pending", "待批")
    "approved" -> t("approved", "已批准")
    "rejected" -> t("rejected", "已拒绝")
    "provisioned" -> t("provisioned", "已就位")
    "confirmed" -> t("confirmed", "已确认")
    else -> s
}

private fun resolutionText(r: String) = when (r) {
    "QUESTION_RESOLUTION_ANSWERED" -> t("answered", "已回答")
    "QUESTION_RESOLUTION_DECLINED" -> t("declined", "已拒绝")
    else -> r.removePrefix("QUESTION_RESOLUTION_").lowercase()
}

/**
 * Fluent error card (工单 #105 / #106, #211): 16dp card with 3dp red left bar, clear headline + advice,
 * raw provider message collapsed under Details, and optional one-click Rescue button.
 */
@Composable
private fun FailureView(
    kind: String, provider: String, raw: String, agent: String, onRescue: (() -> Unit)? = null,
    resetsAt: String = "", resetSource: String = "", resume: ResumeLine? = null, onResumeSetting: () -> Unit = {},
) {
    var open by remember { mutableStateOf(false) }
    val turn by animateFloatAsState(if (open) 90f else 0f, tween(Motion.Short, easing = Motion.EaseOut), label = "chevron")
    val who = agent.ifEmpty { t("The agent", "agent") }
    // The red bar runs the card's whole height, however long the card grows (工单 #288 #38): drawn behind, not a box of its own.
    val bar = aide.red
    Row(Modifier.padding(horizontal = 12.dp).fillMaxWidth().aideCard().heightIn(min = 56.dp).drawBehind { drawRect(bar, size = androidx.compose.ui.geometry.Size(3.dp.toPx(), size.height)) }) {
        Column(Modifier.weight(1f).padding(start = 15.dp, end = 12.dp, top = 10.dp, bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(failureHeadline(kind, who, provider), color = aide.redText, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            failureAdvice(kind, who, provider).takeIf { it.isNotEmpty() && (toldApart(kind) || raw.isNotBlank()) }?.let {
                Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            // When it can be tried again, and the resume after its quota (工单 #293): an estimate in italics, said to be one.
            resetLine(kind, resetsAt, resetSource, Instant.now())?.let { line ->
                Text(
                    line.text, style = MaterialTheme.typography.bodySmall,
                    fontWeight = if (line.estimate) FontWeight.Normal else FontWeight.SemiBold,
                    fontStyle = if (line.estimate) FontStyle.Italic else FontStyle.Normal,
                    color = if (line.estimate) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onSurface,
                )
                if (line.estimate) Text(estimateHint(who), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            // Off: the way to its switch beside it, as the desktop's (所有者 2026-12-18 裁定).
            resume?.let { r ->
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(r.text, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    if (!r.scheduled) Text(
                        resumeSettings(), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.clip(RoundedCornerShape(Radius.Sm)).clickable(role = Role.Button, onClick = onResumeSetting).padding(vertical = 4.dp),
                    )
                }
            }
            if (onRescue != null) {
                Row(Modifier.padding(top = 2.dp)) {
                    TintedButton(onClick = onRescue, contentPadding = PaddingValues(horizontal = 12.dp, vertical = 5.dp)) {
                        Text(t("Rescue Session", "救援恢复"))
                    }
                }
            }
            if (raw.isNotBlank()) {
                Row(
                    Modifier.clip(RoundedCornerShape(Radius.Sm)).clickable(onClickLabel = if (open) t("Collapse", "收起") else t("Expand", "展开")) { open = !open }
                        .semantics { stateDescription = if (open) t("Expanded", "已展开") else t("Collapsed", "已收起") }
                        .padding(vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(t("Details", "详情"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.SemiBold)
                    Icon(AideIcons.ChevronRight, null, Modifier.size(16.dp).graphicsLayer { rotationZ = turn }, tint = MaterialTheme.colorScheme.primary)
                }
                Reveal(open) {
                    Surface(color = aide.inset, shape = RoundedCornerShape(Radius.Sm)) {
                        SelectionContainer {
                            Text(raw, Modifier.fillMaxWidth().padding(8.dp), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
            }
        }
    }
}

/** A tool's kind as an icon: a shell, a file, else a wrench. */
private fun toolIcon(name: String) = when {
    name.contains("bash", true) || name.contains("shell", true) || name.contains("command", true) -> AideIcons.Terminal
    listOf("read", "edit", "write", "glob", "grep", "file").any { name.contains(it, true) } -> AideIcons.File
    else -> AideIcons.Wrench
}

@Composable
private fun ToolsView(item: Item.Tools) {
    var open by remember { mutableStateOf(false) }
    val turn by animateFloatAsState(if (open) 90f else 0f, tween(Motion.Short, easing = Motion.EaseOut), label = "chevron")
    val groupTrace = item.calls.firstNotNullOfOrNull { autoAllowTraceLabel(it.reason) }
    // One quiet row until opened, as on the desktop (所有者 2026-12-16): a small chip as wide as its words, "使用了 10 个工具",
    // the calls folding out under it into a card as wide as the page. The agent's kind word ("other") is never a name.
    val first = item.calls.first()
    val single = item.calls.size == 1 && !first.unnamed
    Surface(
        color = aide.card, shape = RoundedCornerShape(Radius.Md),
        modifier = Modifier.padding(horizontal = 12.dp).then(if (open) Modifier.fillMaxWidth() else Modifier)
            .clip(RoundedCornerShape(Radius.Md)).border(1.dp, aide.cardEdge, RoundedCornerShape(Radius.Md))
            .clickable(onClickLabel = if (open) t("Collapse", "收起") else t("Expand", "展开")) { open = !open }
            .semantics { stateDescription = if (open) t("Expanded", "已展开") else t("Collapsed", "已收起") },
    ) {
        Column(Modifier.padding(horizontal = 10.dp, vertical = 7.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(toolIcon(item.calls.last().let { if (it.unnamed) it.kind else it.name }), null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Spacer(Modifier.width(6.dp))
                Box(if (open) Modifier.weight(1f) else Modifier.weight(1f, fill = false)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (single && first.line.isNotEmpty()) {
                            Text(first.name, style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.Medium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            Text(" · ", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            Text(first.line, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        } else {
                            Text(
                                if (single) first.name else stepSummary(item.calls, t("en", "zh") == "zh"),
                                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
                if (item.calls.any { it.unknown }) {
                    HSpace(6)
                    Text(t("Result unknown", "结果未知"), style = MaterialTheme.typography.labelSmall, color = Warning, maxLines = 1)
                }
                if (groupTrace != null) {
                    HSpace(6)
                    Text(groupTrace, style = MaterialTheme.typography.labelSmall, color = Positive, maxLines = 1)
                }
                HSpace(4)
                Icon(AideIcons.ChevronRight, null, Modifier.size(16.dp).graphicsLayer { rotationZ = turn }, tint = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            Reveal(open) {
                Column(Modifier.padding(top = 6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    item.calls.forEach { c ->
                        Hairline()
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(if (c.unnamed) stepSummary(listOf(c), t("en", "zh") == "zh") else c.name, style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.SemiBold)
                            if (c.line.isNotEmpty()) {
                                Text(" · ", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                Text(c.line, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis)
                            }
                        }
                        autoAllowTraceLabel(c.reason)?.let { trace ->
                            Text(trace, style = MaterialTheme.typography.labelSmall, color = Positive)
                        }
                        // The raw arguments, under the line, when the line is not all they say (#37), in the same block as the result.
                        if (c.summary.isNotBlank() && c.summary != c.line) {
                            Surface(color = aide.fill2, shape = RoundedCornerShape(Radius.Sm)) {
                                Text(
                                    c.summary, Modifier.fillMaxWidth().padding(8.dp), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 8, overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                        c.result?.let {
                            Surface(color = aide.fill2, shape = RoundedCornerShape(Radius.Sm)) {
                                Text(
                                    it, Modifier.fillMaxWidth().padding(8.dp), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
                                    color = if (c.isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 12, overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

/** How long a session that came by itself takes no tap on its question: one meant for the page before. */
private const val SETTLE_MS = 1_000L

/**
 * The agent's question, each item with its options or a field, answered or left to the agent. takes: whether it takes
 * taps yet; answered: once it is, whether the page goes on to another session.
 */
@Composable
private fun QuestionPanel(model: AppModel, s: Session, q: Question, takes: Boolean, answered: () -> Boolean) {
    // Kept through a rotation or a switch to dark (工单 #297 #42); a secret typed is not.
    val chosen = rememberSaveable(q.questionId, saver = chosenSaver) { mutableStateMapOf<String, Set<String>>() }
    val typed = rememberSaveable(q.questionId, saver = typedSaver(q.items.filter { it.secret }.map { it.id }.toSet())) { mutableStateMapOf<String, String>() }
    var busy by remember(q.questionId) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    // Over the page as a sheet would be (the grouped background, a hairline on top): the question, its options as an
    // inset group with a tick on the picked, a field for its own answer, the buttons under them.
    Column(Modifier.imePadding().background(aide.grouped).then(if (takes) Modifier else Modifier.pointerInput(Unit) {
        awaitPointerEventScope { while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() } }
    })) {
        Hairline()
        // At most half the screen's height (工单 #288), so on a short screen the talk above still shows.
        val most = minOf(420, LocalConfiguration.current.screenHeightDp / 2).dp
        Column(Modifier.fillMaxWidth().heightIn(max = most).verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(t("${agentTitle(s.agent)} asks", "${agentTitle(s.agent)} 在问"), style = MaterialTheme.typography.labelLarge, color = Warning)
            q.items.forEach { item ->
                if (item.header.isNotEmpty()) Text(item.header, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(item.text, style = MaterialTheme.typography.titleMedium)
                GroupRows(item.options) { o ->
                    val on = o.label in chosen[item.id].orEmpty()
                    CheckRow(o.label, on, sub = o.description) { chosen[item.id] = choose(item, chosen[item.id].orEmpty(), o.label) }
                }
                if (item.options.isEmpty() || item.allowOther) {
                    IosField(
                        value = typed[item.id].orEmpty(), onValueChange = { typed[item.id] = it },
                        label = if (item.options.isEmpty()) t("Answer", "回答") else t("Other", "其他"), singleLine = false,
                        visualTransformation = if (item.secret) PasswordVisualTransformation() else androidx.compose.ui.text.input.VisualTransformation.None,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
            val answers = buildAnswers(q.items, chosen, typed)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                FilledButton(onClick = {
                    busy = true
                    scope.launch { model.answer(s, answers ?: return@launch, decline = false, answered); busy = false }
                }, enabled = answers != null && !busy, large = true, modifier = Modifier.weight(1f)) { Text(t("Answer", "回答")) }
                PlainButton(onClick = {
                    busy = true
                    scope.launch { model.answer(s, emptyList(), decline = true, answered); busy = false }
                }, enabled = !busy) { Text(t("Let it decide", "让它自己决定")) }
            }
        }
    }
}

/** A question's picked options by item, as the saved state keeps them (工单 #297 #42). */
internal val chosenSaver = mapSaver<SnapshotStateMap<String, Set<String>>>(
    save = { m -> m.mapValues { ArrayList(it.value) } },
    restore = { saved -> mutableStateMapOf<String, Set<String>>().apply { saved.forEach { (k, v) -> put(k, (v as List<*>).filterIsInstance<String>().toSet()) } } },
)

/** A question's typed answers by item, as the saved state keeps them, but for the secret ones (工单 #297 #42). */
internal fun typedSaver(secret: Set<String>) = mapSaver<SnapshotStateMap<String, String>>(
    save = { m -> m.filterKeys { it !in secret } },
    restore = { saved -> mutableStateMapOf<String, String>().apply { saved.forEach { (k, v) -> put(k, v as String) } } },
)

/** The files that went with a message (工单 #143): a picture as its thumbnail (from the machine when sent from elsewhere, 工单 #156), any other by name. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SentFiles(files: List<AttachmentInfo>) {
    FlowRow(Modifier.widthIn(max = 320.dp).padding(bottom = 4.dp), horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.End), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        for (f in files) {
            val kind = attachKind(PendingFile(f.name, f.mediaType, f.size))
            Box(Modifier.heightIn(min = 52.dp).clip(RoundedCornerShape(Radius.Tile)).background(aide.fill2)) {
                if (kind != AttachKind.IMAGE || !SentPicture(f.sha256, f.name, f.size)) Column(Modifier.widthIn(max = 200.dp).padding(horizontal = 10.dp, vertical = 8.dp)) {
                    Text(f.name, style = IosType.Caption, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text("${kindWord(kind)} · ${sizeText(f.size)}", style = IosType.Micro, color = aide.faint, maxLines = 1)
                }
            }
        }
    }
}

/** A short screen (a phone on its side, a small window): under 520dp tall (工单 #288). */
@Composable
internal fun shortScreen(): Boolean = LocalConfiguration.current.screenHeightDp < 520
