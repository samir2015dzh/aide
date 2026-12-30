package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.AntigravitySearchHitEntry
import io.aide.android.api.AntigravitySession
import io.aide.android.api.AntigravitySessionEntry
import io.aide.android.api.AntigravitySessionStats
import io.aide.android.api.ApiError
import io.aide.android.api.ClaudeSession
import io.aide.android.api.ClaudeSessionEntry
import io.aide.android.api.DSHSessionEntry
import io.aide.android.api.ReadClaudeSessionResponse
import io.aide.android.api.SessionEvent
import io.aide.android.model.humanError
import io.aide.android.model.AppModel
import io.aide.android.model.Bot
import io.aide.android.model.Item
import io.aide.android.model.Transcript
import io.aide.android.model.agentTitle
import io.aide.android.model.modelTitle
import io.aide.android.model.tokensText
import java.util.Locale
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

// A coding agent's own sessions (工单 #76, #207, #208), as on the desktop: those it has in its own app on its machine —
// DSH's in DSH, Claude Code's in the Claude desktop app, Antigravity's local archives — on its bot page under its
// conversations (#67: title, state, last activity, the archived apart), each opening over it.

/** One of its own sessions, as its app keeps it. */
sealed interface OwnEntry {
    val id: String
    val title: String
    val archived: Boolean
    val lost: Boolean
    data class Dsh(val entry: DSHSessionEntry) : OwnEntry {
        override val id get() = entry.session.sessionId
        override val title get() = entry.session.title.ifEmpty { entry.session.sessionId }
        override val archived get() = entry.session.archived
        override val lost get() = entry.lost
    }
    data class Claude(val entry: ClaudeSessionEntry) : OwnEntry {
        override val id get() = entry.session.sessionId
        override val title get() = entry.session.title.ifEmpty { entry.session.sessionId }
        override val archived get() = entry.session.archived
        override val lost get() = entry.lost
    }
    data class Agy(val entry: AntigravitySessionEntry, override val lost: Boolean = false) : OwnEntry {
        override val id get() = entry.session.sessionId
        override val title get() = entry.session.title.ifEmpty { entry.session.sessionId }
        override val archived get() = false
    }
}

/** Which agents' own sessions Aide reads. */
fun readsOwn(agent: String): Boolean = agent == "deepseek" || agent == "claude" || agent == "antigravity"

fun claudeStatusText(s: ClaudeSession): String = when (s.status) {
    "completed" -> t("Completed", "已完成")
    "blocked" -> t("Waiting for you", "等你处理")
    else -> s.status
}

/** Its own sessions on its machine, read again every 15 s while its page is open. */
class OwnSessions {
    var entries by mutableStateOf<List<OwnEntry>?>(null)
    var lost by mutableStateOf(false)
    var error by mutableStateOf<String?>(null)
    /** Where its app's data was read on that machine (DSH's home, the Claude app's index folders, Antigravity's folder), "" when none. */
    var readFrom by mutableStateOf("")
    var showArchived by mutableStateOf(false)
    /** Folded open on its page; kept on this phone. */
    var open by mutableStateOf(false)
}

