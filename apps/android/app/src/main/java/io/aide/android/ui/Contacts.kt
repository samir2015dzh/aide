package io.aide.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import io.aide.android.api.Persona
import io.aide.android.model.AppModel
import io.aide.android.model.Bot
import io.aide.android.model.BotLook
import io.aide.android.model.BotMood
import io.aide.android.model.agentTitle
import io.aide.android.model.botColors
import io.aide.android.model.botMood
import io.aide.android.model.botSeed
import io.aide.android.model.botShapes
import io.aide.android.model.colorName
import io.aide.android.model.defaultModelChoice
import io.aide.android.model.modelChoices
import io.aide.android.model.personaChoices
import io.aide.android.model.personaLook
import io.aide.android.model.personaReady
import io.aide.android.model.shapeName
import io.aide.android.model.withLook
import io.aide.android.model.modeLabel
import io.aide.android.model.personaSavable
import io.aide.android.api.title
import kotlinx.coroutines.launch
import java.time.Instant

// Contacts (docs/personas.md): a name, an avatar and presets for one coding agent on one machine, and the session they
// talk in. Made and changed from the bot's page (工单 #57): there is no Hand Work To page beside the roster.

/** A contact's face on its bot's page: its own look, its bot's state (工单 #83). */
@Composable
fun PersonaAvatar(b: Bot, p: Persona, size: Int = 40) {
    GrokMark(botSeed(b), personaLook(p, botSeed(b)), botMood(b, LocalSessions.current, Instant.now()), size)
}

