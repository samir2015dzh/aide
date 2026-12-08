package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Checkbox
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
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
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.ForwardSessionMessageRequest
import io.aide.android.api.Session
import io.aide.android.api.SessionCheckpoint
import io.aide.android.model.AppModel
import io.aide.android.model.Item
import io.aide.android.model.agentTitle
import io.aide.android.model.displayTitle
import kotlinx.coroutines.launch

/** Parsed unified-diff file entry for Android read-only step-by-file review (#255). */
internal data class SimpleDiffFile(
    val path: String,
    val lines: List<String>,
    val adds: Int,
    val dels: Int,
)

/** Splits a unified `git diff` string into per-file blocks with +/- line counts. */
internal fun parseSimpleDiffFiles(diff: String): List<SimpleDiffFile> {
    if (diff.isBlank()) return emptyList()
    val files = mutableListOf<SimpleDiffFile>()
    var curPath = ""
    var curLines = mutableListOf<String>()
    var adds = 0
    var dels = 0
    fun flush() {
        if (curPath.isNotEmpty()) {
            files += SimpleDiffFile(curPath, curLines.toList(), adds, dels)
        }
    }
    for (raw in diff.lineSequence()) {
        if (raw.startsWith("diff --git ")) {
            flush()
            val parts = raw.removePrefix("diff --git ").split(" ")
            curPath = parts.lastOrNull()?.removePrefix("b/")?.trim('"') ?: raw
            curLines = mutableListOf()
            adds = 0
            dels = 0
        } else if (curPath.isNotEmpty()) {
            if (raw.startsWith("+++ b/")) curPath = raw.removePrefix("+++ b/").trim('"')
            if (raw.startsWith("+") && !raw.startsWith("+++")) adds++
            if (raw.startsWith("-") && !raw.startsWith("---")) dels++
            curLines += raw
        }
    }
    flush()
    return files
}

/** Read-only step-by-file changes viewer sheet on Android (#255). */
@Composable
fun ChangesSheet(model: AppModel, s: Session, close: () -> Unit) {
    val scope = rememberCoroutineScope()
    var checkpoints by remember(s.sessionId) { mutableStateOf<List<SessionCheckpoint>>(emptyList()) }
    var selectedTurn by remember(s.sessionId) { mutableIntStateOf(0) }
    var diffText by remember(s.sessionId) { mutableStateOf("") }
    var loading by remember(s.sessionId) { mutableStateOf(true) }
    var fileIndex by remember(s.sessionId) { mutableIntStateOf(0) }

    fun load(turn: Int) {
        loading = true
        scope.launch {
            val res = model.getDiff(s.sessionId, turn = turn)
            diffText = res?.diff.orEmpty()
            fileIndex = 0
            loading = false
        }
    }

    LaunchedEffect(s.sessionId) {
        checkpoints = model.listSessionCheckpoints(s.sessionId)
        load(0)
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
                        FilterCapsule("T${cp.turn}", cp.stat?.filesChanged, selectedTurn == cp.turn) {
                            selectedTurn = cp.turn
                            load(cp.turn)
                        }
                    }
                }
            }
            if (loading) {
                Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) {
                    ActivityIndicator(size = 24.dp)
                }
            } else if (files.isEmpty()) {
                Text(
                    t("No diff changes recorded for this turn.", "该轮次暂无代码变更。"),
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
                Column(
                    Modifier.fillMaxWidth()
                        .heightIn(max = 380.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(aide.fill)
                        .verticalScroll(rememberScrollState())
                        .horizontalScroll(rememberScrollState())
                        .padding(10.dp),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    cur.lines.take(400).forEach { line ->
                        val bg = when {
                            line.startsWith("+") && !line.startsWith("+++") -> Color(0x221FA85B)
                            line.startsWith("-") && !line.startsWith("---") -> Color(0x22C1353B)
                            line.startsWith("@@") -> Color(0x1E3478F6)
                            else -> Color.Transparent
                        }
                        Text(
                            line,
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            modifier = Modifier.background(bg).padding(horizontal = 4.dp, vertical = 1.dp),
                        )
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
    var targetId by remember(targets) { mutableStateOf(targets.firstOrNull()?.sessionId.orEmpty()) }
    var text by remember(latestText) { mutableStateOf(latestText) }
    var note by remember { mutableStateOf("") }
    var expectReply by remember { mutableStateOf(true) }
    var includeAttachments by remember { mutableStateOf(true) }
    var busy by remember { mutableStateOf(false) }

    IosSheet(onDismissRequest = close, title = t("Forward message", "转发消息")) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(t("Target session", "目标会话"), style = MaterialTheme.typography.labelLarge)
            if (targets.isEmpty()) {
                Text(t("No other sessions available.", "暂无其他可转发的会话。"), color = MaterialTheme.colorScheme.onSurfaceVariant)
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    targets.take(10).forEach { target ->
                        val picked = target.sessionId == targetId
                        Row(
                            Modifier.fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(if (picked) aide.accent.copy(alpha = 0.14f) else aide.card)
                                .clickable { targetId = target.sessionId }
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(Modifier.weight(1f)) {
                                Text(displayTitle(target), style = MaterialTheme.typography.bodyMedium, fontWeight = if (picked) FontWeight.SemiBold else FontWeight.Normal, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                Text("${world.machineName(target.machineId)} · ${agentTitle(target.agent)}", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                            if (picked) Text("✓", color = aide.accent, fontWeight = FontWeight.Bold)
                        }
                    }
                }
            }
            OutlinedTextField(
                value = text,
                onValueChange = { text = it },
                label = { Text(t("Content", "转发内容")) },
                modifier = Modifier.fillMaxWidth(),
                minLines = 3,
                maxLines = 6,
            )
            OutlinedTextField(
                value = note,
                onValueChange = { note = it },
                label = { Text(t("Optional note", "补充说明（可选）")) },
                modifier = Modifier.fillMaxWidth(),
                singleLine = true,
            )
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.clickable { expectReply = !expectReply }) {
                Checkbox(checked = expectReply, onCheckedChange = { expectReply = it })
                Text(t("Ask target Bot to reply", "让目标 Bot 回复"), style = MaterialTheme.typography.bodyMedium)
            }
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.clickable { includeAttachments = !includeAttachments }) {
                Checkbox(checked = includeAttachments, onCheckedChange = { includeAttachments = it })
                Text(t("Include attachments", "包含原消息附件"), style = MaterialTheme.typography.bodyMedium)
            }
            Row(Modifier.fillMaxWidth().padding(bottom = 16.dp), horizontalArrangement = Arrangement.End) {
                TintedButton(
                    enabled = targetId.isNotEmpty() && text.isNotBlank() && !busy,
                    onClick = {
                        busy = true
                        scope.launch {
                            val res = model.forwardSessionMessage(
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