@Composable
fun rememberOwnSessions(model: AppModel, b: Bot): OwnSessions {
    val own = remember(b.key) { OwnSessions().also { it.open = model.ownShown(b.key) } }
    LaunchedEffect(b.key) {
        if (!readsOwn(b.agent)) return@LaunchedEffect
        while (true) {
            model.awaitForegroundActive()
            try {
                val api = model.api
                when {
                    api != null && b.agent == "deepseek" -> {
                        val r = api.listDSHSessions()
                        own.entries = r.sessions.filter { it.machineId == b.machineId }.map { OwnEntry.Dsh(it) }
                        own.lost = r.unreachable.any { it.machineId == b.machineId }
                        own.readFrom = r.bridges.firstOrNull { it.machineId == b.machineId }?.dshHome.orEmpty()
                    }
                    api != null && b.agent == "antigravity" -> {
                        val r = api.listAntigravitySessions(b.machineId)
                        val machineLost = r.unreachable.any { it.machineId == b.machineId }
                        own.entries = r.sessions.filter { it.machineId.isEmpty() || it.machineId == b.machineId }.map { OwnEntry.Agy(it, lost = machineLost) }
                        own.lost = machineLost
                        own.readFrom = r.folders.firstOrNull { it.machineId.isEmpty() || it.machineId == b.machineId }?.folder.orEmpty()
                    }
                    api != null -> {
                        val r = api.listClaudeSessions()
                        own.entries = r.sessions.filter { it.machineId == b.machineId }.map { OwnEntry.Claude(it) }
                        own.lost = r.unreachable.any { it.machineId == b.machineId }
                        own.readFrom = r.indexes.firstOrNull { it.machineId == b.machineId }?.indexes.orEmpty().joinToString(", ")
                    }
                }
                own.error = null
            } catch (e: ApiError) {
                own.error = humanError(e)
            }
            delay(15_000)
        }
    }
    return own
}

/**
 * The place on its page: a heading with its count that folds open to a plain line of what it is (or that Aide can't
 * read it), the rows, the archived apart. Folded, it still says that they could not be read.
 */
fun LazyListScope.ownSessionItems(
    own: OwnSessions,
    b: Bot,
    machineName: String,
    open: (OwnEntry) -> Unit,
    model: AppModel? = null,
    openSearchHit: (AntigravitySearchHitEntry) -> Unit = {},
) {
    val app = agentTitle(b.agent)
    val list = own.entries.orEmpty()
    val shown = list.filter { !it.archived }
    val archived = list.filter { it.archived }
    item(key = "own") {
        FoldHeading(
            t("Its own sessions", "它自己的会话"), if (readsOwn(b.agent) && own.entries != null) shown.size else null, own.open, Modifier.itemMotion(this),
            warn = when { own.lost -> t("lost", "失联"); own.error != null -> t("couldn’t be read", "没读到"); else -> null },
        ) { own.open = !own.open; model?.showOwn(b.key, own.open) }
    }
    if (!own.open) return
    item(key = "own-note") {
        Column(Modifier.itemMotion(this).fillMaxWidth().padding(bottom = 6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            val note = when {
                !readsOwn(b.agent) -> t("Aide can't read the sessions $app has in its own app yet.", "Aide 还读不到 $app 在它自己应用里开的会话。")
                b.agent == "deepseek" -> t("Opened in DSH itself (or by another tool), not by Aide. Read only until you take one over.", "在 DSH 里开的（或经其他工具派的），不是 Aide 开的。默认只读，开启「接管」后可以发消息。")
                b.agent == "antigravity" -> t("Antigravity sessions archived locally on this machine, with full turns, tool calls, and token stats. Read only.", "这台机器本地归档的 Antigravity 会话，含完整轮次、工具调用与细账统计。只读。")
                else -> t("Claude Code sessions the Claude desktop app has on this machine, not started by Aide. Read only.", "Claude 桌面应用在这台机器上的 Claude Code 会话，不是 Aide 开的。只读。")
            }
            Text(note, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp))
            if (b.agent == "antigravity" && model != null) {
                AntigravitySearchPanel(model, b.machineId, openSearchHit)
            }
            own.error?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 16.dp)) }
            if (own.lost) Text(
                if (list.isNotEmpty()) t("$machineName is lost: these are as last read.", "$machineName 失联：下面是最后一次读到的会话。") else t("$machineName doesn’t answer.", "$machineName 没有响应。"),
                style = MaterialTheme.typography.bodySmall, color = Warning, modifier = Modifier.padding(horizontal = 16.dp),
            )
            if (own.entries != null && list.isEmpty()) Text(
                t("No sessions of $app's own here.", "这里没有 $app 自己的会话。") + if (own.readFrom.isNotEmpty()) t(" Read from on $machineName: ${own.readFrom}", " $machineName 上读取的目录：${own.readFrom}") else "",
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp),
            )
        }
    }
    fun rows(kind: String, of: List<OwnEntry>) = of.forEachIndexed { i, e ->
        item(key = "$kind-${e.id}", contentType = "own") { Box(Modifier.itemMotion(this).groupRow(i, of.size, inset = 38.dp)) { OwnRow(e) { open(e) } } }
    }
    rows("own", shown)
    if (archived.isEmpty()) return
    item(key = "own-arch") {
        Fold(if (own.showArchived) t("Hide archived", "收起已归档") else t("Archived (${archived.size})", "已归档（${archived.size}）"), own.showArchived, Modifier.itemMotion(this)) { own.showArchived = !own.showArchived }
    }
    if (own.showArchived) rows("owna", archived)
}