/**
 * The one avatar editor (工单 #83), as the desktop's (BotArk's BotAvatarEditorDialog, its Bot tab): the character
 * large and live on its stage (it looks where a finger goes, a tap or a pick pokes it), the 26 shapes five a row,
 * resting, and the 11 colours.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AvatarEditor(seed: String, look: BotLook, onChange: (BotLook) -> Unit) {
    var poke by remember { mutableIntStateOf(0) }
    val dark = isSystemInDarkTheme()
    val line = MaterialTheme.colorScheme.primary
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Box(
            Modifier.size(96.dp).clip(RoundedCornerShape(Radius.Bar)).background(aide.card).semantics { contentDescription = t("Poke it", "戳它一下") }.pressable { poke++ },
            contentAlignment = Alignment.Center,
        ) { GrokMark(seed, look, BotMood("idle"), 72, follow = true, poke = poke) }
        Column(Modifier.clip(RoundedCornerShape(Radius.Lg)).background(aide.card).padding(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            botShapes.chunked(5).forEach { row ->
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    row.forEach { s ->
                        val on = s == look.shape
                        Box(
                            Modifier.size(48.dp).clip(RoundedCornerShape(Radius.Tile)).background(if (on) aide.inset else Color.Transparent)
                                .then(if (on) Modifier.border(2.dp, line, RoundedCornerShape(Radius.Tile)) else Modifier)
                                .semantics { contentDescription = shapeName(s); selected = on }
                                .pressable { onChange(look.copy(shape = s)); poke++ },
                            contentAlignment = Alignment.Center,
                        ) { GrokMark(seed, look.copy(shape = s), BotMood("idle"), 36, still = true) }
                    }
                }
            }
        }
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterHorizontally),
            verticalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier.fillMaxWidth(),
        ) {
            botColors.forEach { c ->
                val on = c.id == look.color
                Box(
                    Modifier.size(36.dp).clip(CircleShape)
                        .semantics { contentDescription = colorName(c.id); selected = on }
                        .pressable { onChange(look.copy(color = c.id)); poke++ },
                    contentAlignment = Alignment.Center,
                ) {
                    Box(
                        Modifier.size(26.dp).then(if (on) Modifier.border(2.dp, line, CircleShape) else Modifier).padding(3.dp)
                            .background(Color(if (dark) c.dark else c.light), CircleShape),
                    )
                }
            }
        }
    }
}

private val personaJson = kotlinx.serialization.json.Json { ignoreUnknownKeys = true }
private val personaSaver = androidx.compose.runtime.saveable.Saver<Persona, String>(
    save = { personaJson.encodeToString(Persona.serializer(), it) },
    restore = { runCatching { personaJson.decodeFromString(Persona.serializer(), it) }.getOrNull() },
)

private enum class ContactPicker { Machine, Agent, Project, Model, Effort, Mode }

/** Adding (an empty contact) or changing one. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun ContactEditPage(model: AppModel, start: Persona, done: (Persona?) -> Unit) {
    val world by model.world.collectAsState()
    // What was changed stays through a rotation or a switch to dark (kept as JSON: a contact is not a Bundle value).
    var p by rememberSaveable(stateSaver = personaSaver) { mutableStateOf(start.copy(machineId = start.machineId.ifEmpty { world.machines.firstOrNull { it.local }?.machineId ?: world.machines.firstOrNull()?.machineId.orEmpty() })) }
    val c = personaChoices(world, p)
    // Its look (工单 #83): the seed is its bot's; the look kept is the one shown (the seed's until another is picked).
    val seed = "m:${p.machineId}/${p.agent}"
    val look = personaLook(p, seed)
    // Back with changes not saved asks first (工单 #288): changes the owner made, not what is filled in below.
    var fresh by rememberSaveable(stateSaver = personaSaver) { mutableStateOf(p) }
    // What can't be picked any more falls back to the first that can.
    androidx.compose.runtime.LaunchedEffect(p.machineId, c.agents, c.projects) {
        var next = p
        if (c.agent == null && c.agents.isNotEmpty()) next = next.copy(agent = c.agents.first().name, model = "", effort = "", mode = "")
        if (c.projects.none { it.projectId == next.projectId } && c.projects.isNotEmpty()) next = next.copy(projectId = c.projects.first().projectId)
        if (next != p) {
            // Filled in on a contact not touched yet (a new one's first agent and project): no change of the owner's
            // (工单 #297 #39).
            if (p == fresh) fresh = next
            p = next
        }
    }
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var opening by remember { mutableStateOf<ContactPicker?>(null) }
    var confirmDelete by remember { mutableStateOf(false) }
    // What saving says is said here, on this page (工单 #61): its failure under the button, never later on the tabs.
    var error by remember { mutableStateOf<String?>(null) }
    // Known before anything is filled in: the server keeps no contacts (工单 #61 §2).
    val unavailable by model.personasError.collectAsState()
    val savable = personaSavable(start, p) && !busy
    val back = DiscardGuard(enabled = true, dirty = p != fresh) { done(null) }
    fun save() {
        if (!savable) return
        busy = true
        error = null
        scope.launch { model.savePersonaOr(p.withLook(look)) { error = it }.also { busy = false }?.let { done(it) } }
    }
    val machineLabel = world.machines.firstOrNull { it.machineId == p.machineId }?.machineName
        ?.ifEmpty { p.machineId.take(12) } ?: t("Select", "选择")
    val a = c.agent
    val agentLabel = a?.let { if (it.pause != null) agentTitle(it.name) + t(" · paused", " · 已暂停") else agentTitle(it.name) }
        ?: if (c.agents.isEmpty()) t("None", "无可用") else t("Select", "选择")
    val projectLabel = c.projects.firstOrNull { it.projectId == p.projectId }?.title()
        ?: if (c.projects.isEmpty()) t("None", "无项目") else t("Select", "选择")
    val defaultModelLabel = a?.let { ag -> defaultModelChoice(ag)?.let { t("Default · ${it.label()}", "默认 · ${it.label()}") } } ?: t("Default", "默认")
    val modelLabel = if (p.model.isEmpty()) defaultModelLabel else a?.let { ag -> modelChoices(ag.name, ag.models).firstOrNull { it.value == p.model }?.label() } ?: p.model
    val effortValueLabel = if (p.effort.isEmpty()) t("Default", "默认") else io.aide.android.model.effortLabel(p.effort)
    val modeValueLabel = if (p.mode.isEmpty()) t("Default", "默认") else a?.modes?.firstOrNull { it.id == p.mode }?.let { modeLabel(a.name, it) } ?: p.mode

    Scaffold(
        snackbarHost = { PageFeedback(model) },
        topBar = {
            NavBar(back) { Text(if (start.personaId.isEmpty()) t("Add Contact", "添加联系人") else t("Edit Contact", "编辑联系人")) }
        },
    ) { pad ->
        Column(Modifier.fillMaxSize().padding(pad).verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            unavailable?.let { why ->
                Text(why, style = MaterialTheme.typography.bodySmall, color = Warning, modifier = Modifier.fillMaxWidth().aideInset().padding(12.dp))
            }
            IosField(p.name, { p = p.copy(name = it.take(64)) }, Modifier.fillMaxWidth(), label = t("Name", "名字"))
            SectionHeader(t("Avatar", "头像"))
            AvatarEditor(seed, look) { p = p.withLook(it) }
            SectionHeader(t("Presets", "默认设置"))
            Column(Modifier.fillMaxWidth().aideCard()) {
                ContactPickerRow(t("Machine", "机器"), machineLabel, enabled = world.machines.isNotEmpty()) { opening = ContactPicker.Machine }
                Hairline(Modifier.padding(start = 16.dp))
                ContactPickerRow(t("Agent", "Agent"), agentLabel, enabled = c.agents.isNotEmpty()) { opening = ContactPicker.Agent }
                if (c.agent != null) {
                    Hairline(Modifier.padding(start = 16.dp))
                    ContactPickerRow(t("Project", "项目"), projectLabel, enabled = c.projects.isNotEmpty()) { opening = ContactPicker.Project }
                }
                if (a != null && a.models.isNotEmpty()) {
                    Hairline(Modifier.padding(start = 16.dp))
                    ContactPickerRow(t("Model", "模型"), modelLabel) { opening = ContactPicker.Model }
                }
                if (c.efforts.isNotEmpty()) {
                    Hairline(Modifier.padding(start = 16.dp))
                    ContactPickerRow(t("Reasoning effort", "推理强度"), effortValueLabel) { opening = ContactPicker.Effort }
                }
                if (a != null && a.modes.isNotEmpty()) {
                    Hairline(Modifier.padding(start = 16.dp))
                    ContactPickerRow(t("Mode", "模式"), modeValueLabel) { opening = ContactPicker.Mode }
                }
            }
            if (c.agents.isEmpty()) {
                Text(t("No coding agent on this machine.", "这台机器上没有可用的编程 Agent。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
            } else if (c.agent != null && c.projects.isEmpty()) {
                Text(t("No project here for this agent: add one on a computer.", "这里还没有给它用的项目：在电脑上添加。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
            }
            Text(
                t("Changing its machine, project, agent, model, effort or mode starts a new task with the next message; a new name or avatar keeps the task. Deleting a contact keeps its tasks.",
                    "改机器、项目、Agent、模型、推理强度或模式后，下一条消息会新开任务；只改名字或头像会接着用原来的任务。删除联系人不会删除它的任务。"),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 16.dp),
            )
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                FilledButton(large = true, modifier = Modifier.fillMaxWidth(), enabled = savable, onClick = ::save) {
                    Text(if (busy) t("Saving…", "正在保存…") else t("Save", "保存"))
                }
                if (start.personaId.isNotEmpty()) {
                    TintedButton(enabled = !busy, destructive = true, modifier = Modifier.fillMaxWidth().heightIn(min = 50.dp), onClick = { confirmDelete = true }) {
                        Text(t("Delete Contact", "删除联系人"), style = IosType.Headline)
                    }
                }
            }
            error?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = Warning) }
        }
    }
    if (confirmDelete) {
        val label = p.name.ifBlank { start.name }
        IosAlert(
            onDismissRequest = { if (!busy) confirmDelete = false },
            title = t("Delete “$label”?", "删除联系人「$label」？"),
            message = t("Deleting this contact keeps all of its tasks and conversation history.", "删除这个联系人不会删除它已有的任务和对话记录。"),
            actions = listOf(
                AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !busy) { confirmDelete = false },
                AlertAction(t("Delete", "删除"), AlertRole.Destructive, enabled = !busy) {
                    busy = true
                    scope.launch {
                        val ok = model.deletePersona(p)
                        busy = false
                        confirmDelete = false
                        if (ok) done(null)
                    }
                },
            ),
        )
    }
    when (opening) {
        ContactPicker.Machine -> ParamSheet(
            t("Machine", "机器"),
            p.machineId,
            world.machines.map { ParamOption(it.machineId, it.machineName.ifEmpty { it.machineId.take(12) }) },
            emptyList(),
            { p = p.copy(machineId = it, agent = "", projectId = "", model = "", effort = "", mode = "") },
        ) { opening = null }
        ContactPicker.Agent -> ParamSheet(
            t("Agent", "Agent"),
            p.agent,
            c.agents.map { ParamOption(it.name, if (it.pause != null) agentTitle(it.name) + t(" · paused", " · 已暂停") else agentTitle(it.name)) },
            emptyList(),
            { p = p.copy(agent = it, projectId = "", model = "", effort = "", mode = "") },
        ) { opening = null }
        ContactPicker.Project -> ParamSheet(
            t("Project", "项目"),
            p.projectId,
            c.projects.map { ParamOption(it.projectId, it.title(), sub = it.path) },
            emptyList(),
            { p = p.copy(projectId = it) },
        ) { opening = null }
        ContactPicker.Model -> if (a != null) ParamSheet(
            t("Model", "模型"),
            p.model,
            listOf(ParamOption("", defaultModelLabel)) + modelChoices(a.name, a.models).map { ParamOption(it.value, it.label()) },
            emptyList(),
            { p = p.copy(model = it, effort = "") },
        ) { opening = null }
        ContactPicker.Effort -> ParamSheet(
            t("Reasoning effort", "推理强度"),
            p.effort,
            listOf(ParamOption("", t("Default", "默认"))) + c.efforts.map { e -> ParamOption(e, io.aide.android.model.effortLabel(e)) },
            emptyList(),
            { p = p.copy(effort = it) },
        ) { opening = null }
        ContactPicker.Mode -> if (a != null) ParamSheet(
            t("Mode", "模式"),
            p.mode,
            listOf(ParamOption("", t("Default", "默认"))) + a.modes.map { m -> ParamOption(m.id, modeLabel(a.name, m)) },
            emptyList(),
            { p = p.copy(mode = it) },
        ) { opening = null }
        null -> Unit
    }
}

@Composable
private fun ContactPickerRow(label: String, value: String, enabled: Boolean = true, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().then(if (enabled) Modifier.rowPress(onClick) else Modifier).padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurface)
        HSpace(12)
        Text(
            value,
            style = MaterialTheme.typography.bodyMedium,
            color = if (enabled) MaterialTheme.colorScheme.onSurfaceVariant else aide.faint,
            maxLines = 1,
            overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            textAlign = androidx.compose.ui.text.style.TextAlign.End,
            modifier = Modifier.weight(1f),
        )
        if (enabled) {
            HSpace(6)
            Chevron()
        }
    }
}
