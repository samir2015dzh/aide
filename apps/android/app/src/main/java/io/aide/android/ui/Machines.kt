package io.aide.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.api.AgentStatus
import io.aide.android.api.AgentUpdate
import io.aide.android.api.Device
import io.aide.android.api.Machine
import io.aide.android.api.UpdateAgentResponse
import io.aide.android.model.AgentEntry
import io.aide.android.model.AppModel
import io.aide.android.model.ConnState
import io.aide.android.model.agentTitle
import io.aide.android.model.agoText
import io.aide.android.model.instantOrNull
import io.aide.android.model.machineKind
import io.aide.android.model.partTitle
import io.aide.android.model.pausedUntil
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import kotlinx.coroutines.launch

// A machine as a device (工单 #57, #100, #106): online, version, what runs, checking
// its agents again and showing hidden ones.

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun MachineHead(m: Machine, devices: List<Device>, modifier: Modifier) {
    Column(modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            DeviceFace(machineKind(m, devices), 40, m.online && m.unreachable.isEmpty())
            HSpace(12)
            Column(Modifier.weight(1f)) {
                Text(m.machineName, style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                m.status?.platform?.takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = aide.faint) }
            }
            when {
                m.syncing -> StatusPill(t("Updating", "更新中"), Tone.Live)
                m.online && m.unreachable.isEmpty() -> StatusPill(t("Online", "在线"), Tone.Good)
                m.online -> StatusPill(t("Unreachable", "不可达"), Tone.Warn)
                else -> StatusPill(t("Offline", "离线"), Tone.Quiet)
            }
        }
        val s = m.status
        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            s?.let { FactChip(t("${it.runningSessions} running", "${it.runningSessions} 个运行中")) }
            s?.maxSessions?.takeIf { it > 0 }?.let { FactChip(t("up to $it", "上限 $it 个")) }
            (s?.version ?: m.version).takeIf { it.isNotEmpty() }?.let { FactChip("v$it") }
            if (s?.paused == true) FactChip(t("taking no new sessions", "暂停接收新会话"))
        }
        if (m.unreachable.isNotEmpty() && m.online) Text(m.unreachable, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
    }
}

@Composable
internal fun MachineFoot(model: AppModel, m: Machine, empty: Boolean) {
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        if (empty) Text(t("No coding agent found here.", "这台机器上没有检测到编码 Agent。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        // Hidden by the owner (SetAgentHidden): named, to show again, as at the end of the desktop's list.
        m.status?.agents?.filter { it.hidden }?.takeIf { it.isNotEmpty() }?.let { hidden ->
            Text(t("${hidden.size} hidden:", "已隐藏 ${hidden.size} 个："), style = MaterialTheme.typography.bodySmall, color = aide.faint)
            hidden.forEach { a ->
                PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { scope.launch { model.setAgentHidden(m.machineId, a.name, false) } }, enabled = m.online) {
                    Text(t("Show ${agentTitle(a.name)}", "显示 ${agentTitle(a.name)}"))
                }
            }
        }
        if (m.online) TintedButton(onClick = { scope.launch { model.recheck(m.machineId) } }, modifier = Modifier.padding(top = 4.dp)) {
            Text(t("Check agents again", "重新检查 Agent"))
        }
    }
}

fun connTone(s: ConnState): Tone = when (s) {
    ConnState.OK -> Tone.Good
    ConnState.PARTIAL -> Tone.Warn
    ConnState.MISSING -> Tone.Bad
    ConnState.CHECKING -> Tone.Live
    ConnState.UNKNOWN -> Tone.Quiet
}

private val whenFormat = DateTimeFormatter.ofLocalizedDateTime(FormatStyle.SHORT).withZone(ZoneId.systemDefault())

/**
 * What a coding agent's bot page keeps of it (工单 #57, from the machine page's entry, 工单 #53): what its state means,
 * its parts (Claude Desktop and the command line, DSH's bridge plugin) and its account (DSH's DeepSeek), said quietly
 * without a second state; signing it in from here (工单 #51); whether it is paused, and the way to its bot's settings,
 * where pausing and hiding it live (工单 #193: one home; checking again is the machine's, once, under its agents).
 */
