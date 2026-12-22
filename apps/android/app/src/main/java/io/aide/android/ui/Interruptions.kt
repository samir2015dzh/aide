package io.aide.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.Interruption
import io.aide.android.model.InterruptionActs
import io.aide.android.model.InterruptionWhy
import io.aide.android.model.World
import io.aide.android.model.continueMessageId
import io.aide.android.model.displayTitle
import io.aide.android.model.interruptionDetail
import io.aide.android.model.interruptionResumes
import io.aide.android.model.interruptionTitle
import java.time.Instant

/** How many of 未完成 Home shows before 查看全部. */
internal const val UNFINISHED_PREVIEW = 3

/** How many list items [unfinishedSection] puts in for n sessions: its heading, its rows, and the line that shows them all. */
internal fun unfinishedItems(n: Int, all: Boolean): Int =
    if (n == 0) 0 else 1 + (if (all) n else minOf(n, UNFINISHED_PREVIEW)) + (if (n > UNFINISHED_PREVIEW) 1 else 0)

/**
 * 「未完成」 on Home (工单 #306), as the desktop's overview: every session whose last turn broke off, the newest first,
 * each with why and 「继续」, in the same session; one the machine resumes by itself says when instead. It leaves as its
 * turn starts; one that could not go on says why in its row and stays. A tap opens it, a long press archives or pins it.
 */
internal fun LazyListScope.unfinishedSection(
    items: List<Interruption>, world: World, acts: InterruptionActs, model: AppModel, all: Boolean, setAll: (Boolean) -> Unit, open: (String) -> Unit,
) {
    if (items.isEmpty()) return
    item(key = "h-unfinished", contentType = "heading") { SectionHeader(t("Unfinished", "未完成"), count = items.size, tone = Tone.Warn) }
    val shown = if (all) items else items.take(UNFINISHED_PREVIEW)
    itemsIndexed(shown, key = { _, i -> "unfinished-${i.session.sessionId}" }, contentType = { _, _ -> "unfinished" }) { n, i ->
        Column(Modifier.animateItem(fadeInSpec = tween(Motion.Medium), placementSpec = Motion.spring(IntOffset.VisibilityThreshold), fadeOutSpec = tween(Motion.Short)).groupRow(n, shown.size, inset = 16.dp)) {
            UnfinishedRow(
                i, world, pending = i.session.sessionId in acts.busy, error = acts.errors[continueMessageId(i.session)],
                goOn = { model.continueInterrupted(i.session) }, dismiss = { model.dismissInterruption(i.session) },
                archive = { model.archiveFromList(i.session) }, pin = { model.togglePinned(i.session) },
            ) { open(i.session.sessionId) }
        }
    }
    if (items.size > UNFINISHED_PREVIEW) {
        item(key = "unfinished-toggle") {
            Text(
                if (all) t("Show fewer", "收起") else t("Show all ${items.size}", "查看全部 ${items.size} 个"),
                style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary,
                modifier = Modifier.dimPress { setAll(!all) }.padding(vertical = 10.dp, horizontal = 16.dp),
            )
        }
    }
}

@Composable
private fun UnfinishedRow(
    i: Interruption, world: World, pending: Boolean, error: String?,
    goOn: () -> Unit, dismiss: () -> Unit, archive: () -> Unit, pin: () -> Unit, open: () -> Unit,
) {
    val s = i.session
    val now = Instant.now()
    val gray = MaterialTheme.colorScheme.onSurfaceVariant
    val detail = listOfNotNull(
        interruptionDetail(i, now).ifEmpty { null },
        if (error == null && !world.stateKnown(s)) unreachableNow(world, s) else null,
    ).joinToString(" · ")
    RowWithMenu(s, archive, pin, open) { press ->
        Column(Modifier.fillMaxWidth().then(press).padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(displayTitle(s), style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                HSpace(8)
                Text(relativeTime(i.at.toString()), style = MaterialTheme.typography.bodyMedium, color = gray, maxLines = 1)
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                WhyChip(i.why)
                Text("${world.projectTitle(s.machineId, s.projectId)} · ${world.machineName(s.machineId)}", style = MaterialTheme.typography.bodySmall, color = gray, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (detail.isNotEmpty()) Text(detail, style = MaterialTheme.typography.bodySmall, color = gray, maxLines = 3, overflow = TextOverflow.Ellipsis)
            AnimatedVisibility(error != null) { Text(error.orEmpty(), style = MaterialTheme.typography.bodySmall, color = aide.redText) }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                when {
                    i.continues -> TintedButton(onClick = goOn, enabled = !pending) { Text(if (pending) t("Continuing…", "正在继续…") else t("Continue", "继续"), maxLines = 1) }
                    i.resumesAt != null -> Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                        Icon(AideIcons.Clock, null, Modifier.size(14.dp), tint = gray)
                        Text(interruptionResumes(i.resumesAt, now), style = MaterialTheme.typography.bodySmall, color = gray)
                    }
                    else -> Text(world.senderName(s).let { t("Started by $it, which has to go on with it", "由 $it 派出，要它来接着做") }, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall, color = gray)
                }
                PlainButton(onClick = dismiss, enabled = !pending, contentPadding = PaddingValues(horizontal = 10.dp, vertical = 7.dp)) { Text(t("Dismiss", "忽略"), maxLines = 1) }
            }
        }
    }
}

/** Why it broke off, in a word: red for a failure, orange for the quota and work not done, gray for the owner's own stop. */
@Composable
private fun WhyChip(why: InterruptionWhy) {
    val (bg, fg) = when (why) {
        InterruptionWhy.Exited, InterruptionWhy.Network, InterruptionWhy.Failed -> aide.redSubtle to aide.redText
        InterruptionWhy.Quota, InterruptionWhy.Unfinished -> aide.orangeSubtle to aide.orangeText
        InterruptionWhy.Stopped, InterruptionWhy.Unknown -> aide.fill to MaterialTheme.colorScheme.onSurfaceVariant
    }
    Text(
        interruptionTitle(why), Modifier.clip(CircleShape).background(bg).padding(horizontal = 8.dp, vertical = 2.dp),
        style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold, color = fg, maxLines = 1,
    )
}

private fun unreachableNow(world: World, s: Session): String = world.machineName(s.machineId).let { t("$it can’t be reached now", "$it 现在连不上") }
