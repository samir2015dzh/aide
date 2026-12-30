package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.Machine
import io.aide.android.api.Room
import io.aide.android.api.RoomMember
import io.aide.android.api.RoomMessage
import io.aide.android.api.RoomPatch
import io.aide.android.model.Bot
import io.aide.android.model.Usable

// How a room is run and who is in it, each behind one tap in its bar (所有者 2026-12-30): what stood over every room's
// messages. Only what can be done to it now (stop, pause, reveal) keeps a line there, while it can be done.

/** The modes in their order: id and name. */
internal val ROOM_MODES = listOf(MANUAL, DESIGNATED, PARALLEL, ROUNDTABLE, INDEPENDENT, LIGHT)

internal fun modeName(id: String): String = when (id) {
    DESIGNATED -> t("Designated", "指定发言")
    PARALLEL -> t("Parallel", "并行并发")
    ROUNDTABLE -> t("Round table", "自主圆桌")
    INDEPENDENT -> t("Blind review", "独立盲审")
    LIGHT -> t("Light chat", "轻聊")
    else -> t("Manual @", "手动 @")
}

/** What a mode does, in a line: whom a message wakes (the machine's select_wakes_for_mode) and what comes after. */
internal fun modeLine(id: String): String = when (id) {
    DESIGNATED -> t("With no @, one member you choose answers.", "没 @ 谁时，由你指定的那个成员回答。")
    PARALLEL -> t("With no @, every message goes to all members at once.", "没 @ 谁时，每条消息同时发给所有成员，各答各的。")
    ROUNDTABLE -> t("Bots hand on to each other by @, else in order, up to the round limit.", "bot 之间 @ 谁就接力给谁，没 @ 就按顺序轮流，到轮次上限收尾。")
    INDEPENDENT -> t("Members answer without seeing each other; the answers are summed up together once all are in, or when you reveal them.", "各自作答，互相看不到；答完或你点揭晓后，一起汇总。")
    LIGHT -> t("Quick questions: whom you @ answers; with no @, every member answers briefly.", "快速问答：@ 谁谁回；没 @ 时每个成员简短回一句。")
    else -> t("Only the bots you @ act; when bots @ each other it is a suggestion, for you to hand on.", "只有你 @ 到的才会动；bot 之间 @ 只是建议，由你决定转不转。")
}

/** The members in the order they speak in: the one set, then the rest as they were added (the machine's ordered_members). */
internal fun speakers(r: Room): List<RoomMember> =
    (r.speakerOrder.mapNotNull { k -> r.members.firstOrNull { it.botKey == k } } + r.members).distinctBy { it.botKey }

/** Whom the owner's next message wakes, as its machine picks them: those named, else as the mode says. */
internal fun roomWakes(r: Room, mentions: List<String>): List<RoomMember> {
    val all = speakers(r)
    if (mentions.isNotEmpty()) return all.filter { it.botKey in mentions }
    return when (r.mode) {
        DESIGNATED -> listOfNotNull(r.members.firstOrNull { it.botKey == r.defaultSpeaker } ?: r.members.firstOrNull())
        PARALLEL, INDEPENDENT, LIGHT -> all
        ROUNDTABLE -> all.take(1)
        else -> emptyList()
    }
}

/** What the box says while it is empty: whom the message wakes; with nobody, only what it is for (the box says so over it). */
internal fun roomPlaceholder(r: Room, mentions: List<String>): String {
    val light = r.mode == LIGHT
    val woken = roomWakes(r, mentions)
    val say = if (light) t("Light chat…", "轻聊一句…") else t("Say something…", "在房间里说…")
    if (woken.isEmpty()) return say
    val who = if (woken.size > 2 && woken.size == r.members.size) t("all ${woken.size} members", "全部 ${woken.size} 个成员") else woken.joinToString(t(", ", "、")) { it.name }
    return say + t(" (wakes $who)", "（会叫醒 $who）")
}

/** Whether a blind review's answers are still withheld: asked, and neither all in nor revealed. */
internal fun blindOpen(msgs: List<RoomMessage>): Boolean {
    val last = msgs.lastOrNull { it.blindRoundId.isNotEmpty() }?.blindRoundId ?: return false
    return msgs.none { it.blindSummary && it.blindRoundId == last }
}

