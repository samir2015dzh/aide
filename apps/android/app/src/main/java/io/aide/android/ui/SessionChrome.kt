package io.aide.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.aide.android.model.World

// One frame for every kind of session page (安卓 UI 统一稿 B): Aide's own, DSH's and the read-only Claude / Antigravity
// ones show the same top bar (the app's face with the state's dot on its corner, the title, "state · model · project"
// and the machine's tag), the same strip under it (where it works, and on its right what can be done with it here),
// and above the bottom, while a turn runs, the same run bar with 打断. They differ only in what each can do.

/** A session page's lead: its app's 34dp face, its state's [dot] on the corner. */
@Composable
fun SessionLead(agent: String, dot: @Composable () -> Unit) {
    Box {
        AgentFace(agent, 34)
        Box(Modifier.align(Alignment.BottomEnd).offset(x = 2.dp, y = 2.dp)) { dot() }
    }
}

/** A state's dot for a face's corner, ringed in the card's colour: filled, or a hollow ring while out of reach. */
@Composable
fun CornerDot(color: Color, ring: Boolean = false) {
    val base = Modifier.size(12.dp).background(aide.card, CircleShape).padding(2.dp)
    Box(if (ring) base.border(1.5.dp, color, CircleShape) else base.background(color, CircleShape))
}

/**
 * The bar's title: the session's name, under it "state · model · project" and the machine's tag; that line folded away
 * while the page's bar is (showSub false, 工单 #295 条目 4).
 */
@Composable
fun SessionTitle(title: String, sub: String, world: World, machineId: String, showSub: Boolean = true) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis)
        AnimatedVisibility(showSub, enter = fadeIn() + expandVertically(), exit = fadeOut() + shrinkVertically()) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            if (sub.isNotEmpty()) Text(
                sub,
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            MachineTag(world, machineId)
        }
        }
    }
}

/** "a · b · c" of the parts that are there. */
fun subLine(vararg parts: String): String = parts.filter { it.isNotEmpty() }.joinToString(" · ")

/**
 * Under the bar: where the session works, and on its right what can be done with it from here (接管中, 只读).
 * Nothing when neither is known. menu: what the tag opens.
 */
@Composable
fun SessionContextStrip(path: String, tag: String? = null, tone: Tone = Tone.Quiet, menu: List<MenuEntry> = emptyList()) {
    if (path.isEmpty() && tag == null) return
    Row(
        Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, top = 8.dp, bottom = 2.dp)
            .heightIn(min = 32.dp).clip(RoundedCornerShape(Radius.Md)).background(aide.fill)
            .semantics(mergeDescendants = true) {}
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(AideIcons.Folder, null, Modifier.size(15.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        HSpace(8)
        Text(
            path,
            Modifier.weight(1f),
            style = MaterialTheme.typography.labelSmall,
            fontFamily = FontFamily.Monospace,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (tag != null) {
            HSpace(8)
            var open by remember { mutableStateOf(false) }
            val drawn = Modifier.clip(RoundedCornerShape(Radius.Md)).background(if (tone == Tone.Quiet) aide.inset else toneSubtleFill(tone))
            Box {
                Row(
                    (if (menu.isEmpty()) drawn else Modifier.pressableArea(drawn) { open = true }).padding(start = 8.dp, end = if (menu.isEmpty()) 8.dp else 4.dp, top = 2.dp, bottom = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(tag, style = IosType.Micro, fontWeight = FontWeight.SemiBold, color = toneColor(tone), maxLines = 1)
                    if (menu.isNotEmpty()) Icon(AideIcons.ChevronDown, null, Modifier.size(13.dp), tint = toneColor(tone))
                }
                IosMenu(open, { open = false }, menu.map { e -> e.copy(onClick = { open = false; e.onClick() }) })
            }
        }
    }
}

/**
 * Above the bottom while a turn runs in a session that takes no message from here: what it does, and 打断 on its right.
 * With a message box, the box itself shows both.
 */
@Composable
fun RunBar(text: String, interrupt: () -> Unit) {
    Box(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp).aideCard(CircleShape).sweepBar(aide.accent, true)) {
        Row(Modifier.fillMaxWidth().padding(start = 14.dp, end = 6.dp, top = 4.dp, bottom = 4.dp).heightIn(min = 36.dp), verticalAlignment = Alignment.CenterVertically) {
            PulseDot(aide.accent, 8.dp)
            HSpace(8)
            Text(text, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
            HSpace(8)
            TintedButton(onClick = interrupt, destructive = true) { Text(t("Interrupt", "打断")) }
        }
    }
}

/** At the bottom of a page that can't be written to from here: why, and where it can. */
@Composable
fun ReadOnlyFooter(text: String) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)
            .heightIn(min = 48.dp).clip(RoundedCornerShape(Radius.Lg)).background(aide.fill)
            .semantics(mergeDescendants = true) {}
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
    ) {
        Icon(AideIcons.Lock, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        HSpace(8)
        Text(text, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}
