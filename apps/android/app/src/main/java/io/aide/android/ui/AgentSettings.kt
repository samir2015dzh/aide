package io.aide.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.aide.android.api.AgentStatus
import io.aide.android.api.Machine
import io.aide.android.model.AppModel
import io.aide.android.model.Bot
import io.aide.android.model.agoText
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

private val whenFormat = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.SHORT).withZone(ZoneId.systemDefault())

/** An agent's name for a group of models, short: "Gemini Models" → "Gemini", "Claude and GPT models" → "Claude/GPT" (as the desktop's usageGroup). */
fun usageGroup(label: String): String =
    label.replace(Regex("\\s+models?$", RegexOption.IGNORE_CASE), "").replace(Regex("\\s+and\\s+", RegexOption.IGNORE_CASE), "/").trim()

/** An agent's plan usage in one line, showing HH:MM + detail when refresh fails (工单 #86, #143/#157, #217). */
fun usageLine(a: AgentStatus, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): String {
    val u = a.usage ?: return ""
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

@Composable
fun AgentSettings(model: AppModel, b: Bot, m: Machine) {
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
        message = t("It leaves Aide's lists; nothing on ${m.machineName} is uninstalled or deleted, and its history stays. A recheck of the machine shows it again.", "它会从 Aide 的列表里拿掉；${m.machineName} 上什么都不会卸载或删除，它的历史也都在。到设备页重新检查这台机器，它就会回来。"),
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
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text(t("Kickoff Pack", "开场加速包"), style = MaterialTheme.typography.bodyLarge)
                            Text(
                                t("Injects workspace snapshot & stage checklist guidance on new sessions", "新会话启动时注入工作区快照与阶段清单指引"),
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        IosSwitch(
                            checked = a.kickoffPack,
                            enabled = liveMachine.online,
                            onCheckedChange = { on -> scope.launch { model.setAgentKickoffPack(m.machineId, a.name, on) } },
                        )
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
                    if (showKickoffPreview) {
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
                            if (a.category == "personal") t("Listed with your personal agents; it still runs on its machine.", "列在你的个人 agent 里；它仍在原来的机器上运行。") else t("A coding agent of its machine: work for it goes to that machine.", "本机编码 Agent 归属它所在的机器，派活要先选那台机器。"),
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