/** A member who can't be reached now: its machine is off, or it can't take work. */
internal fun memberOffline(m: RoomMember, bots: List<Bot>, machines: List<Machine>): Boolean {
    val mach = machines.firstOrNull { it.machineId == m.machineId }
    val b = bots.firstOrNull { it.key == m.botKey }
    return (mach != null && !mach.online && !mach.local) || (b != null && b.state.usable == Usable.NO)
}

/** How the room is run, in the bar: its mode (a round table's limit with it); a tap opens the choices. */
@Composable
internal fun RoomModeButton(r: Room, onClick: () -> Unit) {
    val mode = r.mode.ifEmpty { MANUAL }
    val words = if (mode == ROUNDTABLE) t("Round table · ${r.maxRounds}", "圆桌 · ${r.maxRounds} 轮") else modeName(mode)
    val said = t("How this room is run: ", "讨论方式：") + words
    Row(
        Modifier.pressableArea(Modifier.clip(CircleShape).background(aide.fill), onClick = onClick).semantics { contentDescription = said }.padding(start = 12.dp, end = 8.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        WordFade(words) { Text(it, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurface, maxLines = 1) }
        HSpace(3)
        Icon(AideIcons.ChevronDown, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun SheetBody(content: @Composable ColumnScope.() -> Unit) =
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(bottom = 24.dp), content = content)

/** The six modes, each with what it does; under them what the one picked asks for: its speaker, or its rounds and order. */
@Composable
internal fun RoomModeSheet(r: Room, bots: List<Bot>, update: (RoomPatch) -> Unit, close: () -> Unit) {
    val mode = r.mode.ifEmpty { MANUAL }
    IosSheet(onDismissRequest = close, title = t("How this room is run", "讨论方式"), whole = true) {
        SheetBody {
            GroupRows(ROOM_MODES) { id ->
                CheckRow(modeName(id), id == mode, modeLine(id)) {
                    if (id != mode) update(RoomPatch(r.roomId, mode = id, defaultSpeaker = if (id == DESIGNATED) r.defaultSpeaker.ifEmpty { r.members.firstOrNull()?.botKey.orEmpty() } else null))
                }
            }
            Reveal(mode == DESIGNATED && r.members.isNotEmpty()) {
                val current = r.defaultSpeaker.ifEmpty { r.members.firstOrNull()?.botKey.orEmpty() }
                SectionHeader(t("Who answers when nobody is named", "没 @ 谁时由谁回答"))
                GroupRows(r.members) { m -> CheckRow(m.name, m.botKey == current) { update(RoomPatch(r.roomId, defaultSpeaker = m.botKey)) } }
            }
            Reveal(mode == ROUNDTABLE) {
                Row(Modifier.fillMaxWidth().padding(top = 16.dp).aideCard().padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(t("Round limit: up to ${r.maxRounds}", "轮次上限：最多 ${r.maxRounds} 轮"), Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                    IosStepper(r.maxRounds > 1, r.maxRounds < 20, { update(RoomPatch(r.roomId, maxRounds = r.maxRounds - 1)) }, { update(RoomPatch(r.roomId, maxRounds = r.maxRounds + 1)) })
                }
                val order = speakers(r)
                if (order.size > 1) {
                    SectionHeader(t("Speaking order", "发言顺序"))
                    GroupRows(order, inset = 52.dp) { m ->
                        val i = order.indexOf(m)
                        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                            Text("${i + 1}", Modifier.width(18.dp), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            HSpace(18)
                            Text(m.name, Modifier.weight(1f), style = IosType.Body, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            if (i > 0) BarButton({
                                val next = order.map { it.botKey }.toMutableList().also { it.add(i - 1, it.removeAt(i)) }
                                update(RoomPatch(r.roomId, speakerOrder = next, setSpeakerOrder = true))
                            }) { Icon(AideIcons.ChevronUp, t("${m.name} speaks earlier", "让 ${m.name} 提前发言"), Modifier.size(18.dp)) }
                        }
                    }
                }
            }
        }
    }
}

/** Who is in the room, each with how it stands. */
@Composable
internal fun RoomMembersSheet(r: Room, bots: List<Bot>, machines: List<Machine>, close: () -> Unit) {
    IosSheet(onDismissRequest = close, title = t("Members (${r.members.size})", "成员（${r.members.size}）")) {
        SheetBody {
            GroupRows(r.members, inset = 60.dp) { m ->
                val b = bots.firstOrNull { it.key == m.botKey }
                Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                    if (b != null) BotFace(b, 32, dot = true) else Box(Modifier.size(32.dp).clip(CircleShape).background(aide.inset))
                    HSpace(12)
                    Column(Modifier.weight(1f)) {
                        Text(m.name, style = IosType.Body, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        b?.state?.line?.takeIf { it.isNotEmpty() && it != b.state.word }?.let { Text(it, style = IosType.Footnote, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                    }
                    HSpace(8)
                    if (memberOffline(m, bots, machines)) StatusPill(t("Offline", "离线"), Tone.Warn) else if (b != null) BotPill(b)
                }
            }
        }
    }
}

/** While the room runs, is paused, was stopped, or holds back a blind review's answers: that, and what can be done. */
@Composable
internal fun RoomRunBar(r: Room, blind: Boolean, pause: () -> Unit, stop: () -> Unit, resume: () -> Unit, reveal: () -> Unit) {
    val told = blind || r.run == "ROOM_RUN_RUNNING" || r.run == "ROOM_RUN_PAUSED" || r.run == "ROOM_RUN_STOPPED_LIMIT"
    RevealOf((r to blind).takeIf { told }) { (r, blind) ->
        val running = r.run == "ROOM_RUN_RUNNING"
        val paused = r.run == "ROOM_RUN_PAUSED"
        Row(Modifier.fillMaxWidth().background(aide.fill).padding(start = 16.dp, end = 10.dp, top = 6.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Box(Modifier.weight(1f)) {
                StatusPill(if (blind && !running && !paused) t("Answers are held back until all are in", "答案先不公开，等都答完") else roomLine(r), if (running) Tone.Live else Tone.Quiet)
            }
            if (running && r.mode == ROUNDTABLE) TintedButton(pause) { Text(t("Pause", "暂停")) }
            if (running) TintedButton(stop, destructive = true) { Text(t("Stop…", "停止…")) }
            if (paused) TintedButton(resume) { Text(t("Resume", "继续")) }
            if (blind) TintedButton(reveal) { Text(t("Reveal", "揭晓汇总")) }
        }
    }
}

/** Its topics, one line that scrolls sideways; only where there is more than one. */
@Composable
internal fun RoomTopics(topics: List<Room>, current: String, open: (Room) -> Unit) {
    if (topics.size < 2) return
    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        topics.forEach { tp -> FilterCapsule(if (tp.parentRoomId.isNotEmpty()) tp.topicTitle.ifEmpty { tp.name } else t("Main", "主话题"), null, tp.roomId == current) { if (tp.roomId != current) open(tp) } }
    }
}

/**
 * Whom to name, in the box's row: each member a chip while they all fit beside the buttons, else one 「@ 点名」 that
 * lists them, its words then the ones named.
 */
@Composable
internal fun RoomMentions(members: List<RoomMember>, named: List<String>, toggle: (String) -> Unit) = BoxWithConstraints {
    val measure = rememberTextMeasurer()
    val style = IosType.Footnote.copy(fontWeight = FontWeight.SemiBold)
    val density = LocalDensity.current
    // As wide as each is when picked (its check, its words in semibold), so picking one never folds the row.
    val fits = remember(members, maxWidth, density) {
        with(density) { members.sumOf { (measure.measure("@" + it.name, style, maxLines = 1).size.width.toDp() + 38.dp + 6.dp).value.toDouble() } } <= maxWidth.value
    }
    if (fits) Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
        members.forEach { m -> ToggleChip("@" + m.name, m.botKey in named) { toggle(m.botKey) } }
    } else Box {
        var open by remember { mutableStateOf(false) }
        val on = named.isNotEmpty()
        val words = when {
            !on -> t("@ Name", "@ 点名")
            named.size == 1 -> "@" + (members.firstOrNull { it.botKey == named.first() }?.name ?: "")
            else -> t("@ ${named.size} members", "@ ${named.size} 个成员")
        }
        ToggleChip(words, on) { open = true }
        IosMenu(open, { open = false }, members.map { m -> MenuEntry("@" + m.name, checked = m.botKey in named) { toggle(m.botKey) } })
    }
}
