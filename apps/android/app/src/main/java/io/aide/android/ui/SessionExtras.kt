package io.aide.android.ui

import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.ForwardSessionMessageRequest
import io.aide.android.api.GetDiffResponse
import io.aide.android.api.Session
import io.aide.android.api.SessionCheckpoint
import io.aide.android.model.AppModel
import io.aide.android.model.Item
import io.aide.android.model.ReviewFailure
import io.aide.android.model.agentTitle
import io.aide.android.model.displayTitle
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.layout.PaddingValues
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** A line of a diff as drawn: '+' added, '-' removed, '@' a hunk's header, ' ' anything else (text keeps its own first character). */
internal data class SimpleDiffLine(val kind: Char, val text: String)

/** Parsed unified-diff file entry for Android read-only step-by-file review (#255). */
internal data class SimpleDiffFile(
    val path: String,
    val lines: List<SimpleDiffLine>,
    val adds: Int,
    val dels: Int,
)

private val hunkHead = Regex("""^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@""")

/**
 * Splits a unified `git diff` string into per-file blocks with +/- line counts, as the desktop's parseDiff
 * (diffNotes.ts): a hunk is read by its counts, not by its lines' first characters, so a removed line that itself
 * starts with "--" is not taken for a file header.
 */
internal fun parseSimpleDiffFiles(diff: String): List<SimpleDiffFile> {
    val files = mutableListOf<SimpleDiffFile>()
    var path = ""
    var lines = mutableListOf<SimpleDiffLine>()
    var oldLeft = 0
    var newLeft = 0
    fun flush() {
        if (path.isNotEmpty()) files += SimpleDiffFile(path, lines, lines.count { it.kind == '+' }, lines.count { it.kind == '-' })
    }
    for (raw in diff.split('\n')) {
        val l = raw.removeSuffix("\r")
        val kind = l.firstOrNull() ?: ' '
        when {
            kind == '+' && newLeft > 0 -> { newLeft--; lines += SimpleDiffLine('+', l) }
            kind == '-' && oldLeft > 0 -> { oldLeft--; lines += SimpleDiffLine('-', l) }
            kind == ' ' && oldLeft > 0 && newLeft > 0 -> { oldLeft--; newLeft--; lines += SimpleDiffLine(' ', l) }
            l.startsWith("diff --git ") -> {
                flush()
                path = headerPath(l.removePrefix("diff --git "))
                lines = mutableListOf()
                oldLeft = 0
                newLeft = 0
            }
            path.isNotEmpty() -> {
                val hunk = hunkHead.find(l)
                if (hunk != null) {
                    oldLeft = hunk.groupValues[1].ifEmpty { "1" }.toInt()
                    newLeft = hunk.groupValues[2].ifEmpty { "1" }.toInt()
                } else if (l.startsWith("rename to ")) {
                    path = unquoteGitPath(l.removePrefix("rename to "))
                } else if (l.startsWith("+++ ") && l != "+++ /dev/null") {
                    path = unquoteGitPath(l.removePrefix("+++ ").substringBefore('\t')).removePrefix("b/")
                }
                lines += SimpleDiffLine(if (hunk != null) '@' else ' ', l)
            }
        }
    }
    flush()
    return files
}

/** The new path of a "diff --git" header: a quoted one, or the same path twice (a/x b/x), or what follows the last " b/". */
private fun headerPath(s: String): String {
    if (s.endsWith('"')) return unquoteGitPath(s.substring(s.lastIndexOf(" \"") + 1)).removePrefix("b/")
    val half = s.length / 2
    val same = s.drop(half + 1).removePrefix("b/")
    return if (s == "a/$same b/$same") same else s.substringAfterLast(" b/")
}