@Composable
internal fun AgentWorkbench(model: AppModel, m: Machine, e: AgentEntry, openSession: (String) -> Unit = {}, openSettings: () -> Unit = {}) {
    val scope = rememberCoroutineScope()
    val now = Instant.now()
    Column(Modifier.fillMaxWidth().aideInset().padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        val rest = e.text.substringAfter(" · ", "")
        listOfNotNull(rest.ifEmpty { null }?.let { "v$it" }, e.account).joinToString(" · ").ifEmpty { null }?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2)
        }
        // What its state means is said once, under its name at the top of its page (BotState.line).
        if (e.parts.isNotEmpty()) {
            Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                e.parts.forEach { p ->
                    Row {
                        Text(partTitle(p), style = MaterialTheme.typography.bodySmall, color = aide.faint, modifier = Modifier.weight(0.42f), maxLines = 1)
                        Text(p.was?.let { t("Last: $it", "上次：$it") } ?: p.text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface, modifier = Modifier.weight(0.58f))
                    }
                    if (p.was == null) p.lacks?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = aide.faint) }
                    // The bridge plugin (工单 #59): handed to DSH with one press; its task to open while it works or after.
                    if (p.was == null && (p.install || p.installSession.isNotEmpty())) Row(verticalAlignment = Alignment.CenterVertically) {
                        if (p.install && m.online && m.unreachable.isEmpty()) PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { scope.launch { model.installDSHBridge(m.machineId) } }) {
                            Text(if (p.installSession.isNotEmpty()) t("Have DSH try again", "再让 DSH 试一次") else t("Have DSH install it", "让 DSH 装好它"))
                        }
                        if (p.installSession.isNotEmpty()) PlainButton(onClick = { openSession(p.installSession) }) { Text(t("Open the install task", "看安装任务")) }
                    }
                }
            }
        }
        e.status?.let { a -> PauseLine(a) }
        e.status?.let { a -> if (a.available && a.update != null) AgentUpdateLine(model, m, a, a.update) }
        if (e.login) ClaudeLogin(model, m)
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(e.checkedAt?.let { t("Checked ${agoText(it, now)}", "${agoText(it, now)}检测") } ?: "", style = MaterialTheme.typography.labelSmall, color = aide.faint, modifier = Modifier.weight(1f))
            PlainButton(onClick = openSettings, contentPadding = PaddingValues(start = 10.dp, top = 8.dp, bottom = 8.dp)) { Text(t("Settings", "设置")) }
        }
    }
}

/**
 * Its CLI's own update check (工单 #178), as the desktop's Connect page says it: the newest release against the version
 * here, unknown when that can't be told; with one out, its own updater run on that machine, what it printed shown as it
 * printed it, what came of it said with its reach — new sessions use the new version, those running keep theirs.
 */
@Composable
internal fun AgentUpdateLine(model: AppModel, m: Machine, a: AgentStatus, u: AgentUpdate) {
    val scope = rememberCoroutineScope()
    var busy by remember(a.name) { mutableStateOf(false) }
    var res by remember(a.name) { mutableStateOf<UpdateAgentResponse?>(null) }
    val available = u.state == "AGENT_UPDATE_STATE_AVAILABLE"
    Text(
        when (u.state) {
            "AGENT_UPDATE_STATE_AVAILABLE" -> t("${u.latest} is out (${a.version} on this machine)", "有新版 ${u.latest}（这台机器上是 ${a.version}）")
            "AGENT_UPDATE_STATE_CURRENT" -> t("Up to date (${a.version})", "已是最新版（${a.version}）")
            else -> t("Latest version unknown: ${u.detail}", "最新版未知：${u.detail}")
        },
        style = MaterialTheme.typography.bodySmall, color = if (available) MaterialTheme.colorScheme.onSurface else aide.faint,
    )
    if (available && m.online && m.unreachable.isEmpty()) PlainButton(
        enabled = !busy, contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp),
        onClick = { busy = true; scope.launch { res = model.updateAgent(m.machineId, a.name); busy = false } },
    ) { Text(if (busy) t("Updating…", "正在更新…") else t("Update", "更新")) }
    res?.let { r ->
        Text(
            if (r.succeeded) t("Updated to ${r.version.ifEmpty { "?" }}: new sessions use the new version; running sessions keep theirs until they restart.", "已更新到 ${r.version.ifEmpty { "?" }}：新开的会话用新版；正在跑的会话保持旧版，重启后生效。")
            else t("The update didn't succeed: ${r.message}", "没有更新成功：${r.message}"),
            style = MaterialTheme.typography.bodySmall, color = if (r.succeeded) aide.greenText else aide.redText,
        )
        if (r.output.isNotEmpty()) Text(
            r.output.trimEnd(), style = MaterialTheme.typography.labelSmall, fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace,
            color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(Radius.Md)).background(aide.fill).padding(8.dp),
        )
    }
}

