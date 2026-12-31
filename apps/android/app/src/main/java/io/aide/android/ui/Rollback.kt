package io.aide.android.ui

import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.background
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.aide.android.api.ApiError
import io.aide.android.api.RollbackFile
import io.aide.android.api.RollbackPreview
import io.aide.android.api.RollbackSessionRequest
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.RollbackAsk
import io.aide.android.model.displayTitle
import io.aide.android.model.humanError
import io.aide.android.model.visiblePath
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** What the sheet knows of the worktree: being looked at, what a rollback does, a machine older than previews, or why it could not be seen. */
private sealed interface Looked {
    data object Loading : Looked
    data class Shown(val p: RollbackPreview) : Looked
    data object Old : Looked
    data class Failed(val why: String) : Looked
}

/** A preview is read before it can be acted on: a second tap meant for what was there before it does nothing. */
private const val SETTLE_MS = 600L

/** At most this many files of a list before it is opened: the switch under the lists stays near. */
private const val FOLDED_FILES = 6

/**
 * Rolling a session back to before a message, confirmed on what it does to the worktree's files as they are (工单 #310),
 * as the desktop's sheet (sheets/Rollback.tsx), in its words: those put back or deleted, and apart from them the new
 * ones no snapshot holds, kept unless the owner turns their deletion on. Files changed since the preview, nothing is
 * rolled back and a new preview shows. A machine older than previews says so, and rolls back as it did.
 */
@Composable
internal fun RollbackSheet(model: AppModel, s: Session, ask: RollbackAsk, close: () -> Unit) {
    var round by remember(ask) { mutableIntStateOf(0) }
    var looked by remember(ask) { mutableStateOf<Looked>(Looked.Loading) }
    var settled by remember(ask) { mutableStateOf(false) }
    var stale by remember(ask) { mutableStateOf(false) }
    var deleteNew by remember(ask) { mutableStateOf(false) }
    var busy by remember(ask) { mutableStateOf(false) }
    var error by remember(ask) { mutableStateOf("") }
    val done by rememberUpdatedState(close)
    fun look(changed: Boolean = false) {
        looked = Looked.Loading
        settled = false
        stale = changed
        deleteNew = false
        error = ""
        round++
    }
    LaunchedEffect(ask, round) {
        looked = try {
            Looked.Shown(model.previewRollback(s.sessionId, ask.seq))
        } catch (e: Exception) {
            if (e is ApiError && e.code == "unimplemented") Looked.Old else Looked.Failed(humanError(e))
        }
        delay(SETTLE_MS)
        settled = true
    }
    val now = looked
    val p = (now as? Looked.Shown)?.p
    val can = settled && !busy && (now == Looked.Old || p != null && (p.inTheWayCount == 0 || deleteNew))
    fun go() {
        if (!can || busy) return // busy again: a second tap before the button is drawn disabled
        busy = true
        error = ""
        // On the app's scope: the page left meanwhile does not call it off half way.
        model.scope.launch {
            try {
                model.rollbackSession(RollbackSessionRequest(s.sessionId, ask.seq, p?.token.orEmpty(), deleteNew))
                if (ask.prompt.isNotBlank()) model.prefill(s.sessionId, ask.prompt)
                model.say(t("Rolled back “${displayTitle(s)}” to turn ${ask.to}", "已把「${displayTitle(s)}」回滚到第 ${ask.to} 轮"))
                done()
            } catch (e: Exception) {
                if (e is ApiError && e.reason == "rollback_preview_stale") look(changed = true) else error = humanError(e)
            } finally {
                busy = false
            }
        }
    }
    IosSheet(close, title = t("Roll back to before turn ${ask.to + 1}?", "回滚到第 ${ask.to + 1} 轮之前？"), holdOpen = busy, whole = true) {
        LazyColumn(
            Modifier.fillMaxWidth().weight(1f, fill = false),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 8.dp),
        ) {
            item {
                Quiet(
                    t(
                        "This discards every message and change from turn ${ask.to + 1} on (turns ${ask.to + 1} to ${ask.last}): the worktree and branch go back to where the turn before left them, and the agent starts a fresh conversation. This can’t be undone in Aide.",
                        "会丢弃第 ${ask.to + 1} 轮起其后轮次的对话与改动（第 ${ask.to + 1}–${ask.last} 轮）：工作区和分支回到上一轮结束时的样子，Agent 另起一段对话。在 Aide 里无法撤销。",
                    ),
                )
            }
            if (stale && p != null) item {
                Caution(t("Files in the worktree changed after you looked, so nothing was rolled back. This is how things stand now; please look again.", "刚才看过之后，工作区里的文件又变了，所以还没有回滚。下面是最新的情况，请再看一遍。"))
            }
            when (now) {
                Looked.Loading -> item {
                    Row(Modifier.padding(top = 14.dp, bottom = 6.dp).semantics { liveRegion = LiveRegionMode.Polite }, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        ActivityIndicator(size = 16.dp)
                        Quiet(t("Checking which files in the worktree will change…", "正在查看工作区里哪些文件会变…"))
                    }
                }
                Looked.Old -> item {
                    Caution(t("Aide on this session’s computer is older and can’t show which files will change. Rolling back now deletes uncommitted changes and new files for good; to see them first, update Aide on that computer.",
                        "这个会话所在电脑上的 Aide 版本较旧，看不到哪些文件会变。现在回滚，没提交的改动和新文件都会被删掉，找不回来；想先看清楚，请在那台电脑上更新 Aide。"))
                }
                is Looked.Failed -> item { Failure(now.why) }
                is Looked.Shown -> preview(now.p, deleteNew, busy, { deleteNew = it }) { look() }
            }
            if (error.isNotEmpty()) item { Failure(error) }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp).padding(top = 8.dp, bottom = 16.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            TintedButton(close, Modifier.weight(1f).heightIn(min = 48.dp), enabled = !busy) { Text(t("Cancel", "取消")) }
            if (now is Looked.Failed) FilledButton({ look() }, Modifier.weight(1f), large = true) { Text(t("Try Again", "重试")) }
            else FilledButton({ go() }, Modifier.weight(1f), enabled = can, destructive = true, large = true) { Text(if (busy) t("Rolling back…", "正在回滚…") else t("Roll back", "回滚")) }
        }
    }
}