/** Git quotes a path with unusual characters C-style, non-ASCII ones as octal UTF-8 bytes. */
internal fun unquoteGitPath(s: String): String {
    if (s.length < 2 || !s.startsWith('"') || !s.endsWith('"')) return s
    val body = s.substring(1, s.length - 1)
    val out = java.io.ByteArrayOutputStream()
    var i = 0
    while (i < body.length) {
        val at = body.indexOf('\\', i).takeIf { it in 0 until body.length - 1 } ?: body.length
        out.write(body.substring(i, at).toByteArray())
        if (at == body.length) break
        val octal = body.drop(at + 1).take(3).takeIf { it.length == 3 }?.toIntOrNull(8)
        out.write(octal ?: "abtnvfr".indexOf(body[at + 1]).let { if (it < 0) body[at + 1].code else intArrayOf(7, 8, 9, 10, 11, 12, 13)[it] })
        i = at + if (octal != null) 4 else 2
    }
    return out.toString("UTF-8")
}

/** Read-only step-by-file changes viewer sheet on Android (#255). turn: the one it opens at; 0, all of them. */
@Composable
fun ChangesSheet(model: AppModel, s: Session, turn: Int = 0, close: () -> Unit) {
    val scope = rememberCoroutineScope()
    var checkpoints by remember(s.sessionId) { mutableStateOf<List<SessionCheckpoint>>(emptyList()) }
    var selectedTurn by remember(s.sessionId) { mutableIntStateOf(turn) }
    var diffText by remember(s.sessionId) { mutableStateOf("") }
    var from by remember(s.sessionId) { mutableStateOf(GetDiffResponse()) }
    var loading by remember(s.sessionId) { mutableStateOf(true) }
    var failure by remember(s.sessionId) { mutableStateOf<ReviewFailure?>(null) }
    var moreFailure by remember(s.sessionId) { mutableStateOf("") }
    var nextOffset by remember(s.sessionId) { mutableStateOf<Long?>(null) }
    var fileIndex by remember(s.sessionId) { mutableIntStateOf(0) }
    var loadJob by remember { mutableStateOf<Job?>(null) }

    // One request at a time: a tap on another turn drops the one before, so a slow answer never lands on the wrong
    // turn. More of a cut diff comes from where it stopped (nextOffset), added to what is shown.
    fun load(turn: Int, more: Boolean = false) {
        loadJob?.cancel()
        moreFailure = ""
        if (!more) {
            loading = true
            failure = null
        }
        loadJob = scope.launch {
            val (res, why) = model.getDiffOrWhy(s, turn = turn, offset = if (more) nextOffset ?: 0 else 0)
            if (res == null) {
                if (more) moreFailure = why?.text.orEmpty()
                else {
                    diffText = ""
                    failure = why
                }
            } else if (more && (res.baseCommit != from.baseCommit || res.headCommit != from.headCommit)) {
                // The files changed since the part shown was read: this is no part of the same diff. From its start again.
                load(turn)
                return@launch
            } else {
                diffText = if (more) diffText + res.diff else res.diff
                from = res
                nextOffset = res.nextOffset.takeIf { res.truncated && it > 0 }
                if (!more) fileIndex = 0
            }
            loading = false
        }
    }

    LaunchedEffect(s.sessionId) {
        checkpoints = model.listSessionCheckpoints(s.sessionId)
        load(turn)
    }

    val files = remember(diffText) { parseSimpleDiffFiles(diffText) }
    val cur = files.getOrNull(fileIndex.coerceIn(0, (files.size - 1).coerceAtLeast(0)))

    IosSheet(onDismissRequest = close, title = t("Changes (Read-only)", "变更审阅（只读）")) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (checkpoints.isNotEmpty()) {
                Row(
                    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    FilterCapsule(t("All turns", "全部轮次"), null, selectedTurn == 0) {
                        selectedTurn = 0
                        load(0)
                    }
                    checkpoints.forEach { cp ->
                        // The turn it opened at, in sight among many.
                        val sight = remember { BringIntoViewRequester() }
                        if (cp.turn == turn) LaunchedEffect(Unit) { sight.bringIntoView() }
                        Box(Modifier.bringIntoViewRequester(sight)) {
                            FilterCapsule("T${cp.turn}", cp.stat?.filesChanged, selectedTurn == cp.turn) {
                                selectedTurn = cp.turn
                                load(cp.turn)
                            }
                        }
                    }
                }
            }
            if (!loading && failure == null && from.repository.isNotEmpty()) {
                Text(
                    listOfNotNull(
                        t("This session works in place: these are all the changes in the repository ${from.repository} since it began, others’ included.", "这个会话直接在文件夹里工作，这里是仓库 ${from.repository} 从会话开始以来的全部变更，别人在里面改的也算。"),
                        from.otherRepositories.takeIf { it.isNotEmpty() }?.let { t("It also changed these repositories, not shown here: ${it.joinToString(", ")}", "它还改过这些仓库，不在这里显示：${it.joinToString("、")}") },
                    ).joinToString("\n"),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            if (loading) {
                Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) {
                    ActivityIndicator(size = 24.dp)
                }
            } else if (failure != null) {
                // Not "no changes": why they can't be read (工单 #314), and asking again only where that could help.
                Column(Modifier.fillMaxWidth().padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        failure?.text.orEmpty(),
                        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (failure?.canRetry == true) TintedButton(onClick = { load(selectedTurn) }) { Text(t("Try again", "重试")) }
                }
            } else if (files.isEmpty()) {
                Text(
                    if (from.repository.isNotEmpty()) t("Nothing in this repository changed since the session began.", "从会话开始到现在，这个仓库没有变更。")
                    else t("No diff changes recorded for this turn.", "该轮次暂无代码变更。"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(vertical = 16.dp),
                )
            } else if (cur != null) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
                    TintedButton(onClick = { if (fileIndex > 0) fileIndex-- }, enabled = fileIndex > 0) {
                        Text(t("Prev", "上一个"))
                    }
                    Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.weight(1f).padding(horizontal = 8.dp)) {
                        Text(cur.path, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(
                            "${fileIndex + 1} / ${files.size}  +${cur.adds} -${cur.dels}",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    TintedButton(onClick = { if (fileIndex < files.lastIndex) fileIndex++ }, enabled = fileIndex < files.lastIndex) {
                        Text(t("Next", "下一个"))
                    }
                }
                // Only the lines in view are drawn (a file of thousands of lines no longer stalls the sheet); none is cut.
                val wide = rememberScrollState()
                LazyColumn(
                    Modifier.fillMaxWidth()
                        .heightIn(max = 380.dp)
                        .clip(RoundedCornerShape(Radius.Md))
                        .background(aide.fill)
                        .horizontalScroll(wide),
                    contentPadding = PaddingValues(10.dp),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    items(cur.lines.size) { i ->
                        val line = cur.lines[i]
                        val bg = when (line.kind) {
                            '+' -> aide.green.copy(alpha = 0.14f)
                            '-' -> aide.red.copy(alpha = 0.14f)
                            '@' -> aide.accent.copy(alpha = 0.12f)
                            else -> Color.Transparent
                        }
                        Text(
                            line.text,
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            softWrap = false,
                            modifier = Modifier.background(bg).padding(horizontal = 4.dp, vertical = 1.dp),
                        )
                    }
                }
                if (nextOffset != null) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            moreFailure.ifEmpty { t("The diff is large; only its start is shown.", "变更较大，只显示了前面一部分。") },
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        TintedButton(onClick = { load(selectedTurn, more = true) }) { Text(t("Load more", "加载更多")) }
                    }
                }
            }
            Spacer(Modifier.padding(bottom = 12.dp))
        }
    }
}