/** Cross-session search across Antigravity sessions (#208) with scope chips (All / Text / Code). */
@Composable
internal fun AntigravitySearchPanel(
    model: AppModel,
    machineId: String,
    openHit: (AntigravitySearchHitEntry) -> Unit,
) {
    val co = rememberCoroutineScope()
    var expanded by rememberSaveable(machineId) { mutableStateOf(false) }
    var query by rememberSaveable(machineId) { mutableStateOf("") }
    var scope by rememberSaveable(machineId) { mutableStateOf("all") }
    var hits by remember { mutableStateOf<List<AntigravitySearchHitEntry>?>(null) }
    var searching by remember { mutableStateOf(false) }
    var searchErr by remember { mutableStateOf<String?>(null) }

    if (!expanded) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 2.dp)) {
            TintedButton(onClick = { expanded = true }) {
                Text(t("Search Antigravity sessions", "跨会话搜索"))
            }
        }
        return
    }

    suspend fun runSearch(q: String, sc: String) {
        if (q.isBlank()) {
            hits = null
            searchErr = null
            searching = false
            return
        }
        val api = model.api ?: return
        searching = true
        searchErr = null
        try {
            val res = api.searchAntigravitySessions(query = q.trim(), machineId = machineId, scope = sc)
            hits = res.hits
        } catch (e: ApiError) {
            searchErr = humanError(e)
        } finally {
            searching = false
        }
    }

    LaunchedEffect(query.trim(), scope) {
        val q = query.trim()
        if (q.isEmpty()) {
            hits = null
            searchErr = null
        } else {
            runSearch(q, scope)
        }
    }

    val scopes = listOf(
        "all" to t("All", "全部"),
        "text" to t("Text", "正文"),
        "code" to t("Code", "代码"),
    )
    Column(Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            IosField(
                value = query,
                onValueChange = { query = it },
                placeholder = t("Search across sessions…", "跨会话搜索…"),
                modifier = Modifier.weight(1f),
            )
            TintedButton(onClick = { co.launch { runSearch(query, scope) } }, enabled = query.isNotBlank() && !searching) {
                Text(if (searching) t("Searching…", "搜索中…") else t("Search", "搜索"))
            }
            PlainButton(onClick = { query = ""; hits = null; searchErr = null; expanded = false }) {
                Text(t("Close", "收起"))
            }
        }
        Segmented(scopes, scope, Modifier.fillMaxWidth()) { scope = it }
        searchErr?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 4.dp)) }
        hits?.let { found ->
            if (found.isEmpty() && !searching) {
                Text(t("No matching turns found.", "没有搜到匹配内容。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 4.dp))
            } else if (found.isNotEmpty()) {
                GroupRows(found) { item ->
                    val h = item.hit
                    Column(
                        Modifier.fillMaxWidth().rowPress { openHit(item) }.padding(horizontal = 14.dp, vertical = 10.dp),
                        verticalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(h.title.ifEmpty { h.sessionId }, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                            if (h.turn > 0) {
                                HSpace(6)
                                StatusPill(t("Turn ${h.turn}", "第 ${h.turn} 轮"), Tone.Live)
                            }
                        }
                        if (h.snippet.isNotEmpty()) {
                            Text(h.snippet, style = MaterialTheme.typography.bodySmall, fontFamily = if (h.kind == "code" || h.kind == "tool") FontFamily.Monospace else FontFamily.Default, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        }
                    }
                }
            }
        }
    }
}

private fun agySummaryLine(s: AntigravitySession): String {
    val unreadErr = if (s.error.isNotEmpty() && s.source.isEmpty()) t("Unreadable", "无法读取") else ""
    val turnsText = if (s.turns > 0) t("${s.turns} turns", "${s.turns} 轮") else ""
    val toolsText = if (s.toolCalls > 0) t("${s.toolCalls} tools", "${s.toolCalls} 次工具") else ""
    val errText = if (s.errorCount > 0) t("${s.errorCount} errors", "${s.errorCount} 个错误") else ""
    return listOf(
        unreadErr,
        turnsText,
        toolsText,
        errText,
        s.model,
        relativeTime(s.lastActivityAt.ifEmpty { s.createdAt }),
        folder(s.cwd),
    ).filter { it.isNotEmpty() }.joinToString(" · ")
}

@Composable
private fun OwnRow(e: OwnEntry, onClick: () -> Unit) {
    Row(Modifier.fillMaxWidth().rowPress(onClick).padding(start = 16.dp, end = 12.dp, top = 10.dp, bottom = 10.dp), verticalAlignment = Alignment.CenterVertically) {
        when (e) {
            is OwnEntry.Dsh -> DSHDot(e.entry.session, e.lost)
            is OwnEntry.Claude -> if (e.lost) Box(Modifier.size(10.dp).border(1.5.dp, MaterialTheme.colorScheme.outlineVariant, CircleShape)) else Box(Modifier.size(10.dp).background(MaterialTheme.colorScheme.outlineVariant, CircleShape))
            is OwnEntry.Agy -> {
                val hasErr = e.entry.session.error.isNotEmpty() || e.entry.session.errorCount > 0
                val dotColor = if (hasErr) aide.red else aide.accent
                if (e.lost) Box(Modifier.size(10.dp).border(1.5.dp, dotColor, CircleShape))
                else Box(Modifier.size(10.dp).background(dotColor, CircleShape))
            }
        }
        HSpace(12)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(e.title, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val line = when (e) {
                is OwnEntry.Dsh -> listOf(dshEntryStateText(e.entry), relativeTime(e.entry.session.lastActivityAt), folder(e.entry.session.cwd)).filter { it.isNotEmpty() }.joinToString(" · ")
                is OwnEntry.Claude -> listOf(claudeStatusText(e.entry.session), relativeTime(e.entry.session.lastActivityAt), e.entry.session.repo.ifEmpty { folder(e.entry.session.cwd) }).filter { it.isNotEmpty() }.joinToString(" · ")
                is OwnEntry.Agy -> agySummaryLine(e.entry.session)
            }
            Text(line, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Chevron()
    }
}

private fun folder(cwd: String): String = cwd.split('/', '\\').lastOrNull { it.isNotEmpty() }.orEmpty()

/** Find index in transcript items matching a target eventSeq or 1-based turn (#208 jump-to-turn). */
internal fun findJumpIndex(items: List<Item>, targetTurn: Int, targetSeq: Long): Int {
    if (items.isEmpty()) return -1
    if (targetSeq > 0) {
        val exact = items.indexOfFirst { it.key == "e$targetSeq" }
        if (exact >= 0) return exact
    }
    if (targetTurn > 0) {
        val byTurn = items.indexOfFirst { it is Item.User && it.turn == targetTurn }
        if (byTurn >= 0) return byTurn
        var seenUsers = 0
        items.forEachIndexed { idx, it ->
            if (it is Item.User) {
                seenUsers++
                if (seenUsers == targetTurn) return idx
            }
        }
    }
    return -1
}

/** One of Antigravity's local archived sessions (#207, #208), showing full turns, tools, errors, #180-B diagnostics, and stats. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AntigravitySessionPage(
    model: AppModel,
    entry: AntigravitySessionEntry,
    initialTurn: Int = 0,
    initialSeq: Long = 0,
    back: () -> Unit,
) {
    val world by model.world.collectAsState()
    var session by remember(entry) { mutableStateOf(entry.session) }
    var events by remember(entry) { mutableStateOf<List<SessionEvent>>(emptyList()) }
    var stats by remember(entry) { mutableStateOf<AntigravitySessionStats?>(null) }
    var more by remember(entry) { mutableStateOf(false) }
    var loading by remember(entry) { mutableStateOf(true) }
    var error by remember(entry) { mutableStateOf(entry.session.error.ifEmpty { null }) }
    var showStats by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()

    suspend fun read(before: Long) {
        try {
            val r = model.api?.readAntigravitySession(entry.machineId, entry.session.sessionId, beforeSeq = before) ?: return
            if (r.session.sessionId.isNotEmpty()) session = r.session
            events = if (before > 0) r.events + events else r.events
            more = r.hasMoreBefore
            if (r.stats != null) stats = r.stats
            error = r.session.error.ifEmpty { null }
        } catch (e: ApiError) {
            error = humanError(e)
        }
        loading = false
    }

    LaunchedEffect(entry) { read(0) }
    val items = remember(events) { Transcript().also { t -> events.forEach(t::add) }.items() }
    val unreadable = error != null || (session.source.isEmpty() && events.isEmpty())
    val headerCount = (if (unreadable) 1 else 0) + (if (more) 1 else 0)
    // Opened at its end, or at a search hit (工单 #241: the end then followed only once the owner is back at it).
    val jumping = initialTurn > 0 || initialSeq > 0
    val follow = rememberFollowEnd(list, remember(items) { messageKeys(items) }, startAtEnd = !jumping)
    LaunchedEffect(items.lastOrNull()?.key, initialTurn, initialSeq) {
        if (items.isEmpty() || !jumping) return@LaunchedEffect
        val idx = findJumpIndex(items, initialTurn, initialSeq)
        if (idx >= 0) {
            follow.hold()
            list.scrollToItem(headerCount + idx)
        } else {
            follow.toEnd()
        }
    }

    if (showStats) {
        AntigravityStatsSheet(stats = stats, loading = loading, error = error) { showStats = false }
    }

    Scaffold(
        snackbarHost = { PageFeedback(model) },
        topBar = {
            Column {
                NavBar(
                    back,
                    actions = { BarButton(onClick = { showStats = true }) { Icon(AideIcons.Chart, t("Session Stats", "会话细账")) } },
                    // The same frame as every session page (统一稿 B).
                    lead = { SessionLead("antigravity") { CornerDot(if (unreadable) aide.red else aide.disabled) } },
                ) {
                    SessionTitle(
                        session.title.ifEmpty { session.sessionId },
                        subLine(
                            session.model.takeIf { it.isNotEmpty() }?.let { modelTitle(it) }.orEmpty(),
                            if (session.turns > 0) t("${session.turns} turns", "${session.turns} 轮") else "",
                            folder(session.cwd),
                        ),
                        world,
                        entry.machineId,
                    )
                }
                SessionContextStrip(session.cwd, t("Read only", "只读"))
            }
        },
        bottomBar = { ReadOnlyFooter(t("Read only: go on in Antigravity on the computer", "只读：在电脑上的 Antigravity 里继续")) },
    ) { pad ->
        Box(Modifier.fillMaxSize().padding(pad)) {
            Swap(loading, Modifier.fillMaxSize()) { loading -> if (loading) {
                Centered { ActivityIndicator(size = 28.dp) }
            } else Box(Modifier.fillMaxSize()) {
                LazyColumn(
                    Modifier.fillMaxSize(),
                    state = list,
                    contentPadding = PaddingValues(vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    // #180-B unreadable archive diagnosis card when source/events cannot be decoded or error is reported.
                    if (unreadable) {
                        item(key = "unreadable") {
                            Column(Modifier.padding(horizontal = 12.dp).fillMaxWidth().aideCard().padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                Text(
                                    t("Could not read this Antigravity archive", "无法读取这条 Antigravity 本地归档"),
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = FontWeight.SemiBold,
                                    color = aide.redText,
                                )
                                Text(
                                    error ?: t("No readable trajectory file (.pb or brain record) was found for this session.", "未找到可读的本地轨迹记录（.pb 可能已加密或本地目录缺失）。"),
                                    style = MaterialTheme.typography.bodySmall,
                                    fontFamily = FontFamily.Monospace,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                    if (more) {
                        item(key = "earlier") {
                            EarlierButton(scope) { follow.hold(); read(events.firstOrNull()?.seq ?: 0) }
                        }
                    }
                    items(items, key = { it.key }) { Box(Modifier.itemMotion(this)) { ItemView(it, dsh = true, agent = agentTitle("antigravity")) } }
                    if (items.isEmpty() && !unreadable) {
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
                ToBottomPill(follow, Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp))
            } }
        }
    }
}

/** Detailed Antigravity session telemetry & token accounting sheet (#208). */
@Composable
fun AntigravityStatsSheet(
    stats: AntigravitySessionStats?,
    loading: Boolean = false,
    error: String? = null,
    onDismiss: () -> Unit,
) {
    IosSheet(onDismissRequest = onDismiss, title = t("Session Stats", "会话细账")) {
        Column(
            Modifier.fillMaxWidth().heightIn(max = 540.dp).verticalScroll(rememberScrollState()).easeSize().padding(start = 16.dp, end = 16.dp, bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            when {
                loading && stats == null -> Box(Modifier.fillMaxWidth().padding(vertical = 24.dp), contentAlignment = Alignment.Center) {
                    ActivityIndicator(size = 24.dp)
                }
                stats == null -> Text(
                    error ?: t("No detailed token stats available for this session yet.", "当前会话暂无细账统计数据。"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (error != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                )
                else -> {
                    val ctxText = if (stats.contextMaxTokens > 0) {
                        val pct = ((stats.contextUsedTokens.toDouble() / stats.contextMaxTokens) * 100.0).roundToInt()
                        "${tokensText(stats.contextUsedTokens)} / ${tokensText(stats.contextMaxTokens)} ($pct%)"
                    } else tokensText(stats.contextUsedTokens)
                    val hitText = "${tokensText(stats.cacheReadTokens)} · ${stats.cacheHitPercent.roundToInt()}%"
                    val speedText = buildList {
                        if (stats.tokensPerSecond > 0) add(String.format(Locale.US, "%.1f tok/s", stats.tokensPerSecond))
                        if (stats.avgTtftMs > 0) add("TTFT ${stats.avgTtftMs} ms")
                    }.joinToString(" · ").ifEmpty { "—" }
                    val costText = String.format(Locale.US, "$%.4f", stats.referenceCostUsd)
                    val warmupText = if (stats.warmupCount > 0 || stats.warmupInputTokens > 0) {
                        t("${stats.warmupCount} runs · in ${tokensText(stats.warmupInputTokens)} / out ${tokensText(stats.warmupOutputTokens)}", "${stats.warmupCount} 次 · 输入 ${tokensText(stats.warmupInputTokens)} / 输出 ${tokensText(stats.warmupOutputTokens)}")
                    } else t("None", "无")

                    GroupRows(
                        listOf(
                            t("Context window", "上下文占用") to ctxText,
                            t("Cache read & hit", "缓存命中 (cache_read)") to hitText,
                            t("Uncached / write", "未缓存输入 / 写入") to "${tokensText(stats.uncachedInputTokens)} / ${tokensText(stats.cacheWriteTokens)}",
                            t("Output / thinking", "输出 / 思考 tokens") to "${tokensText(stats.outputTokens)} / ${tokensText(stats.thinkingTokens)}",
                            t("Compactions", "上下文压缩") to t("${stats.compactionCount} time(s)", "${stats.compactionCount} 次"),
                            t("Speed & TTFT", "生成速度与首字延迟") to speedText,
                            t("Reference cost", "参考成本") to costText,
                            t("Cache warmup", "预热消耗") to warmupText,
                        ),
                    ) { (k, v) ->
                        Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 10.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                            Text(k, style = MaterialTheme.typography.bodyMedium)
                            HSpace(12)
                            Text(v, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }

                    if (stats.contextCategories.isNotEmpty()) {
                        Text(t("Context Breakdown", "上下文构成"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        GroupRows(stats.contextCategories) { cat ->
                            Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                                Text(cat.label.ifEmpty { cat.key }, style = MaterialTheme.typography.bodySmall)
                                Text((if (cat.estimated) "~" else "") + tokensText(cat.tokens), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                    }

                    if (stats.compactions.isNotEmpty()) {
                        Text(t("Compaction Checkpoints", "压缩节点"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        GroupRows(stats.compactions) { cp ->
                            Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                                Text(t("Step #${cp.stepIndex}", "步骤 #${cp.stepIndex}") + if (cp.active) t(" · active", " · 当前生效") else "", style = MaterialTheme.typography.bodySmall)
                                Text("~${tokensText(cp.summaryTokensEst)}", style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                    }

                    val anomalies = stats.turns.filter { it.cacheAnomaly.isNotEmpty() }
                    if (anomalies.isNotEmpty()) {
                        Text(t("Cache Drop Warnings", "缓存跌落告警"), style = MaterialTheme.typography.labelLarge, color = Warning)
                        GroupRows(anomalies) { turn ->
                            Surface(color = aide.inset, shape = RoundedCornerShape(Radius.Sm), modifier = Modifier.fillMaxWidth()) {
                                Column(Modifier.padding(horizontal = 14.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                    Text(
                                        t("Turn ${turn.turn}: cache ${turn.cacheAnomaly}", "第 ${turn.turn} 轮：缓存跌落（${turn.cacheAnomaly}）"),
                                        style = MaterialTheme.typography.bodySmall,
                                        fontWeight = FontWeight.SemiBold,
                                        color = Warning,
                                    )
                                    Text(
                                        "cache_read ${tokensText(turn.cacheReadTokens)} (${turn.cacheHitPercent.roundToInt()}%) · input ${tokensText(turn.uncachedInputTokens)}",
                                        style = MaterialTheme.typography.labelSmall,
                                        fontFamily = FontFamily.Monospace,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                            }
                        }
                    }
                    Spacer(Modifier.heightIn(min = 8.dp))
                }
            }
        }
    }
}

/** How often an open Claude session is read on: as often as the desktop reads the list it follows one by. */
const val followEvery = 15_000L

/** One of the Claude desktop app's sessions, opened over Claude Code's page: what Claude Code wrote of it, read only. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ClaudeSessionPage(model: AppModel, entry: ClaudeSessionEntry, back: () -> Unit) {
    val world by model.world.collectAsState()
    // What was read of it, kept while the app runs (工单 #251): opened again, it shows that at once and reads on.
    val kept = remember(entry) { model.claudeRead(entry.machineId, entry.session.sessionId) }
    var session by remember(entry) { mutableStateOf(entry.session) }
    var events by remember(entry) { mutableStateOf(kept.events) }
    var more by remember(entry) { mutableStateOf(kept.more) }
    var loading by remember(entry) { mutableStateOf(!kept.read) }
    var error by remember(entry) { mutableStateOf(entry.session.error.ifEmpty { null }) }
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()
    val reading = remember(entry) { Mutex() }
    fun shown(r: ReadClaudeSessionResponse) {
        if (r.session.sessionId.isNotEmpty()) session = r.session
        error = r.session.error.ifEmpty { null }
        events = kept.events
        more = kept.more
    }
    suspend fun read(before: Long) = reading.withLock {
        try {
            val r = model.api?.readClaudeSession(entry.machineId, session.sessionId, before) ?: return@withLock
            kept.page(r, before)
            shown(r)
        } catch (e: ApiError) {
            error = humanError(e)
        }
        loading = false
    }
    // Followed while open, as the desktop follows it (工单 #246/#251): what Claude Code wrote after the last event shown,
    // only; its last page again, whole, when that can't follow on (more than a page came, or the transcript changed).
    // Opened again, from that last event itself: what is kept shows at once, and stays only while the transcript has it.
    suspend fun readOn(anchored: Boolean = false) {
        if (kept.last == 0L) return read(0)
        val followed = reading.withLock {
            try {
                val r = model.api?.readClaudeSession(entry.machineId, session.sessionId, afterSeq = kept.cursor(anchored)) ?: return@withLock true
                kept.readOn(r, anchored).also { if (it) shown(r) }
            } catch (e: ApiError) {
                error = humanError(e)
                true
            }
        }
        if (!followed) read(0)
    }
    LaunchedEffect(entry) {
        if (entry.lost) {
            loading = false
            return@LaunchedEffect
        }
        if (kept.read) readOn(anchored = true) else read(0)
        while (true) {
            delay(followEvery)
            model.awaitForegroundActive()
            readOn()
        }
    }
    val items = remember(events) { Transcript().also { t -> events.forEach(t::add) }.items() }
    // Opened at its end (工单 #241: followed while the owner is there; the button back to it once they scroll up).
    val follow = rememberFollowEnd(list, remember(items) { messageKeys(items) })
    Scaffold(snackbarHost = { PageFeedback(model) }, topBar = {
        Column {
            // The same frame as every session page (统一稿 B).
            NavBar(back, lead = {
                SessionLead("claude") { CornerDot(
                    when (session.status) {
                        "blocked" -> aide.orange
                        "completed" -> aide.green
                        else -> aide.disabled
                    },
                    ring = entry.lost,
                ) }
            }) {
                SessionTitle(
                    session.title.ifEmpty { session.sessionId },
                    subLine(
                        claudeStatusText(session),
                        session.model.takeIf { it.isNotEmpty() }?.let { modelTitle(it) }.orEmpty(),
                        session.repo.ifEmpty { folder(session.cwd) },
                    ),
                    world,
                    entry.machineId,
                )
            }
            SessionContextStrip(session.cwd, t("Read only", "只读"))
        }
    }, bottomBar = { ReadOnlyFooter(t("Read only: go on in Claude on the computer", "只读：在电脑上的 Claude 里继续")) }) { pad ->
        Box(Modifier.fillMaxSize().padding(pad)) {
            Swap(loading, Modifier.fillMaxSize()) { loading -> if (loading) {
                Centered { ActivityIndicator(size = 28.dp) }
            } else Box(Modifier.fillMaxSize()) {
                LazyColumn(
                    Modifier.fillMaxSize(),
                    state = list,
                    contentPadding = PaddingValues(vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    error?.let { item(key = "err") { Text(it, Modifier.padding(horizontal = 16.dp, vertical = 4.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) } }
                    if (more) item(key = "earlier") {
                        EarlierButton(scope) { follow.hold(); read(events.firstOrNull()?.seq ?: 0) }
                    }
                    items(items, key = { it.key }) { Box(Modifier.itemMotion(this)) { ItemView(it, dsh = true, agent = agentTitle("claude")) } }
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
                    } else if (items.isEmpty() && error == null) item(key = "empty") {
                        Text(
                            t("Nothing written yet.", "还没有内容。"),
                            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                        )
                    }
                }
                ToBottomPill(follow, Modifier.align(Alignment.BottomCenter).padding(bottom = 12.dp))
            } }
        }
    }
}

/**
 * Earlier events of a log (工单 #288): while they are read, a spinner in its place, so a second tap can't ask again.
 * Read in [scope], the page's, so the read finishes even if this row scrolls away.
 */
@Composable
internal fun EarlierButton(scope: kotlinx.coroutines.CoroutineScope, read: suspend () -> Unit) {
    var reading by remember { mutableStateOf(false) }
    Box(Modifier.fillMaxWidth().heightIn(min = 40.dp), contentAlignment = Alignment.Center) {
        Swap(reading, align = Alignment.Center) { busy ->
            if (busy) ActivityIndicator()
            else PlainButton(enabled = !reading, onClick = {
                reading = true
                scope.launch { try { read() } finally { reading = false } }
            }) { Text(t("Earlier", "更早")) }
        }
    }
}
