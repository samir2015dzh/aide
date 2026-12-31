package io.aide.android.ui

import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.aide.android.api.title
import io.aide.android.api.AgentAccount
import io.aide.android.api.AgentStatus
import io.aide.android.api.ClaudeUsage
import io.aide.android.api.Machine
import io.aide.android.model.AppModel
import io.aide.android.model.Bot
import io.aide.android.model.agentTitle
import io.aide.android.model.agoText
import io.aide.android.model.autoResumeOf
import io.aide.android.model.humanError
import io.aide.android.model.effortLabel
import io.aide.android.model.modeLabel
import io.aide.android.model.modelChoices
import io.aide.android.model.modelEfforts
import io.aide.android.model.withCatalogModels
import io.aide.android.model.instantOrNull
import io.aide.android.model.usageResetAt
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlinx.coroutines.launch

// A coding agent's own settings (工单 #93), on its bot's settings page (工单 #97, BotSettings.kt), as the desktop's and as a
// connected agent's grant page is laid out: what it can use (its machine, its projects), its kind (told from what it is
// until the owner says otherwise, #52, kept on its machine), stopping it and taking it off Aide's lists; its names and
// faces are the page's own section. What only a grant has (expiry, the exec
// channel) is not shown; an agent with a grant of its own (DSH) keeps its kind on that grant.

// Made at each use: the phone's time zone or language may have changed since the last.
internal val whenFormat: DateTimeFormatter get() = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.SHORT).withZone(ZoneId.systemDefault())

/** An agent's name for a group of models, short: "Gemini Models" → "Gemini", "Claude and GPT models" → "Claude/GPT" (as the desktop's usageGroup). */
fun usageGroup(label: String): String =
    label.replace(Regex("\\s+models?$", RegexOption.IGNORE_CASE), "").replace(Regex("\\s+and\\s+", RegexOption.IGNORE_CASE), "/").trim()

/** An agent's plan usage in one line, showing HH:MM + detail when refresh fails (工单 #86, #143/#157, #217). */
fun usageLine(a: AgentStatus, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): String = usageLine(a.usage, now, zone)

/** A plan usage reading in one line (usageLine), an account's own too (工单 #294); "" none. */
fun usageLine(usage: ClaudeUsage?, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): String {
    val u = usage ?: return ""
    val hmFmt = DateTimeFormatter.ofPattern("HH:mm").withZone(zone)
    val attemptHm = instantOrNull(u.lastAttemptAt.ifEmpty { u.fetchedAt })?.let { hmFmt.format(it) }
    if (u.windows.isEmpty()) {
        if (u.unavailable.isEmpty() && u.detail.isEmpty()) return ""
        return when {
            u.detail.isNotEmpty() && attemptHm != null -> t("Plan usage unavailable ($attemptHm): ${u.detail}", "套餐用量读不到（$attemptHm）：${u.detail}")
            u.detail.isNotEmpty() -> t("Plan usage unavailable: ${u.detail}", "套餐用量读不到：${u.detail}")
            else -> t("Plan usage not read yet", "套餐用量还没读到")
        }
    }
    val label = { k: String -> when (k) { "five_hour" -> "5h"; "seven_day" -> t("Week", "周"); "window_1440m" -> t("Day", "日"); else -> k.replace("seven_day_", "7d ") } }
    // Antigravity's limits are by group of models (工单 #185): "Gemini 周 9% · Claude/GPT 周 0%".
    val parts = u.windows.joinToString(" · ") { listOf(usageGroup(it.label), label(it.key), "${Math.round(it.utilization)}%").filter { p -> p.isNotEmpty() }.joinToString(" ") }
    val ago = instantOrNull(u.fetchedAt)?.let { agoText(it, now) }
    val read = when {
        u.stale && u.detail.isNotEmpty() -> {
            val base = if (ago != null) t(" · last reading, $ago", " · 上次读数 · $ago") else ""
            val failEn = if (attemptHm != null) " ($attemptHm)" else ""
            val failZh = if (attemptHm != null) "（$attemptHm）" else ""
            base + t(" · Refresh failed$failEn: ${u.detail}", " · 刷新失败$failZh：${u.detail}")
        }
        u.stale && ago != null -> t(" · last reading, $ago", " · 上次读数 · $ago")
        ago != null -> t(" · read $ago", " · ${ago}读数")
        else -> ""
    }
    return t("Plan ", "套餐 ") + parts + read
}

/**
 * The account as the agent itself names it (工单 #294), once signed in, as the desktop's accountName: Claude Code's and
 * Codex's address; Antigravity's server never names one, said so; another naming none (an API key) said so too.
 */