/** Cross-machine session message forwarding sheet on Android (#263 item 1). */
@Composable
fun ForwardMessageSheet(model: AppModel, s: Session, items: List<Item>, close: () -> Unit) {
    val world by model.world.collectAsState()
    val scope = rememberCoroutineScope()
    val targets = remember(world.sessions, s.sessionId) {
        world.sessions.values.filter { it.sessionId != s.sessionId }.sortedByDescending { it.updatedAt }
    }
    val latestText = remember(items) {
        items.asReversed().firstNotNullOfOrNull {
            when (it) {
                is Item.Agent -> it.text.takeIf { txt -> txt.isNotBlank() }
                is Item.User -> it.text.takeIf { txt -> txt.isNotBlank() }
                else -> null
            }
        }.orEmpty()
    }
    // Picked once: a session updating elsewhere reorders the list, and must not move the pick, nor the words being
    // edited, to something the owner did not choose.
    var targetId by remember { mutableStateOf(targets.firstOrNull()?.sessionId.orEmpty()) }
    var text by remember { mutableStateOf(latestText) }
    var query by remember { mutableStateOf("") }
    var note by remember { mutableStateOf("") }
    var expectReply by remember { mutableStateOf(true) }
    var includeAttachments by remember { mutableStateOf(true) }
    var busy by remember { mutableStateOf(false) }
    var why by remember { mutableStateOf<String?>(null) }

    IosSheet(onDismissRequest = close, title = t("Forward message", "转发消息")) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            // The design system's own pieces (UI 统一): a grouped list to pick from, its fields, its switches.
            SectionHeader(t("Target session", "目标会话"))
            if (targets.isEmpty()) {
                Text(t("No other sessions available.", "暂无其他可转发的会话。"), Modifier.padding(horizontal = 4.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
            } else {
                if (targets.size > 10) {
                    IosField(query, { query = it }, Modifier.fillMaxWidth(), label = t("Search sessions", "搜索会话"))
                }
                val q = query.trim()
                val matched = if (q.isEmpty()) targets else targets.filter { target ->
                    displayTitle(target).contains(q, ignoreCase = true) ||
                        world.machineName(target.machineId).contains(q, ignoreCase = true) ||
                        agentTitle(target.agent).contains(q, ignoreCase = true)
                }
                // The pick stays in view however far down the list it fell.
                val picked = targets.firstOrNull { it.sessionId == targetId }
                val shown = matched.take(10).let { top -> if (picked != null && picked !in top && q.isEmpty()) listOf(picked) + top.take(9) else top }
                if (shown.isEmpty()) {
                    Text(t("No session matches.", "没有匹配的会话。"), Modifier.padding(horizontal = 4.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                GroupRows(shown) { target ->
                    CheckRow(
                        displayTitle(target),
                        target.sessionId == targetId,
                        sub = "${world.machineName(target.machineId)} · ${agentTitle(target.agent)}",
                    ) { targetId = target.sessionId }
                }
            }
            IosField(text, { text = it }, Modifier.fillMaxWidth().padding(top = 6.dp), label = t("Content", "转发内容"), singleLine = false, minLines = 3, maxLines = 6)
            IosField(note, { note = it }, Modifier.fillMaxWidth(), label = t("Optional note", "补充说明（可选）"))
            GroupRows(
                listOf(
                    Triple(t("Ask target Bot to reply", "让目标 Bot 回复"), expectReply) { v: Boolean -> expectReply = v },
                    Triple(t("Include attachments", "包含原消息附件"), includeAttachments) { v: Boolean -> includeAttachments = v },
                ),
            ) { (label, on, set) ->
                Row(
                    Modifier.fillMaxWidth().heightIn(min = 48.dp).toggleable(on, role = Role.Switch) { set(it) }.padding(horizontal = 16.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(label, Modifier.weight(1f), style = IosType.Body)
                    IosSwitch(checked = on, onCheckedChange = null)
                }
            }
            why?.let { Text(it, color = aide.redText, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(top = 6.dp).semantics { liveRegion = LiveRegionMode.Polite }) }
            Row(Modifier.fillMaxWidth().padding(top = 4.dp, bottom = 16.dp)) {
                FilledButton(
                    modifier = Modifier.fillMaxWidth(),
                    large = true,
                    enabled = targetId.isNotEmpty() && text.isNotBlank() && !busy,
                    onClick = {
                        busy = true
                        why = null
                        scope.launch {
                            val (res, err) = model.forwardSessionMessageOrWhy(
                                ForwardSessionMessageRequest(
                                    sourceSessionId = s.sessionId,
                                    text = text.trim(),
                                    targetSessionId = targetId,
                                    expectReply = expectReply,
                                    includeAttachments = includeAttachments,
                                    note = note.trim(),
                                ),
                            )
                            busy = false
                            why = err?.let { t("Couldn't forward it: $it", "没转发成功：$it") }
                            if (res != null) {
                                model.say(t("Forwarded (${res.attachmentCount} attachment(s))", "已转发（含 ${res.attachmentCount} 个附件）"))
                                close()
                            }
                        }
                    },
                ) {
                    Text(if (busy) t("Forwarding…", "转发中…") else t("Forward", "转发"))
                }
            }
        }
    }
}