/** The preview's lists, what is in the way, and the switch to delete the new files no snapshot holds. */
private fun LazyListScope.preview(p: RollbackPreview, deleteNew: Boolean, busy: Boolean, setDeleteNew: (Boolean) -> Unit, again: () -> Unit) {
    if (p.changedCount + p.removedCount + p.newCount == 0) item {
        Quiet(t("No files in the worktree will change.", "工作区里没有文件会变。"), Modifier.padding(top = 14.dp))
    }
    files(
        "changed", p.changed, p.changedCount, t("Files that change (${p.changedCount})", "会变的文件（${p.changedCount} 个）"),
        if (p.uncommittedCount == 0) "" else t(
            "${p.uncommittedCount} of them ${if (p.uncommittedCount == 1) "has" else "have"} changes that were never committed; they can’t be recovered.",
            "其中 ${p.uncommittedCount} 个有没提交过的改动，回滚后找不回来。",
        ),
    )
    files(
        "removed", p.removed, p.removedCount, t("New files deleted (${p.removedCount})", "会删掉的新文件（${p.removedCount} 个）"),
        t("This session’s snapshots hold the same content.", "这个会话的快照里存有同样的内容。"),
    )
    files(
        "new", p.newFiles, p.newCount, t("New files no snapshot holds (${p.newCount})", "快照里没有的新文件（${p.newCount} 个）"),
        when {
            deleteNew -> t("They are deleted too, and can’t be recovered.", "会一起删掉，删了找不回来。")
            p.inTheWayCount == 0 -> t("They stay in the worktree as they are.", "会留在工作区里，不动它们。")
            p.inTheWayCount < p.newCount -> t("Those not in the way stay in the worktree as they are.", "没占着位置的会留在工作区里，不动它们。")
            else -> ""
        },
        fresh = true,
    )
    if (p.inTheWayCount > 0) item {
        Caution(
            t(
                if (p.inTheWayCount == 1) "1 file is where a file has to be put back, so it can’t stay there: move it out of the worktree first, or turn on deleting below."
                else "${p.inTheWayCount} files are where files have to be put back, so they can’t stay there: move them out of the worktree first, or turn on deleting below.",
                "有 ${p.inTheWayCount} 个文件占着要恢复的文件的位置，没法留在原处：请先把它们移出工作区，或者打开下面的开关一起删掉。",
            ),
        ) { PlainButton(again, enabled = !busy, contentPadding = PaddingValues(vertical = 4.dp)) { Text(t("Check again", "重新查看")) } }
    }
    if (p.newCount > 0) item {
        val press = remember { MutableInteractionSource() }
        Row(
            Modifier.padding(top = 14.dp).fillMaxWidth().aideCard().switchRow(deleteNew, enabled = !busy, interaction = press, onChange = setDeleteNew).padding(horizontal = 16.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(t(if (p.newCount == 1) "Delete this 1 file too" else "Delete these ${p.newCount} files too", "把这 ${p.newCount} 个文件也删掉"), style = MaterialTheme.typography.bodyLarge)
                Text(
                    t("No snapshot holds them as they are now: once deleted, they can’t be recovered.", "任何快照里都没有它们现在的内容，删了找不回来。"),
                    style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            IosSwitch(checked = deleteNew, enabled = !busy, onCheckedChange = null, interaction = press)
        }
    }
}

/** One list of the preview: each file's path, and what becomes of it; fresh: the files kept unless the owner says. */
private fun LazyListScope.files(key: String, files: List<RollbackFile>, count: Int, title: String, note: String, fresh: Boolean = false) {
    if (count == 0) return
    item(key = key) {
        Column(Modifier.padding(start = 4.dp, end = 4.dp, top = 18.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, Modifier.semantics { heading() }, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            if (note.isNotEmpty()) Text(note, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
    item(key = "$key:files") {
        // One in the way is seen without opening the list: it is what holds the rollback.
        val sorted = remember(files) { files.sortedBy { !it.inTheWay } }
        var open by remember { mutableStateOf(files.size <= FOLDED_FILES + 2) }
        val shown = if (open) sorted else sorted.take(FOLDED_FILES)
        val more = count - files.size
        val rows = shown.size + (if (!open || more > 0) 1 else 0)
        Column(Modifier.fillMaxWidth().easeSize()) {
            shown.forEachIndexed { i, f -> FileRow(f, fresh, Modifier.groupRow(i, rows)) }
            if (!open) {
                val rest = count - shown.size
                Text(
                    t("Show the other $rest", "展开其余 $rest 个"),
                    Modifier.groupRow(shown.size, rows).fillMaxWidth().rowPress { open = true }.padding(horizontal = 16.dp, vertical = 13.dp),
                    style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary,
                )
            } else if (more > 0) Text(
                t("$more more not listed", "还有 $more 个没列出来"),
                Modifier.groupRow(shown.size, rows).fillMaxWidth().padding(horizontal = 16.dp, vertical = 11.dp),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun FileRow(f: RollbackFile, fresh: Boolean, modifier: Modifier) {
    Row(
        modifier.fillMaxWidth().semantics(mergeDescendants = true) {}.padding(horizontal = 16.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(visiblePath(f.path), Modifier.weight(1f), style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace))
        if (f.inTheWay) StatusPill(t("In the way", "占着位置"), Tone.Warn)
        if (f.uncommitted && !fresh) StatusPill(t("Changes lost", "改动会丢"), Tone.Warn)
        val word = when (f.change) {
            "ROLLBACK_FILE_CHANGE_REVERTED" -> t("Put back", "改回")
            "ROLLBACK_FILE_CHANGE_DELETED" -> t("Deleted", "删除")
            "ROLLBACK_FILE_CHANGE_RESTORED" -> t("Restored", "恢复")
            "ROLLBACK_FILE_CHANGE_UNSTAGED" -> t("Unstaged only", "只取消暂存")
            else -> ""
        }
        if (word.isNotEmpty() && !fresh) Text(word, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun Quiet(text: String, modifier: Modifier = Modifier) =
    Text(text, modifier.padding(horizontal = 4.dp), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)

@Composable
private fun Failure(text: String) =
    Text(text, Modifier.padding(start = 4.dp, end = 4.dp, top = 14.dp).semantics { liveRegion = LiveRegionMode.Polite }, style = MaterialTheme.typography.bodyMedium, color = aide.redText)

/** Something to know before going on, on the caution tint. */
@Composable
private fun Caution(text: String, action: (@Composable () -> Unit)? = null) {
    Column(
        Modifier.padding(top = 14.dp).fillMaxWidth().clip(RoundedCornerShape(Radius.Md)).background(aide.orangeSubtle)
            .semantics { liveRegion = LiveRegionMode.Polite }.padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface)
        action?.invoke()
    }
}

/**
 * The words a rollback puts back in the message box, to edit and send again (AppModel.prefill): only into an empty
 * one. What is being written there stays; the message is still in the conversation above, to copy.
 */
@Composable
internal fun TakePrefill(model: AppModel, s: Session, text: String, set: (String) -> Unit) {
    val words = model.prefills.collectAsState().value[s.sessionId] ?: return
    LaunchedEffect(words) {
        if (text.isBlank()) set(words)
        model.prefilled(s.sessionId)
    }
}
