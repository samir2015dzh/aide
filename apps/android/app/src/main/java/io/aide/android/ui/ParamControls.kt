package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.aide.android.api.AgentStatus
import io.aide.android.model.agentTitle
import io.aide.android.model.defaultModelChoice
import io.aide.android.model.effortLabel
import io.aide.android.model.effortMark
import io.aide.android.model.modelChoices
import io.aide.android.model.modelMaker
import io.aide.android.model.modelTag

// The composer's choices on a phone (工单 #203 B: a phone has not the desktop's room for their words): the project a new
// conversation starts in, a folder with its name, and in one pill (所有者 2026-12-30: four buttons in a row were too
// many) the model, the reasoning effort and the permission: the model maker's own logo with a very short name, the
// effort's word, a shield with a dot once it is not the default. A tap opens a sheet with every choice in full words
// and the current one ticked; a choice closes it. What Aide can't choose for the agent is there too, saying it follows
// the agent's own setting and where to change it (the desktop's, 工单 #140 P11, #180 C). The desktop keeps its chips.

/** A choice in a control's sheet: what is picked, its words, and its detail under them; short: its word side by side with the others; wide: allows everything. */
data class ParamOption(val value: String, val label: String, val sub: String = "", val short: String = label, val wide: Boolean = false)

/**
 * One control: its icon and mark, tinted once it is not the default (tuned), read out whole (described) as the icon says
 * nothing to a screen reader.
 */
