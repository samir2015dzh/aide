package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.widthIn
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.model.World
import io.aide.android.model.manyMachines

// Whose sessions are whose (the owner's rule, 2026-11-21; model/MachineScope.kt): shown only while there
// are several machines.

/** A session's machine where its title is: with several machines, which one it is on; with one, nothing. */
@Composable
fun MachineTag(world: World, machineId: String) {
    if (!manyMachines(world.machines.size)) return
    Text(
        world.machineName(machineId), Modifier.clip(CircleShape).background(aide.fill2).padding(horizontal = 8.dp, vertical = 1.dp),
        style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

/** Where what is written goes, by the way to write it (take over, message), while there are several machines. */
@Composable
fun WritesTo(
    world: World,
    machineId: String,
    modifier: Modifier = Modifier,
    style: androidx.compose.ui.text.TextStyle = MaterialTheme.typography.bodySmall,
) {
    if (!manyMachines(world.machines.size)) return
    val name = world.machineName(machineId)
    Text(t("Goes to the session on $name", "发往 $name 上的这个会话"), modifier, style = style, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

/**
 * One machine's sessions, or all: a scrollable row of Fluent capsules, each with its non-archived count
 * (matching World.buckets), while there are several machines.
 */
@Composable
fun MachineFilter(world: World, picked: String?, pick: (String?) -> Unit) {
    if (!manyMachines(world.machines.size)) return
    val (all, counts) = machineCounts(world.sessions.values)
    val machines = world.machines.sortedBy { it.machineName.lowercase() }
    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        FilterCapsule(t("All", "全部"), all, picked == null) { pick(null) }
        machines.forEach { m ->
            FilterCapsule(m.machineName.ifEmpty { m.machineId.take(12) }, counts[m.machineId] ?: 0, picked == m.machineId) { pick(m.machineId) }
        }
    }
}

@Composable
internal fun FilterCapsule(label: String, count: Int? = null, picked: Boolean, onClick: () -> Unit) {
    val bg = if (picked) aide.accent else aide.card
    val fg = if (picked) aide.onAccent else MaterialTheme.colorScheme.onSurface
    val combined = if (count != null) "$label  $count" else label
    Row(
        Modifier.clip(CircleShape).background(bg)
            .border(if (picked) 0.dp else 1.dp, if (picked) Color.Transparent else aide.cardEdge, CircleShape)
            .semantics { text = AnnotatedString(combined); selected = picked }
            .dimPress(onClick = onClick).padding(horizontal = 14.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            label,
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.SemiBold,
            color = fg,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.clearAndSetSemantics {}.widthIn(max = 160.dp),
        )
        if (count != null) {
            Text(
                "  $count",
                style = MaterialTheme.typography.labelLarge,
                color = fg.copy(alpha = if (picked) 0.8f else 0.55f),
                maxLines = 1,
                modifier = Modifier.clearAndSetSemantics {},
            )
        }
    }
}

/** A list's group of one machine's sessions. */
@Composable
fun MachineGroupHeader(name: String, count: Int) {
    Text("$name · $count", Modifier.padding(start = 16.dp, top = 14.dp, bottom = 4.dp), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
}

/**
 * The machine filter's counts (工单 #221): the sessions the home list shows, all and by machine — an archived one counts
 * on none, as the list's buckets leave it out (it has its own place, the archived section).
 */
internal fun machineCounts(sessions: Collection<Session>): Pair<Int, Map<String, Int>> {
    val listed = sessions.filter { it.status != SessionStatus.ARCHIVED }
    return listed.size to listed.groupingBy { it.machineId }.eachCount()
}