fun accountName(agent: String, x: AgentAccount): String = when {
    x.signIn != "AGENT_ACCOUNT_SIGN_IN_SIGNED_IN" -> ""
    x.signedInAs.isNotEmpty() -> x.signedInAs
    agent == "antigravity" -> t("names no account", "不报出账号")
    else -> t("account not named", "未报出账号")
}

/** The account's own plan usage in one line (工单 #294), or that the agent gives none; "" none read. */
fun accountUsage(x: AgentAccount, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): String =
    if (x.noUsage) t("this agent gives no usage", "该 Agent 不提供用量") else usageLine(x.usage, now, zone)

/**
 * Every account of an agent on its machine, with its name and its own usage, read only (工单 #294), as on the desktop's
 * machine page: once the owner added one beside the system default. Adding, choosing and removing them is the desktop's.
 */
@Composable
internal fun AgentAccountsCard(a: AgentStatus) {
    if (a.accounts.size < 2) return
    val now = Instant.now()
    SectionHeader(t("Usage by account", "各账号用量"))
    Column(Modifier.fillMaxWidth().aideCard()) {
        a.accounts.forEachIndexed { i, x ->
            if (i > 0) Hairline(Modifier.padding(start = 16.dp))
            val label = if (x.id.isEmpty()) t("System default", "系统默认") else x.label
            val signIn = when (x.signIn) {
                "AGENT_ACCOUNT_SIGN_IN_SIGNED_IN" -> ""
                "AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT" -> t("Not signed in", "未登录")
                "AGENT_ACCOUNT_SIGN_IN_UNCONFIRMED" -> t("Not sure it is signed in", "未确认是否登录")
                else -> t("Not checked yet", "还没检查")
            }
            Column(Modifier.fillMaxWidth().semantics(mergeDescendants = true) {}.padding(horizontal = 16.dp, vertical = 11.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(
                    label + if (x.id == a.activeAccount) t(" · In use", " · 使用中") else "",
                    style = MaterialTheme.typography.bodyLarge,
                )
                listOf(signIn, accountName(a.name, x), accountUsage(x, now)).filter { it.isNotEmpty() }.forEach {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
}

@Composable
fun AgentSettings(model: AppModel, b: Bot, m: Machine, focusQuota: Boolean = false, quotaFocused: () -> Unit = {}) {
    val world by model.world.collectAsState()
    val liveMachine = world.machines.firstOrNull { it.machineId == m.machineId } ?: m
    val a = liveMachine.status?.agents.orEmpty().firstOrNull { it.name == b.agent } ?: return
    val scope = rememberCoroutineScope()
    val projects = world.projects.filter { it.machineId == m.machineId && (it.agents.isEmpty() || b.agent in it.agents) }
    var kindOpen by remember { mutableStateOf(false) }
    var pauseOpen by remember { mutableStateOf(false) }
    var hiding by remember { mutableStateOf(false) }
    var refreshingUsage by remember(m.machineId, a.name) { mutableStateOf(false) }
    var refreshNote by remember(m.machineId, a.name) { mutableStateOf<Pair<Boolean, String>?>(null) }
    var showKickoffPreview by remember(m.machineId, a.name) { mutableStateOf(false) }
    val kindText = { k: String -> when (k) { "personal" -> t("Personal agent", "个人 Agent"); "local" -> t("Coding agent · ${m.machineName}", "本机编码 Agent · ${m.machineName}"); else -> t("Told from what it is · coding agent", "自动判断 · 本机编码 Agent") } }
    if (hiding) IosAlert(
        onDismissRequest = { hiding = false },
        title = t("Hide ${b.name} from the list?", "把 ${b.name} 从列表中隐藏？"),
        message = t("It leaves Aide's lists; nothing on ${m.machineName} is uninstalled or deleted, and its history stays. A recheck on the Machines tab shows it again.", "它会从 Aide 的列表里拿掉；${m.machineName} 上什么都不会卸载或删除，它的历史也都在。到机器页重新检查这台机器，它就会回来。"),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { hiding = false },
            AlertAction(t("Hide", "隐藏"), AlertRole.Destructive) { hiding = false; scope.launch { model.setAgentHidden(m.machineId, a.name, true) } },
        ),
    )
    Column(Modifier.fillMaxWidth()) {
        SectionHeader(t("Its settings", "它的设置"))
        Column(Modifier.fillMaxWidth().aideCard()) {
            SettingRow(t("Machine", "机器"), t("${m.machineName} (where it runs)", "${m.machineName}（它在这台上运行）"))
            Hairline(Modifier.padding(start = 16.dp))
            SettingRow(t("Projects", "项目"), projects.joinToString(t(", ", "、")) { world.projectTitle(it.machineId, it.projectId) }.ifEmpty { t("No project yet", "还没有项目") })
            usageLine(a).takeIf { it.isNotEmpty() }?.let { line ->
                Hairline(Modifier.padding(start = 16.dp))
                Column(
                    Modifier.fillMaxWidth()
                        .then(
                            if (liveMachine.online && !refreshingUsage) Modifier.rowPress {
                                refreshingUsage = true
                                refreshNote = null
                                scope.launch {
                                    val err = model.refreshAgentUsage(m.machineId, a.name)
                                    refreshingUsage = false
                                    if (err != null) {
                                        refreshNote = false to t("Refresh failed: $err", "刷新失败：$err")
                                    } else {
                                        val latest = model.world.value.machines.firstOrNull { it.machineId == m.machineId }?.status?.agents?.firstOrNull { it.name == a.name }?.usage
                                        val failed = latest != null && (latest.stale || (latest.windows.isEmpty() && (latest.unavailable.isNotEmpty() || latest.detail.isNotEmpty())))
                                        if (failed) {
                                            val d = latest!!.detail.ifEmpty { latest.unavailable }
                                            refreshNote = false to if (d.isNotEmpty()) t("Refresh failed: $d", "刷新失败：$d") else t("Refresh failed", "刷新失败")
                                        } else {
                                            refreshNote = true to t("Updated", "已更新")
                                        }
                                    }
                                }
                            } else Modifier,
                        )
                        .padding(horizontal = 16.dp, vertical = 11.dp),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text(t("Plan usage", "套餐用量"), style = MaterialTheme.typography.bodyLarge)
                        Text(line, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f), textAlign = androidx.compose.ui.text.style.TextAlign.End)
                    }
                    when {
                        refreshingUsage -> Text(t("Refreshing…", "刷新中…"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary)
                        refreshNote != null -> Text(refreshNote!!.second, style = MaterialTheme.typography.labelSmall, color = if (refreshNote!!.first) Positive else Warning)
                    }
                }
            }
            if (a.name == "antigravity") {
                Hairline(Modifier.padding(start = 16.dp))
                Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 11.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    val press = remember { MutableInteractionSource() }
                    Row(
                        Modifier.switchRow(a.kickoffPack, enabled = liveMachine.online, interaction = press) { on -> scope.launch { model.setAgentKickoffPack(m.machineId, a.name, on) } },
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text(t("Kickoff Pack", "开场加速包"), style = MaterialTheme.typography.bodyLarge)
                            Text(
                                t("Injects workspace snapshot & stage checklist guidance on new sessions", "新会话启动时注入工作区快照与阶段清单指引"),
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        IosSwitch(checked = a.kickoffPack, enabled = liveMachine.online, onCheckedChange = null, interaction = press)
                    }
                    val guidance = a.kickoffGuidance.trim().ifEmpty {
                        t(
                            "Includes git branch/status, top-level directory snapshot, and leaf-level Markdown checklist (`- [ ]` / `- [/]` / `- [x]`) convention.",
                            "包含 Git 分支与工作区状态摘要、顶层目录快照，以及叶子级 Markdown 阶段清单（`- [ ]` / `- [/]` / `- [x]`）进度约定。",
                        )
                    }
                    Text(
                        if (showKickoffPreview) t("Hide guidance preview", "收起指引预览") else t("Guidance preview", "查看指引预览"),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.primary,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.dimPress { showKickoffPreview = !showKickoffPreview }.padding(vertical = 2.dp),
                    )
                    Reveal(showKickoffPreview) {
                        androidx.compose.material3.Surface(
                            color = aide.inset,
                            shape = androidx.compose.foundation.shape.RoundedCornerShape(Radius.Sm),
                        ) {
                            Text(
                                guidance,
                                modifier = Modifier.fillMaxWidth().padding(10.dp),
                                style = MaterialTheme.typography.bodySmall,
                                fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
            // Its kind: on its grant's page when it has one of its own.
            if (b.client == null) {
                Hairline(Modifier.padding(start = 16.dp))
                Box {
                    Column(Modifier.fillMaxWidth().rowPress { kindOpen = true }.padding(horizontal = 16.dp, vertical = 11.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(t("Kind", "类别"), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                            Text(kindText(a.category), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            HSpace(4)
                            Chevron()
                        }
                        Text(
                            if (a.category == "personal") t("Listed with your personal agents; it still runs on its machine.", "列在你的个人 Agent 里；它仍在原来的机器上运行。") else t("A coding agent of its machine: work for it goes to that machine.", "本机编码 Agent 归属它所在的机器，派活要先选那台机器。"),
                            style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IosMenu(kindOpen, { kindOpen = false }, listOf("", "personal", "local").map { k ->
                        MenuEntry(kindText(k), checked = k == a.category) {
                            kindOpen = false
                            scope.launch { if (model.setAgentCategory(m.machineId, a.name, k)) model.say(if (k == "") t("Told from what it is again", "已恢复自动判断") else if (k == "personal") t("Now a personal agent", "已改为个人 Agent") else t("Now a coding agent", "已改为本机编码 Agent")) }
                        }
                    })
                }
            }
        }
        // The account it runs with, and switching it (工单 #238), as on its machine's list.
        if (b.client == null && a.available && a.capabilities?.loginInAide == true) {
            SectionHeader(t("Signed-in account", "登录账号"))
            Column(Modifier.fillMaxWidth().aideCard().padding(horizontal = 16.dp, vertical = 11.dp)) { SignedInAccount(model, liveMachine, a) }
        }
        AgentAccountsCard(a)
        AgentDefaultsCard(model, m.machineId, a, liveMachine.online)
        QuotaWarmupCard(model, m.machineId, a, liveMachine.online)
        QuotaRecoveryCard(model, m.machineId, a, liveMachine.online && liveMachine.unreachable.isEmpty(), focusQuota, quotaFocused)
        Column(Modifier.fillMaxWidth().padding(top = 8.dp).aideCard()) {
            if (a.pause != null) {
                ActionRow(t("Resume", "恢复")) { scope.launch { model.setAgentPaused(m.machineId, a.name, false) } }
            } else Box {
                ActionRow(t("Pause", "暂停")) { pauseOpen = true }
                IosMenu(pauseOpen, { pauseOpen = false }, listOfNotNull(
                    MenuEntry(t("Pause until I resume it", "暂停，直到我恢复")) { pauseOpen = false; scope.launch { model.setAgentPaused(m.machineId, a.name, true) } },
                    usageResetAt(a, Instant.now())?.let { r ->
                        MenuEntry(t("Pause until usage resets (${whenFormat.format(r)})", "暂停到额度重置（${whenFormat.format(r)}）")) { pauseOpen = false; scope.launch { model.setAgentPaused(m.machineId, a.name, true, r.toString()) } }
                    },
                ))
            }
            Hairline(Modifier.padding(start = 16.dp))
            // Deleting its entry for good goes here too (工单 #82). Pausing and hiding live here only, named as on the
            // desktop (工单 #193); the machine's page links here.
            ActionRow(t("Hide from the list…", "从列表中隐藏…"), danger = true) { hiding = true }
        }
    }
}

/** Which of the defaults' rows an agent has (工单 #220, as the desktop's): what it lets be chosen, none written in. */
internal data class DefaultRows(val model: Boolean, val effort: Boolean, val mode: Boolean)

internal fun defaultRows(a: AgentStatus): DefaultRows {
    val am = withCatalogModels(a) ?: a
    return DefaultRows(am.models.isNotEmpty(), am.models.any { it.efforts.isNotEmpty() }, a.modes.isNotEmpty())
}

/**
 * What its new sessions run with when none is chosen (工单 #220): its default model, reasoning effort and mode, the same
 * record the desktop's settings set (kept on its machine), with the same choices as a new conversation's controls. A
 * row only for what the agent lets be chosen; unset, it follows the agent's own, said so. Set here, the row says the
 * new value at once and that it was saved; a conversation's own choice changes it not.
 */
@Composable
private fun AgentDefaultsCard(model: AppModel, machineId: String, a: AgentStatus, online: Boolean) {
    val rows = defaultRows(a)
    val world by model.world.collectAsState()
    // Its workspaces, one of them its default (工单 #230): where its sessions start when none is named.
    val projects = world.projects.filter { it.machineId == machineId && (it.agents.isEmpty() || a.name in it.agents) }
    val scope = rememberCoroutineScope()
    val am = withCatalogModels(a) ?: a
    val rawDefaults = a.defaults ?: io.aide.android.api.AgentDefaults()
    val defaultProject = projects.firstOrNull { it.projectId == rawDefaults.project }
    val d = if (defaultProject == null && rawDefaults.project.isNotEmpty()) rawDefaults.copy(project = "") else rawDefaults
    val own = am.own
    val name = agentTitle(a.name)
    val same = { v: String -> if (v.isEmpty()) t("Same as $name", "跟随 $name") else t("Same as $name ($v)", "跟随 $name（$v）") }
    val choices = modelChoices(a.name, am.models, d.model)
    val modelName = { id: String -> choices.firstOrNull { it.value == id }?.title ?: id }
    val modeName = { id: String -> a.modes.firstOrNull { it.id == id }?.let { modeLabel(a.name, it) } ?: id }
    var open by remember(machineId, a.name) { mutableStateOf<String?>(null) }
    var note by remember(machineId, a.name) { mutableStateOf<Pair<Boolean, String>?>(null) }
    fun save(next: io.aide.android.api.AgentDefaults, what: String) {
        note = null
        scope.launch {
            note = if (model.setAgentDefaults(machineId, next.copy(agent = a.name))) true to t("Saved: $what", "已保存：$what") else false to t("Not saved", "没保存上")
        }
    }
    SectionHeader(t("Defaults", "默认值"))
    Column(Modifier.fillMaxWidth().aideCard()) {
        DefaultRow(
            t("Default workspace", "默认工作区"),
            defaultProject?.title() ?: if (projects.isEmpty()) t("No workspace yet: add one first", "还没有工作区：先添加一个") else t("None (each task names one)", "未设默认（派活时需指定）"),
            online && projects.isNotEmpty(),
        ) { open = "project" }
        if (rows.model || rows.effort || rows.mode) Hairline(Modifier.padding(start = 16.dp))
        if (rows.model) {
            DefaultRow(t("Default model", "默认模型"), if (d.model.isEmpty()) same(own?.model?.let(modelName).orEmpty()) else modelName(d.model), online) { open = "model" }
        }
        if (rows.effort) {
            if (rows.model) Hairline(Modifier.padding(start = 16.dp))
            DefaultRow(t("Default effort", "默认强度"), if (d.effort.isEmpty()) same(own?.effort?.let(::effortLabel).orEmpty()) else effortLabel(d.effort), online) { open = "effort" }
        }
        if (rows.mode) {
            if (rows.model || rows.effort) Hairline(Modifier.padding(start = 16.dp))
            DefaultRow(t("Default mode", "默认模式"), if (d.mode.isEmpty()) same(own?.mode?.let(modeName).orEmpty()) else modeName(d.mode), online) { open = "mode" }
        }
    }
    Text(
        note?.second ?: t("New conversations start with these; one chosen in a conversation is for that one only.", "新对话按这里开；对话里临时改的只管那一次。"),
        style = MaterialTheme.typography.labelSmall,
        color = when (note?.first) { true -> Positive; false -> Warning; null -> MaterialTheme.colorScheme.onSurfaceVariant },
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp),
    )
    when (open) {
        "model" -> ParamSheet(
            t("Default model", "默认模型"), d.model,
            listOf(ParamOption("", same(own?.model?.let(modelName).orEmpty()))) + choices.map { ParamOption(it.value, it.title, it.detail) },
            emptyList(),
            { v ->
                // An effort the newly picked model lacks goes back to the agent's own (as the desktop's).
                val ok = modelEfforts(am.copy(defaults = null), v)
                save(d.copy(model = v, effort = if (d.effort.isNotEmpty() && ok.isNotEmpty() && d.effort !in ok) "" else d.effort), t("default model", "默认模型"))
            },
        ) { open = null }
        "effort" -> ParamSheet(
            t("Default effort", "默认强度"), d.effort,
            listOf(ParamOption("", same(own?.effort?.let(::effortLabel).orEmpty()))) + modelEfforts(am, d.model).map { ParamOption(it, effortLabel(it)) },
            emptyList(),
            { v -> save(d.copy(effort = v), t("default effort", "默认强度")) },
        ) { open = null }
        "project" -> ParamSheet(
            t("Default workspace", "默认工作区"), d.project,
            listOf(ParamOption("", t("None (each task names one)", "未设默认（派活时需指定）"))) + projects.map { ParamOption(it.projectId, it.title(), it.path) },
            emptyList(),
            { v -> save(d.copy(project = v), t("default workspace", "默认工作区")) },
        ) { open = null }
        "mode" -> ParamSheet(
            t("Default mode", "默认模式"), d.mode,
            listOf(ParamOption("", same(own?.mode?.let(modeName).orEmpty()))) + a.modes.map { ParamOption(it.id, modeLabel(a.name, it)) },
            emptyList(),
            { v -> save(d.copy(mode = v), t("default mode", "默认模式")) },
        ) { open = null }
    }
}

/** The daily times typed: "07:30, 13:00" → each once, sorted (as the machine keeps them). */
internal fun dailyTimesOf(text: String): List<String> = text.split(Regex("[,，\\s]+")).map { it.trim() }.filter { it.isNotEmpty() }.distinct().sorted()

/** How an agent's warm-up stands, in words (工单 #222); "" while off. */
internal fun quotaWarmupState(w: io.aide.android.api.QuotaWarmup): String = when {
    !w.enabled -> ""
    w.state == "stopped" -> t("Stopped: ${w.detail} (turn it off and on again to start afresh)", "已停：${w.detail}（关掉再打开可重新开始）")
    w.state == "waiting_reading" -> listOfNotNull(
        t("Waiting for a usage reading: ${quotaWarmupReason(w.reason).first}", "等读数：${quotaWarmupReason(w.reason).second}"),
        if (w.dailyTimes.isNotEmpty()) t("its daily times still go", "每日定时照常发") else null,
        instantOrNull(w.rereadAt)?.let { t("reads again at ${whenFormat.format(it)}", "${whenFormat.format(it)} 再读一次") },
    ).joinToString(t("; ", "；"))
    w.state == "running" -> t("Warming up now…", "正在预热…")
    else -> instantOrNull(w.nextResetAt)?.let { t("Waiting for its next reset: ${whenFormat.format(it)}", "等下一个刷新点：${whenFormat.format(it)}") }
        ?: t("Watching its usage", "在盯用量读数")
}

/** Why a warm-up waits for a usage reading, in words (工单 #278; the desktop's quotaWarmup.reason): English, Chinese. */
private fun quotaWarmupReason(reason: String): Pair<String, String> = when (reason) {
    "no_reading" -> "no usage reading of it here yet" to "这台机器上还没有它的用量读数"
    "read_failed" -> "its usage could not be read" to "它的用量读不到"
    "refresh_failed" -> "its last usage refresh failed" to "上次刷新用量失败"
    "not_reread" -> "the reading at hand is from before aided restarted, not read again since" to "手头的读数是 aided 重启前留下的，重启后还没重新读到"
    "no_resets" -> "its usage reading does not say when its windows reset (they may not have started)" to "用量读数没说窗口何时刷新（窗口可能还没开始）"
    "rereading" -> "reading its usage again…" to "正在重新读取它的用量…"
    "agent_missing" -> "it is not found on this machine" to "这台机器上找不到它"
    "signed_out" -> "it is not signed in, so its usage can't be read" to "它没登录，读不到用量"
    "signin_unknown" -> "whether it is signed in can't be told, so its usage isn't asked (one turn of it tells)" to "看不出它是否已登录，用量没法问（用它跑一轮即可确认）"
    "no_usage" -> "it gives no usage reading (an older version, or an API key)" to "它不提供用量读数（版本较旧，或用的是 API key）"
    "not_asked" -> "this check did not ask its usage" to "这次检查没问到它的用量"
    else -> "no new usage reading yet" to "还没有新的用量读数"
}

/**
 * Its automatic quota warm-up (工单 #222), as the desktop's: on, its machine starts each usage window the moment it may
 * start — when its 5-hour or weekly window resets (its usage reading says when), and/or at daily times — with one "hi"
 * on its cheapest model. Here: whether it is on and when, how it stands, and what it sent with what it cost. Only the
 * agents that have one (Claude Code, Codex, Antigravity).
 */
@Composable
private fun QuotaWarmupCard(model: AppModel, machineId: String, a: AgentStatus, online: Boolean) {
    val w = a.quotaWarmup ?: return
    val scope = rememberCoroutineScope()
    var busy by remember(machineId, a.name) { mutableStateOf(false) }
    var note by remember(machineId, a.name) { mutableStateOf<Pair<Boolean, String>?>(null) }
    var times by remember(machineId, a.name, w.dailyTimes) { mutableStateOf(w.dailyTimes.joinToString(", ")) }
    var all by remember(machineId, a.name) { mutableStateOf(false) }
    var raw by remember(machineId, a.name) { mutableStateOf(false) }
    fun save(enabled: Boolean = w.enabled, onReset: Boolean = w.onReset, daily: List<String> = w.dailyTimes, said: String) {
        // Turned on with nothing chosen yet: at each reset.
        val reset = onReset || (enabled && !w.enabled && !w.onReset && daily.isEmpty())
        busy = true
        note = null
        scope.launch {
            val why = model.setAgentQuotaWarmup(machineId, a.name, enabled, reset, daily)
            busy = false
            note = if (why == null) true to said else false to why
        }
    }
    val can = online && !busy
    SectionHeader(t("Automatic warm-up", "自动预热"))
    Column(Modifier.fillMaxWidth().aideCard()) {
        val pressOn = remember { MutableInteractionSource() }
        Row(
            Modifier.fillMaxWidth().switchRow(w.enabled, enabled = can, interaction = pressOn) { on -> save(enabled = on, said = if (on) t("Automatic warm-up on", "已开启自动预热") else t("Automatic warm-up off", "已关闭自动预热")) }
                .padding(horizontal = 16.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(t("Automatic warm-up", "自动预热"), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
            IosSwitch(checked = w.enabled, enabled = can, onCheckedChange = null, interaction = pressOn)
        }
        Text(
            t("The moment a usage window may start, this machine sends it one “hi” on its cheapest model, with no tools and no project, so the window counts from then. Each warm-up uses a little of its plan.",
                "额度窗口一能开，这台机器就用最便宜的模型给它发一句「hi」（无工具、无项目），让新窗口从那一刻起算。每次预热会用掉一点额度。"),
            style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 10.dp),
        )
        if (w.enabled) {
            Hairline(Modifier.padding(start = 16.dp))
            val pressReset = remember { MutableInteractionSource() }
            Row(
                Modifier.fillMaxWidth().switchRow(w.onReset, enabled = can, interaction = pressReset) { on -> save(onReset = on, said = t("Warm-up saved", "预热设置已保存")) }
                    .padding(horizontal = 16.dp, vertical = 11.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(t("When its 5-hour or weekly window resets", "5 小时或每周额度刷新时"), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                IosSwitch(checked = w.onReset, enabled = can, onCheckedChange = null, interaction = pressReset)
            }
            Hairline(Modifier.padding(start = 16.dp))
            Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                IosField(times, { times = it }, Modifier.fillMaxWidth(), label = t("At these times each day", "每天这些时刻"), placeholder = t("e.g. 07:30, 13:00", "例如 07:30, 13:00"), enabled = can)
                if (dailyTimesOf(times) != w.dailyTimes) {
                    PlainButton(onClick = { save(daily = dailyTimesOf(times), said = t("Warm-up saved", "预热设置已保存")) }, enabled = can) { Text(t("Save times", "保存时刻")) }
                }
            }
            Hairline(Modifier.padding(start = 16.dp))
            Text(quotaWarmupState(w), style = MaterialTheme.typography.bodySmall, color = if (w.state == "stopped") Warning else MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp))
            // What the reading or the agent said, as it was, folded under the words (工单 #278).
            if (w.state == "waiting_reading" && w.detail.isNotEmpty()) {
                ExpandLink(t("As it was said", "原始信息"), raw, Modifier.padding(start = 16.dp, end = 16.dp, bottom = if (raw) 4.dp else 10.dp),
                    style = MaterialTheme.typography.labelSmall) { raw = !raw }
                Reveal(raw) { Text(w.detail, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 10.dp)) }
            }
        }
    }
    RevealOf(note) { (ok, text) ->
        Text(text, style = MaterialTheme.typography.labelSmall, color = if (ok) Positive else Warning, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
    }
    if (w.records.isNotEmpty()) {
        val cost = w.records.sumOf { it.costUsd }
        Text(t("Warm-ups sent (${w.records.size}), $${"%.4f".format(cost)} in all", "预热记录（${w.records.size} 条），共 $${"%.4f".format(cost)}"),
            style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 4.dp))
        Column(Modifier.fillMaxWidth().aideCard()) {
            val shown = if (all) w.records else w.records.take(5)
            shown.forEachIndexed { i, r ->
                if (i > 0) Hairline(Modifier.padding(start = 16.dp))
                val trigger = when (r.trigger) { "reset" -> t("at its reset", "刷新点"); "catch_up" -> t("caught up after sleep", "睡眠后补发"); "daily" -> t("daily time", "每日定时"); else -> r.trigger }
                val line = listOfNotNull(
                    instantOrNull(r.at)?.let { whenFormat.format(it) }, trigger, r.windows.joinToString(t(", ", "、")).ifEmpty { null }, r.model.ifEmpty { null },
                    t("${r.inputTokens} in / ${r.outputTokens} out tokens", "输入 ${r.inputTokens} / 输出 ${r.outputTokens} token"),
                    if (r.costUsd > 0) "$" + "%.4f".format(r.costUsd) else null,
                    if (r.ok) t("window started", "已开窗") else t("failed: ${r.error}", "失败：${r.error}"),
                ).joinToString(" · ")
                Text(line, style = MaterialTheme.typography.bodySmall, color = if (r.ok) MaterialTheme.colorScheme.onSurfaceVariant else Warning, modifier = Modifier.padding(horizontal = 16.dp, vertical = 9.dp))
            }
        }
        if (w.records.size > 5) Text(
            if (all) t("Fewer", "收起") else t("All ${w.records.size}", "全部 ${w.records.size} 条"),
            style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.dimPress { all = !all }.padding(horizontal = 16.dp, vertical = 6.dp),
        )
    }
}

/**
 * Its auto-resume after its quota resets (所有者 2026-12-18 裁定, 工单 #293 跟进), the desktop's switch (设置 → 通用 → 额度,
 * the same words) for this machine and agent: on, a session stopped by its quota resumes by itself when the quota is
 * back. Only this path: the policy's others (fallback agents, handing off, switching accounts) are the desktop's, and go
 * back as they were read. The switch works once its machine gave the policy, which only the owner may read and set
 * (the machine's ownerOnly; ACCESS_WRITE): until then, or when it can't be read, it stays put and says why. focus: the
 * failure card's 「去设置开启」 led here, so it is brought into view (focused once it was).
 */
@Composable
private fun QuotaRecoveryCard(model: AppModel, machineId: String, a: AgentStatus, reachable: Boolean, focus: Boolean, focused: () -> Unit) {
    val scope = rememberCoroutineScope()
    var policy by remember(machineId, a.name) { mutableStateOf<kotlinx.serialization.json.JsonObject?>(null) }
    var why by remember(machineId, a.name) { mutableStateOf<String?>(null) }
    var busy by remember(machineId, a.name) { mutableStateOf(false) }
    var note by remember(machineId, a.name) { mutableStateOf<Pair<Boolean, String>?>(null) }
    val shown = a.quotaRecovery?.autoResumeOnReset
    // Read as its machine has it, and again when its status says it changed (the desktop set it, or this did).
    LaunchedEffect(machineId, a.name, reachable, shown) {
        if (!reachable) return@LaunchedEffect
        model.quotaRecoveryPolicy(machineId, a.name).fold({ policy = it; why = null }, { why = humanError(it) })
    }
    val requester = remember { androidx.compose.foundation.relocation.BringIntoViewRequester() }
    var size by remember { mutableStateOf(androidx.compose.ui.unit.IntSize.Zero) }
    val below = with(androidx.compose.ui.platform.LocalDensity.current) { 48.dp.toPx() }
    LaunchedEffect(focus) {
        if (!focus) return@LaunchedEffect
        androidx.compose.runtime.withFrameNanos { }
        // With room under it for what it says once set.
        requester.bringIntoView(androidx.compose.ui.geometry.Rect(0f, 0f, size.width.toFloat(), size.height + below))
        focused()
    }
    val on = policy?.let(::autoResumeOf) ?: (shown == true)
    val can = reachable && policy != null && !busy
    fun save(v: Boolean) {
        val read = policy ?: return
        busy = true
        note = null
        scope.launch {
            model.setAutoResume(machineId, a.name, read, v).fold(
                { kept -> policy = kept; note = true to t("Quota recovery policy saved", "配额恢复策略已保存") },
                { e -> note = false to humanError(e) },
            )
            busy = false
        }
    }
    Column(Modifier.fillMaxWidth().bringIntoViewRequester(requester).onSizeChanged { size = it }) {
        SectionHeader(t("Quota Exhaustion Recovery", "配额耗尽恢复策略"))
        Column(Modifier.fillMaxWidth().aideCard()) {
            val press = remember { MutableInteractionSource() }
            Row(
                Modifier.fillMaxWidth().switchRow(on, enabled = can, interaction = press) { v -> save(v) }.padding(horizontal = 16.dp, vertical = 11.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(t("Wait for reset & auto-resume", "等待配额重置后自动恢复"), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
                IosSwitch(checked = on, enabled = can, onCheckedChange = null, interaction = press)
            }
            Text(
                t("Automatically resume quota-paused sessions once the quota window resets.", "因配额中断的会话在窗口重置后自动续跑。"),
                style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 10.dp),
            )
        }
        val said = note ?: why?.let { false to t("Couldn't read its policy: $it", "读不到它的恢复策略：$it") }
        said?.let { (ok, text) ->
            Text(text, style = MaterialTheme.typography.labelSmall, color = if (ok) Positive else Warning, modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
        }
    }
}

@Composable
private fun DefaultRow(k: String, v: String, enabled: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().then(if (enabled) Modifier.rowPress(onClick) else Modifier).padding(horizontal = 16.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(k, style = MaterialTheme.typography.bodyLarge)
        Text(v, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f), textAlign = androidx.compose.ui.text.style.TextAlign.End, maxLines = 2)
        if (enabled) Chevron()
    }
}

@Composable
private fun SettingRow(k: String, v: String) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 11.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(k, style = MaterialTheme.typography.bodyLarge)
        Text(v, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f), textAlign = androidx.compose.ui.text.style.TextAlign.End)
    }
}

@Composable
private fun ActionRow(text: String, danger: Boolean = false, onClick: () -> Unit) {
    Text(text, style = MaterialTheme.typography.bodyLarge, color = if (danger) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary,
        modifier = Modifier.fillMaxWidth().rowPress(onClick).padding(horizontal = 16.dp, vertical = 11.dp))
}