/**
 * Signing Claude Code's command line in on m from Aide (工单 #51, the owner's choice A; 工单 #118): its own sign-in starts
 * there and gives an address, no browser on that computer counted on. The address opens on this phone (or is copied to
 * any device); the code the page shows goes back from here. While it waits, stopping it. The same entry on its machine's
 * list, its bot's page and a session that failed not signed in (工单 #108).
 */
@Composable
internal fun ClaudeLogin(model: AppModel, m: Machine) {
    if (!m.online || m.unreachable.isNotEmpty()) return
    val scope = rememberCoroutineScope()
    val login = m.status?.agents?.firstOrNull { it.name == "claude" }?.login
    val waiting = login?.state == "AGENT_LOGIN_STATE_WAITING"
    val uri = LocalUriHandler.current
    val context = LocalContext.current
    var code by remember { mutableStateOf("") }
    if (waiting) Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (login.url.isNotEmpty()) {
            Text(login.url, style = MaterialTheme.typography.labelSmall, color = aide.faint, modifier = Modifier.semantics { contentDescription = t("Sign-in address", "登录地址") })
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = {
                    val scheme = runCatching { android.net.Uri.parse(login.url).scheme?.lowercase() }.getOrNull()
                    if (scheme == "http" || scheme == "https") {
                        runCatching { uri.openUri(login.url) }.onFailure {
                            model.say(t("Couldn't open the sign-in address in a browser.", "无法在浏览器中打开登录地址。"))
                        }
                    } else {
                        model.say(t("Refused to open an unsupported link scheme.", "已拒绝打开不受支持的链接协议。"))
                    }
                }) { Text(t("Open the sign-in address", "打开登录地址")) }
                PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { (context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("sign-in", login.url)) }) { Text(t("Copy address", "复制地址")) }
            }
            if (!login.codeSent) {
                IosField(code, { code = it }, Modifier.fillMaxWidth(), label = t("Code", "授权码"), placeholder = t("Paste the code the page shows", "粘贴页面给出的授权码"))
                PlainButton(
                    contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp),
                    onClick = { val c = code.trim(); if (c.isNotEmpty()) scope.launch { model.startAgentLogin(m.machineId, "claude", code = c); code = "" } },
                ) { Text(t("Submit code", "提交授权码")) }
            }
        }
        PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { scope.launch { model.startAgentLogin(m.machineId, "claude", cancel = true) } }) { Text(t("Cancel sign-in", "取消登录")) }
    } else Column {
        PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { scope.launch { model.startAgentLogin(m.machineId, "claude") } }) { Text(t("Sign in on ${m.machineName}", "在 ${m.machineName} 上登录")) }
        Text(t("Claude Code's sign-in on ${m.machineName} gives an address you open on any device; Aide never handles the account or the token.", "在 ${m.machineName} 上启动 Claude Code 的登录，给出登录地址，你在任意设备上打开它登录；Aide 不经手账号和令牌。"), style = MaterialTheme.typography.labelSmall, color = aide.faint)
    }
}

