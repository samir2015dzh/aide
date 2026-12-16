package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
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

// The composer's choices on a phone (工单 #203 B: a phone has not the desktop's room for their words): the project,
// the model, the reasoning effort and the permission (mode) a new conversation starts with, each an icon people know —
// a folder, the model maker's own logo with a very short name beside it, a gauge with the effort's mark, a shield with a
// dot once it is not the default — in one line under the box, which keeps its width. A tap opens a sheet with every
// choice in full words and the current one ticked; a choice closes it. What Aide can't choose for the agent opens too,
// saying it follows the agent's own setting and where to change it (the desktop's, 工单 #140 P11, #180 C). The desktop
// keeps its chips with words.

/** A choice in a control's sheet: what is picked, its words, and its detail under them. */
data class ParamOption(val value: String, val label: String, val sub: String = "")

/**
 * One control: its icon and mark, tinted once it is not the default (tuned) or allows more than the project (caution),
 * read out whole (described) as the icon says nothing to a screen reader.
 */
@Composable
internal fun ParamButton(described: String, tuned: Boolean, caution: Boolean = false, onClick: () -> Unit, content: @Composable () -> Unit) {
    val fg = when {
        caution -> Warning
        tuned -> aide.blueOnSubtle
        else -> MaterialTheme.colorScheme.onSurfaceVariant
    }
    val bg = when {
        caution -> aide.orangeSubtle
        tuned -> aide.accentSubtle
        else -> aide.fill
    }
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
 * The model (工单 #98, #99, as the desktop's modelOptions): its maker's logo and a very short name ("Carbon", "Opus"),
 * the sheet listing each model's specific one, the default naming the one it runs. An ACP agent (DSH) says its models
 * only in a session: until its first here (ranHere) the sheet says so; one whose sessions offer none says that. An
 * agent that lists none and lets Aide choose none (Claude Code or Codex not read yet) follows its own setting, said so.
 * onChange null: shown, not chosen here.
 */
@Composable
fun ModelControl(agent: String, a: AgentStatus?, value: String, ranHere: Boolean, onChange: ((String) -> Unit)?) {
    var open by remember { mutableStateOf(false) }
    val name = agentTitle(agent)
    val models = a?.models.orEmpty()
    val later = if (models.isEmpty() && a?.allModels != true) {
        if (ranHere) t("$name's sessions offer no choice of model: it runs as its own settings say", "$name 的会话没有提供模型选项：按它自己的设置运行")
        else t("$name names its models only in a session: send the first message with the default model, then its models on this machine are listed here", "$name 只在会话里告诉可用的模型：先用默认模型发出第一条，之后这里列出它在这台机器上的实际模型")
    } else null
    val fixed = models.isEmpty() && later == null
    val def = defaultModelChoice(a)
    val choices = modelChoices(agent, models, value)
    val picked = if (value.isEmpty()) def else choices.firstOrNull { it.value == value }
    val defTitle = def?.let { t("Default · ${it.title}", "默认 · ${it.title}") } ?: t("Default model", "默认模型")
    val shown = when {
        fixed -> t("as $name is set", "跟随 $name")
        value.isEmpty() -> defTitle
        else -> picked?.title ?: value
    }
    val maker = picked?.let { modelMaker(listOf(it.value, it.detail, it.title).joinToString(" ")) }
    val tag = picked?.let { modelTag(it.title, choices.map { c -> c.title }) }.orEmpty().ifEmpty { if (fixed) "" else t("Default", "默认") }
    ParamButton(
        if (fixed || onChange == null) t("Model: $shown. Tap for more", "模型：$shown，点按查看") else t("Model: $shown. Tap to change", "模型：$shown，点按可更换"),
        tuned = value.isNotEmpty(), onClick = { open = true },
    ) {
        AppFace(maker ?: agent, 16)
        Mark(tag)
    }
    if (!open) return
    val unknown = t("specific model unknown", "具体型号未知")
    if (fixed) {
        ParamSheet(t("Model", "模型"), "", listOf(ParamOption("", t("$name's own", "跟随 $name"), def?.title.orEmpty())), listOf(notChosenHow(agent, t("model", "模型"))), null) { open = false }
        return
    }
    val options = listOf(ParamOption("", defTitle, def?.detail.orEmpty())) +
        choices.map { ParamOption(it.value, it.title, it.detail.ifEmpty { if (it.unknown) unknown else "" }) }
    ParamSheet(t("Model", "模型"), value, options, listOfNotNull(later), onChange) { open = false }
}

/**
 * The reasoning effort (工单 #180 C, #197, #203 A): a gauge with the effort's mark, the sheet the efforts of the model
 * chosen (the default model's when none is). A model that takes none: followed by the agent's own, with why (a model
 * that takes one is the way, when there is one). onChange null: what a conversation runs with, shown, not chosen here.
 */
@Composable
fun EffortControl(agent: String, efforts: List<String>, value: String, why: String? = null, onChange: ((String) -> Unit)?) {
    var open by remember { mutableStateOf(false) }
    val name = agentTitle(agent)
    val what = t("Reasoning effort", "推理强度")
    val fixed = onChange != null && efforts.isEmpty()
    val shown = when {
        value.isNotEmpty() -> effortLabel(value)
        fixed -> t("as $name is set", "跟随 $name")
        else -> t("Default effort", "默认强度")
    }
    ParamButton(
        if (onChange == null || fixed) t("$what: $shown. Tap for more", "$what：$shown，点按查看") else t("$what: $shown. Tap to change", "$what：$shown，点按可更换"),
        tuned = value.isNotEmpty(), onClick = { open = true },
    ) {
        Icon(GaugeIcon, null, Modifier.size(18.dp))
        Mark(effortMark(value))
    }
    if (!open) return
    when {
        onChange == null -> ParamSheet(what, value, listOf(ParamOption(value, shown)), listOf(t("A conversation's effort is chosen as it starts: for another, start a new one from its agent's page", "推理强度在开对话时选定：要换，到它的 Agent 页开新对话时选")), null) { open = false }
        fixed -> ParamSheet(what, "", listOf(ParamOption("", t("$name's own", "跟随 $name"))), listOf(why ?: notChosenHow(agent, t("reasoning effort", "推理强度"))), null) { open = false }
        else -> ParamSheet(what, value, listOf(ParamOption("", t("Default effort", "默认强度"))) + efforts.map { ParamOption(it, effortLabel(it)) }, emptyList(), onChange) { open = false }
    }
}

/**
 * The permission or mode (工单 #89, #180 C): a shield, a dot on it once another than the default is chosen, in the
 * caution colour when it allows more than the project or full access. options: its default first; none, the agent's
 * own, said so.
 */
@Composable
fun ModeControl(agent: String, label: String, value: String, options: List<ParamOption>, caution: Boolean, onChange: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    val name = agentTitle(agent)
    val fixed = options.isEmpty()
    val shown = if (fixed) t("as $name is set", "跟随 $name") else options.firstOrNull { it.value == value }?.label ?: value
    ParamButton(
        if (fixed) t("$label: $shown. Tap for more", "$label：$shown，点按查看") else t("$label: $shown. Tap to change", "$label：$shown，点按可更换"),
        tuned = value.isNotEmpty(), caution = caution, onClick = { open = true },
    ) {
        Box {
            Icon(ShieldIcon, null, Modifier.size(18.dp))
            if (value.isNotEmpty() || caution) {
                Box(Modifier.align(Alignment.TopEnd).size(6.dp).clip(CircleShape).background(if (caution) Warning else aide.accent))
            }
        }
    }
    if (!open) return
    if (fixed) ParamSheet(label, "", listOf(ParamOption("", t("$name's own", "跟随 $name"))), listOf(notChosenHow(agent, label)), null) { open = false }
    else ParamSheet(label, value, options, emptyList(), onChange) { open = false }
}

private fun icon(name: String, path: String): ImageVector =
    ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f).addPath(addPathNodes(path), fill = SolidColor(Color.Black)).build()

/** Material's speed gauge: the reasoning effort. */
private val GaugeIcon: ImageVector = icon(
    "Gauge",
    "M20.38,8.57l-1.23,1.85a8,8 0,0 1,-0.22 7.58H5.07A8,8 0,0 1,15.58 6.85l1.85,-1.23A10,10 0,0 0,3.35 19a2,2 0,0 0,1.72 1h13.85a2,2 0,0 0,1.74 -1a10,10 0,0 0,-0.27 -10.44zM10.59,15.41a2,2 0,0 0,2.83 0l5.66,-8.49 -8.49,5.66a2,2 0,0 0,0 2.83z",
)

/** Material's shield: the permission. */
private val ShieldIcon: ImageVector = icon("Shield", "M12,1L3,5v6c0,5.55 3.84,10.74 9,12c5.16,-1.26 9,-6.45 9,-12V5L12,1z")

/** Material's folder: the project. */
private val FolderIcon: ImageVector = icon("Folder", "M10,4H4c-1.1,0 -1.99,0.9 -1.99,2L2,18c0,1.1 0.9,2 2,2h16c1.1,0 2,-0.9 2,-2V8c0,-1.1 -0.9,-2 -2,-2h-8l-2,-2z")