@Composable
internal fun ParamButton(described: String, tuned: Boolean, onClick: () -> Unit, content: @Composable () -> Unit) {
    val fg = if (tuned) aide.onAccentSubtle else MaterialTheme.colorScheme.onSurfaceVariant
    val bg = if (tuned) aide.accentSubtle else aide.fill
    Row(
        Modifier.heightIn(min = 30.dp).clip(RoundedCornerShape(Radius.Md)).background(bg)
            .semantics(mergeDescendants = true) { contentDescription = described }
            .pressable(onClick).padding(horizontal = 6.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        CompositionLocalProvider(LocalContentColor provides fg) { content() }
    }
}

/** The small words beside a control's icon; its description says them, so they are not read twice. */
@Composable
internal fun Mark(text: String) {
    if (text.isEmpty()) return
    Text(text, Modifier.clearAndSetSemantics {}, style = IosType.Micro, fontWeight = FontWeight.Medium, maxLines = 1, softWrap = false)
}

/** A control's choices in full, the current one ticked; pick null: none to make here, only what it runs with and why. */
@Composable
internal fun ParamSheet(title: String, value: String, options: List<ParamOption>, notes: List<String>, pick: ((String) -> Unit)?, close: () -> Unit) {
    IosSheet(onDismissRequest = close, title = title) {
        Column(
            Modifier.fillMaxWidth().heightIn(max = 520.dp).verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            GroupRows(options) { o ->
                CheckRow(o.label, o.value == value, o.sub) {
                    if (pick != null && o.value != value) pick(o.value)
                    close()
                }
            }
            notes.forEach { Text(it, Modifier.padding(horizontal = 4.dp), style = IosType.Footnote, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}

/** What the desktop says where Aide can't choose something of an agent's (composer.notChosenHow). */
private fun notChosenHow(agent: String, what: String): String {
    val name = agentTitle(agent)
    return t("$name doesn't let Aide choose its $what: it runs as its own settings say; to change it, change it in $name's own settings", "$name 不让在 Aide 里选$what：这里按它自己的设置运行；要改，请在 $name 自己的设置里改")
}

/** The project a new conversation works in: a folder with the selected project name. */
@Composable
fun ProjectControl(projects: List<ParamOption>, value: String, onChange: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    val name = projects.firstOrNull { it.value == value }?.label ?: value
    ParamButton(t("Project: $name. Tap to change", "项目：$name，点按可更换"), tuned = false, onClick = { open = true }) {
        Icon(FolderIcon, null, Modifier.size(18.dp))
        if (name.isNotEmpty()) {
            Text(
                name,
                Modifier.clearAndSetSemantics {}.widthIn(max = 88.dp),
                style = IosType.Micro,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            )
        }
    }
    if (open) ParamSheet(t("Project", "项目"), value, projects, emptyList(), onChange) { open = false }
}

/**
 * One thing a conversation runs with: what it is now (shown), its choices, and its mark in the pill. pick null: nothing
 * to choose here, the notes say why.
 */
internal class Param(
    val title: String, val shown: String, val value: String, val options: List<ParamOption>, val notes: List<String> = emptyList(),
    val pick: ((String) -> Unit)? = null, val mark: @Composable () -> Unit,
)

/**
 * What a conversation runs with, in one pill beside + ("Opus · 高" and the permission's shield): one state, not three
 * buttons in a row (所有者 2026-12-30). A tap opens every choice of each, in words, on one sheet; a choice closes it.
 */
@Composable
internal fun ParamPill(params: List<Param>) {
    if (params.isEmpty()) return
    var open by remember { mutableStateOf(false) }
    val now = params.joinToString(t(", ", "，")) { t("${it.title}: ${it.shown}", "${it.title}：${it.shown}") }
    ParamButton(if (params.any { it.pick != null }) t("$now. Tap to change", "$now，点按可更换") else t("$now. Tap for more", "$now，点按查看"), tuned = false, onClick = { open = true }) {
        params.forEach { it.mark() }
    }
    if (open) IosSheet(onDismissRequest = { open = false }, title = t("What it runs with", "用什么跑"), whole = true) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            params.forEach { p -> ParamChoices(p) { open = false } }
        }
    }
}

/** One part of the pill's sheet: short choices side by side where they fit, a long list folded to what is picked until asked for. */
@Composable
private fun ParamChoices(p: Param, close: () -> Unit) {
    fun choose(v: String) {
        if (v != p.value) p.pick?.invoke(v)
        close()
    }
    var all by remember { mutableStateOf(p.options.size <= FOLD_OVER) }
    val unfold = { all = true }
    Text(p.title, Modifier.padding(start = 4.dp, top = 8.dp).semantics { heading() }, style = IosType.Footnote, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.onSurfaceVariant)
    val measure = rememberTextMeasurer()
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        // The words' widest and the segment's own edges, as Segmented draws them.
        val each = with(LocalDensity.current) { p.options.maxOf { measure.measure(it.short, IosType.Subheadline.copy(fontWeight = FontWeight.SemiBold)).size.width }.toDp() } + 8.dp
        if (p.options.size > 2 && p.options.all { it.sub.isEmpty() && it.short.length <= SHORT_WORD } && each * p.options.size <= maxWidth - 6.dp) {
            Segmented(p.options.map { it.value to it.short }, p.value) { choose(it) }
        } else Swap(all) { all -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            GroupRows(if (all) p.options else p.options.filter { it.value == p.value }.ifEmpty { p.options.take(1) }) { o ->
                CheckRow(o.label, o.value == p.value, o.sub, if (o.wide) aide.orangeText else Color.Unspecified) { choose(o.value) }
            }
            if (!all) TintedButton(onClick = unfold, Modifier.fillMaxWidth()) { Text(t("All ${p.options.size} choices", "全部 ${p.options.size} 个")) }
        } }
    }
    p.notes.forEach { Text(it, Modifier.padding(horizontal = 4.dp), style = IosType.Footnote, color = MaterialTheme.colorScheme.onSurfaceVariant) }
}

/** A list longer than this opens folded, so that what comes after it on the sheet is seen. */
private const val FOLD_OVER = 6
private const val SHORT_WORD = 10

/**
 * The model (工单 #98, #99, as the desktop's modelOptions): its maker's logo and a very short name ("Carbon", "Opus"),
 * the sheet listing each model's specific one, the default naming the one it runs. An ACP agent (DSH) says its models
 * only in a session: until its first here (ranHere) the sheet says so; one whose sessions offer none says that. An
 * agent that lists none and lets Aide choose none (Claude Code or Codex not read yet) follows its own setting, said so.
 */
internal fun modelParam(agent: String, a: AgentStatus?, value: String, ranHere: Boolean, onChange: (String) -> Unit): Param {
    val name = agentTitle(agent)
    val title = t("Model", "模型")
    val models = a?.models.orEmpty()
    val later = if (models.isEmpty() && a?.allModels != true) {
        if (ranHere) t("$name's sessions offer no choice of model: it runs as its own settings say", "$name 的会话没有提供模型选项：按它自己的设置运行")
        else t("$name names its models only in a session: send the first message with the default model, then its models on this machine are listed here", "$name 只在会话里告诉可用的模型：先用默认模型发出第一条，之后这里列出它在这台机器上的实际模型")
    } else null
    val def = defaultModelChoice(a)
    val choices = modelChoices(agent, models, value)
    val picked = if (value.isEmpty()) def else choices.firstOrNull { it.value == value }
    val maker = picked?.let { modelMaker(listOf(it.value, it.detail, it.title).joinToString(" ")) }
    val fixed = models.isEmpty() && later == null
    val tag = picked?.let { modelTag(it.title, choices.map { c -> c.title }) }.orEmpty().ifEmpty { if (fixed) "" else t("Default", "默认") }
    val mark = @Composable {
        AppFace(maker ?: agent, 16)
        Mark(tag)
    }
    if (fixed) return Param(title, t("as $name is set", "跟随 $name"), "", listOf(ParamOption("", t("$name's own", "跟随 $name"), def?.title.orEmpty())), listOf(notChosenHow(agent, t("model", "模型"))), mark = mark)
    val defTitle = def?.let { t("Default · ${it.title}", "默认 · ${it.title}") } ?: t("Default model", "默认模型")
    val options = listOf(ParamOption("", defTitle, def?.detail.orEmpty())) +
        choices.map { ParamOption(it.value, it.title, it.detail.ifEmpty { if (it.unknown) t("specific model unknown", "具体型号未知") else "" }) }
    return Param(title, if (value.isEmpty()) defTitle else picked?.title ?: value, value, options, listOfNotNull(later), onChange, mark)
}

/**
 * The reasoning effort (工单 #180 C, #197, #203 A): its word, the sheet the efforts of the model chosen (the default
 * model's when none is). A model that takes none: followed by the agent's own, with why (a model that takes one is the
 * way, when there is one).
 */
internal fun effortParam(agent: String, efforts: List<String>, value: String, why: String? = null, onChange: (String) -> Unit): Param {
    val name = agentTitle(agent)
    val title = t("Reasoning effort", "推理强度")
    val mark = @Composable { if (value.isNotEmpty()) Mark("· " + effortMark(value)) }
    if (efforts.isEmpty()) return Param(title, if (value.isNotEmpty()) effortLabel(value) else t("as $name is set", "跟随 $name"), "", listOf(ParamOption("", t("$name's own", "跟随 $name"))), listOf(why ?: notChosenHow(agent, t("reasoning effort", "推理强度"))), mark = mark)
    val def = t("Default effort", "默认强度")
    return Param(title, if (value.isNotEmpty()) effortLabel(value) else def, value, listOf(ParamOption("", def, short = t("Default", "默认"))) + efforts.map { ParamOption(it, effortLabel(it)) }, pick = onChange, mark = mark)
}

/**
 * The permission or mode (工单 #89, #180 C): a shield, a dot on it once another than the default is chosen, in the
 * caution colour when it allows more than the project or full access. options: its default first; none, the agent's
 * own, said so.
 */
internal fun modeParam(agent: String, title: String, value: String, options: List<ParamOption>, caution: Boolean, onChange: (String) -> Unit): Param {
    val name = agentTitle(agent)
    val mark = @Composable {
        val color = if (caution) Warning else if (value.isNotEmpty()) aide.onAccentSubtle else LocalContentColor.current
        Box(Modifier.padding(start = 2.dp)) {
            Icon(ShieldIcon, null, Modifier.size(17.dp), tint = color)
            if (value.isNotEmpty() || caution) Box(Modifier.align(Alignment.TopEnd).size(6.dp).clip(CircleShape).background(color))
        }
    }
    if (options.isEmpty()) return Param(title, t("as $name is set", "跟随 $name"), "", listOf(ParamOption("", t("$name's own", "跟随 $name"))), listOf(notChosenHow(agent, title)), mark = mark)
    return Param(title, options.firstOrNull { it.value == value }?.label ?: value, value, options.map { if (it.value == "danger-full-access" || it.value == "bypassPermissions") it.copy(wide = true) else it }, pick = onChange, mark = mark)
}

private fun icon(name: String, path: String): ImageVector =
    ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f).addPath(addPathNodes(path), fill = SolidColor(Color.Black)).build()

/** Material's shield: the permission. */
private val ShieldIcon: ImageVector = icon("Shield", "M12,1L3,5v6c0,5.55 3.84,10.74 9,12c5.16,-1.26 9,-6.45 9,-12V5L12,1z")

/** Material's folder: the project. */
private val FolderIcon: ImageVector = icon("Folder", "M10,4H4c-1.1,0 -1.99,0.9 -1.99,2L2,18c0,1.1 0.9,2 2,2h16c1.1,0 2,-0.9 2,-2V8c0,-1.1 -0.9,-2 -2,-2h-8l-2,-2z")