@Composable
private fun PauseLine(a: AgentStatus) {
    val until = pausedUntil(a)
    when {
        a.pause != null && until != null -> Text(t("Paused · resumes ${whenFormat.format(until)}", "已暂停 · ${whenFormat.format(until)} 自动恢复"), style = MaterialTheme.typography.bodySmall, color = Warning)
        a.pause != null -> Text(t("Paused", "已暂停"), style = MaterialTheme.typography.bodySmall, color = Warning)
        else -> instantOrNull(a.autoResumedAt)?.let { Text(t("Last resumed by itself at ${whenFormat.format(it)}", "上次于 ${whenFormat.format(it)} 到点自动恢复"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
    }
}

/**
 * Projects on this machine (#210 project-level auto-allow, #216 .antigravityignore viewer/editor).
 * Placed below coding agents on the machine card so agent actions keep their exact order.
 */
@Composable
internal fun MachineProjects(model: AppModel, m: Machine, projects: List<io.aide.android.api.Project>) {
    if (projects.isEmpty()) return
    val scope = rememberCoroutineScope()
    var editingIgnore by remember { mutableStateOf<io.aide.android.api.Project?>(null) }
    var expanded by remember(m.machineId) { mutableStateOf(false) }
    val collapsible = projects.size > 3
    val shown = if (!collapsible || expanded) projects else projects.take(2)
    Column(Modifier.fillMaxWidth().padding(top = 2.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(
                t("Projects (${projects.size})", "项目（${projects.size}）"),
                style = MaterialTheme.typography.labelLarge,
                color = aide.faint,
                modifier = Modifier.weight(1f),
            )
            if (collapsible) {
                PlainButton(
                    onClick = { expanded = !expanded },
                    contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                ) {
                    Text(
                        if (expanded) t("Collapse", "收起") else t("Show all (${projects.size})", "展开全部（${projects.size}）"),
                        style = MaterialTheme.typography.labelMedium,
                    )
                }
            }
        }
        shown.forEach { p ->
            var menuOpen by remember(p.projectId) { mutableStateOf(false) }
            val currentAutoAllow = io.aide.android.model.normalizeAutoAllow(p.acpAutoAllow)
            val pTitle = p.name.ifEmpty { p.path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\').ifEmpty { p.projectId } }
            Column(Modifier.fillMaxWidth().aideInset().padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        pTitle,
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (p.hasAntigravityIgnore) {
                        StatusPill(t("Ignore active", "已配忽略"), Tone.Good)
                    }
                }
                if (p.path.isNotEmpty()) {
                    Text(p.path, style = MaterialTheme.typography.labelSmall, color = aide.faint, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    androidx.compose.foundation.layout.Box(Modifier.weight(1f)) {
                        Row(
                            Modifier.clip(RoundedCornerShape(Radius.Sm)).rowPress { if (m.online) menuOpen = true }.padding(vertical = 4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(t("Auto-allow: ", "自动放行："), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, softWrap = false)
                            Text(
                                io.aide.android.model.autoAllowLabel(currentAutoAllow),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.primary,
                                fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false),
                            )
                            if (m.online) {
                                HSpace(4)
                                Chevron()
                            }
                        }
                        IosMenu(menuOpen, { menuOpen = false }, io.aide.android.model.autoAllowOptions().map { (id, label) ->
                            MenuEntry(label, checked = id == currentAutoAllow) {
                                menuOpen = false
                                if (id != currentAutoAllow) {
                                    scope.launch {
                                        if (model.setProjectAutoAllow(m.machineId, p.projectId, id)) {
                                            model.say(t("Project auto-allow is now $label", "项目自动放行已改为 $label"))
                                        }
                                    }
                                }
                            }
                        })
                    }
                    PlainButton(
                        onClick = { editingIgnore = p },
                        enabled = m.online,
                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp),
                    ) {
                        Text(".antigravityignore", style = MaterialTheme.typography.labelMedium, maxLines = 1)
                    }
                }
            }
        }
    }
    editingIgnore?.let { proj ->
        ProjectIgnoreDialog(model, m.machineId, proj) { editingIgnore = null }
    }
}

/** Viewer and editor dialog for a project's `.antigravityignore` file (#216). */
@Composable
internal fun ProjectIgnoreDialog(
    model: AppModel,
    machineId: String,
    project: io.aide.android.api.Project,
    onDismiss: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var loading by remember(project.projectId) { mutableStateOf(true) }
    var saving by remember(project.projectId) { mutableStateOf(false) }
    var path by remember(project.projectId) { mutableStateOf("") }
    var content by remember(project.projectId) { mutableStateOf("") }
    val pTitle = project.name.ifEmpty { project.path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\').ifEmpty { project.projectId } }

    androidx.compose.runtime.LaunchedEffect(machineId, project.projectId) {
        loading = true
        val res = model.getProjectIgnore(machineId, project.projectId)
        if (res != null) {
            path = res.path
            content = res.content
        }
        loading = false
    }

    IosAlert(
        onDismissRequest = { if (!saving) onDismiss() },
        title = "$pTitle · .antigravityignore",
        message = path.ifEmpty { t("Patterns excluded from Antigravity context indexing in this project.", "排除在 Antigravity 上下文索引之外的路径规则（一行一条，留空保存则移除文件）。") },
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !saving, onClick = onDismiss),
            AlertAction(if (saving) t("Saving…", "保存中…") else t("Save", "保存"), AlertRole.Preferred, enabled = !loading && !saving) {
                saving = true
                scope.launch {
                    val saved = model.setProjectIgnore(machineId, project.projectId, content)
                    saving = false
                    if (saved != null) {
                        model.say(t("Saved .antigravityignore", "已保存 .antigravityignore"))
                        onDismiss()
                    }
                }
            },
        ),
    ) {
        if (loading) {
            androidx.compose.foundation.layout.Box(Modifier.fillMaxWidth().padding(vertical = 16.dp), contentAlignment = Alignment.Center) {
                ActivityIndicator(size = 22.dp)
            }
        } else {
            IosField(
                value = content,
                onValueChange = { content = it },
                singleLine = false,
                placeholder = "node_modules/\ndist/\n*.lock",
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}
