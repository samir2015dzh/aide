package io.aide.android.ui

import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.width
import androidx.compose.ui.graphics.Color
import androidx.compose.foundation.layout.Spacer
import androidx.compose.material3.Icon
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.clickable
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.semantics.clearAndSetSemantics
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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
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
import io.aide.android.model.AgentEntry
import io.aide.android.model.AppModel
import io.aide.android.model.ConnRow
import io.aide.android.model.ConnState
import io.aide.android.model.agentTitle
import io.aide.android.model.agoText
import io.aide.android.model.instantOrNull
import io.aide.android.model.machineKind
import io.aide.android.model.partTitle
import io.aide.android.model.pausedUntil
import io.aide.android.model.reasonText
import java.time.Instant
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
                // Its Aide's version is said at the card's foot, with updating it; here only where the foot has no such line.
                val version = (m.status?.version ?: m.version).takeIf { it.isNotEmpty() && m.status?.selfUpdate == null && !m.online }
                listOfNotNull(m.status?.platform?.ifEmpty { null }, version?.let { "v$it" }).takeIf { it.isNotEmpty() }?.let { Text(it.joinToString(" · "), style = MaterialTheme.typography.bodySmall, color = aide.faint) }
            }
            // Online is the face's dot (and its words to a screen reader); anything else is said.
            val (state, tone) = when {
                m.syncing -> t("Updating", "更新中") to Tone.Live
                m.online && m.unreachable.isEmpty() -> null to Tone.Good
                m.online -> t("Unreachable", "不可达") to Tone.Warn
                else -> t("Offline", "离线") to Tone.Quiet
            }
            state?.let { StatusPill(it, tone) }
            // Its load at a glance (安卓重新设计稿 v1): a ring of the sessions running against its limit.
            m.status?.takeIf { it.maxSessions > 0 }?.let { HSpace(10); LoadRing(it.runningSessions, it.maxSessions) }
        }
        val facts = listOfNotNull(
            m.status?.runningSessions?.takeIf { it > 0 && (m.status?.maxSessions ?: 0) == 0 }?.let { t("$it running", "$it 个进行中") },
            t("taking no new sessions", "暂停接收新会话").takeIf { m.status?.paused == true },
        )
        if (facts.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) { facts.forEach { FactChip(it) } }
        // The relay's own refusal (工单 #309, aide-relay) in the owner's language.
        val why = if (m.unreachable.startsWith("the server has ")) reasonText("relay_busy", emptyMap(), m.unreachable) else null
        if (m.unreachable.isNotEmpty() && m.online) Text(why ?: m.unreachable, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
    }
}

/** Sessions running of the most a machine takes, as a ring filling as it loads (blue, amber once full). */
@Composable
private fun LoadRing(running: Int, max: Int) {
    val frac = androidx.compose.animation.core.animateFloatAsState((running.toFloat() / max).coerceIn(0f, 1f), Motion.smooth(), label = "load")
    val said = t("$running running, up to $max at once", "$running 个进行中，最多同时 $max 个")
    val track = aide.fill2
    val c = if (running >= max) aide.orange else aide.accent
    // Grows with a large system font, so "10/10" stays inside the ring (工单 #288).
    Box(Modifier.size(fontScaled(38.dp)).clearAndSetSemantics { contentDescription = said }, contentAlignment = Alignment.Center) {
        androidx.compose.foundation.Canvas(Modifier.fillMaxSize()) {
            val w = 3.5.dp.toPx()
            val st = androidx.compose.ui.graphics.drawscope.Stroke(w, cap = androidx.compose.ui.graphics.StrokeCap.Round)
            val inset = w / 2f
            val sz = androidx.compose.ui.geometry.Size(size.width - w, size.height - w)
            val tl = androidx.compose.ui.geometry.Offset(inset, inset)
            drawArc(track, 0f, 360f, false, tl, sz, style = st)
            if (frac.value > 0f) drawArc(c, -90f, 360f * frac.value, false, tl, sz, style = st)
        }
        Text("$running/$max", style = IosType.Badge, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.onSurface)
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
        MachineAideUpdate(model, m)
    }
}

/**
 * Aide on the machine, and updating it from this phone (工单 #250), as the desktop's machine page has it: what `aided
 * update` does there, asked through the relay, nobody at that machine; its new version read back from its status once
 * it is back. With sessions running it waits for them; updating at once, which ends their turns, is asked first. One
 * that can't be updated from here says why.
 */
@Composable
internal fun MachineAideUpdate(model: AppModel, m: Machine) {
    // Asked of the app, which keeps it (工单 #297 #8): this row scrolled away or the page left doesn't call it off.
    val updates by model.machineUpdates.collectAsState()
    val busy = updates[m.machineId]?.busy == true
    var confirming by remember(m.machineId) { mutableStateOf(false) }
    val su = m.status?.selfUpdate
    val version = m.status?.version ?: m.version
    val ask = { now: Boolean -> model.askMachineUpdate(m.machineId, now) }
    val a = updates[m.machineId]?.answer
    var canAsk = false
    val line = when {
        a?.outcome == "updating" && version == a.latest -> t("Updated to ${a.latest}.", "已更新到 ${a.latest}。")
        a?.outcome == "updating" -> t("Updating to ${a.latest}: the machine restarts for a moment, and the new version shows here once it's back.", "正在更新到 ${a.latest}：那台机器会重启一下，回来后这里显示新版本。")
        su == null -> if (m.online) t("Aide on this machine is older and can't be updated from here yet: update it there once (aided update).", "这台机器上的 Aide 较旧，还不能从这里更新：在那台机器上更新一次（aided update）。") else null
        su.unsupported == "app" -> t("Updates with the Aide app.", "随 Aide 应用一起更新。")
        su.unsupported.isNotEmpty() -> t("aided doesn't run as its service there, so it can't be updated from here: run aided update on it.", "aided 在那台机器上不是以服务方式运行，不能从这里更新：请在那台机器上运行 aided update。")
        !m.online -> t("Offline: it can be updated once it's back.", "机器离线，回来后才能从这里更新。")
        su.waiting.isNotEmpty() -> t("Updates to ${su.waiting} once the sessions running there end.", "等这台机器上正在跑的会话结束后更新到 ${su.waiting}。")
        else -> {
            canAsk = true
            when {
                su.error.isNotEmpty() -> t("The last update didn't succeed: ${su.error}", "上次更新没成功：${su.error}")
                a?.outcome == "current" && su.available.isEmpty() -> t("Up to date.", "已是最新版。")
                su.available.isNotEmpty() -> t("${su.available} is out.", "有新版 ${su.available}。")
                else -> t("Only signed, newer releases are installed; with sessions running it waits for them to end.", "只会装有签名的更高版本；有会话在跑时等它们结束再更新。")
            }
        }
    }
    if (line == null) return
    if (confirming) IosAlert(
        onDismissRequest = { confirming = false },
        title = t("Update Aide on ${m.machineName} now?", "现在就更新 ${m.machineName} 上的 Aide？"),
        message = t("aided restarts there, which ends the turn of each session running; the sessions stay, and you can go on in them afterwards.", "那台机器会重启 aided，正在跑的会话这一轮会被结束；会话本身都保留，之后可以接着发消息。"),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel) { confirming = false },
            AlertAction(t("Update Now", "立即更新"), AlertRole.Destructive) { confirming = false; ask(true) },
        ),
    )
    Column(Modifier.fillMaxWidth().padding(top = 10.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(t("Aide on this machine", "这台机器上的 Aide") + (if (version.isNotEmpty()) " · v$version" else ""), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface)
        Text(line, style = MaterialTheme.typography.bodySmall, color = if (su?.error?.isNotEmpty() == true && canAsk) aide.redText else aide.faint)
        if (canAsk) PlainButton(enabled = !busy, contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { ask(false) }) {
            Text(
                when {
                    busy -> t("Checking…", "正在检查…")
                    su?.available?.isNotEmpty() == true -> t("Update to ${su.available}", "更新到 ${su.available}")
                    else -> t("Check for updates", "检查更新")
                },
            )
        }
        if (su?.waiting?.isNotEmpty() == true && m.online && a?.outcome != "updating") PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { confirming = true }) {
            Text(t("Update Now", "立即更新"))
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

/**
 * Installing DSH's bridge plugin (工单 #59), for its row p: handed to DSH with one press; its task to open (where the
 * page can) while it works or after. The same wherever the plugin's state shows (工单 #307): one line, [lead] where the
 * page has not said it, with the button; [why] and how the install works (工单 #283) fold under it.
 */
@Composable
internal fun PluginInstall(model: AppModel, m: Machine, p: ConnRow, openSession: ((String) -> Unit)? = null, lead: String? = null, why: String? = null, handed: suspend () -> Unit = {}) {
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    val task = p.installSession.takeIf { it.isNotEmpty() && openSession != null }
    var open by rememberSaveable(m.machineId) { mutableStateOf(false) }
    if (!p.install && task == null && lead == null) return
    @Composable fun Install() {
        if (p.install && m.online && m.unreachable.isEmpty()) TintedButton(enabled = !busy, onClick = {
            busy = true
            scope.launch {
                model.installDSHBridge(m.machineId)
                handed()
                busy = false
            }
        }) {
            Text(
                when {
                    busy -> t("Handing it to DSH…", "正在交给 DSH…")
                    p.reinstall -> t("Reinstall or update the plugin", "重新安装／更新插件")
                    p.installSession.isNotEmpty() -> t("Have DSH try again", "再让 DSH 试一次")
                    else -> t("Have DSH install it", "让 DSH 装好它")
                },
            )
        }
    }
    // Where the install works: Aide's own project, named, and what becomes of it.
    val how = if (p.install) t(
        "This uses Aide’s own project aide-dsh-bridge: the aide-bridge folder in the DSH folder (where the plugin’s package and the configuration backups are), and DSH installs it there, in place. The project is not in your list of projects and is removed when the install ends; the folder and the install’s record stay.",
        "这一单落在 Aide 专用的项目 aide-dsh-bridge：它就是 DSH 目录下的 aide-bridge 文件夹（插件包、配置备份都在那里），DSH 在那里就地安装。这个项目不进你的项目列表，装完自动注销，文件夹和安装记录留着。",
    ) else null
    val more = listOfNotNull(why, how)
    Column(Modifier.fillMaxWidth()) {
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp), itemVerticalAlignment = Alignment.CenterVertically) {
            if (lead != null) Text(lead, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, color = Warning)
            Install()
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(14.dp), itemVerticalAlignment = Alignment.CenterVertically) {
            if (more.isNotEmpty()) ExpandLink(if (why != null) t("Why", "为什么") else t("How it installs", "怎么装的"), open, Modifier.padding(vertical = 6.dp)) { open = !open }
            if (task != null) PlainButton(contentPadding = PaddingValues(vertical = 6.dp), onClick = { openSession?.invoke(task) }) { Text(t("Open the install task", "看安装任务")) }
        }
        Reveal(open && more.isNotEmpty()) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                more.forEach { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
        }
    }
}

/**
 * A coding agent's connection, at the top of its settings page (moved there from the machine card, 所有者 2026-12-16; 工单 #57, #53): what its state means,
 * its parts (Claude Desktop and the command line, DSH's bridge plugin) and its account (DSH's DeepSeek), said quietly
 * without a second state; signing it in from here (工单 #51); whether it is paused, and the way to its bot's settings,
 * where pausing and hiding it live (工单 #193: one home; checking again is the machine's, once, under its agents).
 */
@Composable
internal fun AgentConnection(model: AppModel, m: Machine, e: AgentEntry, openSession: (String) -> Unit = {}) {
    val now = Instant.now()
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        // Its version, unless a part below already says it (命令行 · 2.1.333).
        e.status?.version?.takeIf { v -> v.isNotEmpty() && e.parts.none { it.text.contains(v) } }?.let { v ->
            Row {
                Text(t("Version", "版本"), style = MaterialTheme.typography.bodySmall, color = aide.faint, modifier = Modifier.weight(0.42f), maxLines = 1)
                Text(v, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurface, modifier = Modifier.weight(0.58f))
            }
        }
        e.account?.let {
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
                    if (p.was == null) PluginInstall(model, m, p, openSession)
                }
            }
        }
        e.status?.let { a -> PauseLine(a) }
        e.status?.let { a -> if (a.available && a.update != null) AgentUpdateLine(model, m, a, a.update) }
        // A relogin under way shows in its account's section below (工单 #238), not twice.
        if (e.login && e.status?.login?.let { it.relogin && it.state == "AGENT_LOGIN_STATE_WAITING" } != true) AgentSignIn(model, m)
        // Its account is the page's own section, below (工单 #238).
        e.checkedAt?.let { Text(t("Checked ${agoText(it, now)}", "${agoText(it, now)}检测"), style = MaterialTheme.typography.labelSmall, color = aide.faint) }
    }
}

/**
 * Its CLI's own update check (工单 #178), as the desktop's Connect page says it: the newest release against the version
 * here, unknown when that can't be told; with one out, its own updater run on that machine, what it printed shown as it
 * printed it, what came of it said with its reach — new sessions use the new version, those running keep theirs.
 */
@Composable
internal fun AgentUpdateLine(model: AppModel, m: Machine, a: AgentStatus, u: AgentUpdate) {
    // Asked of the app, which keeps it (工单 #297 #8): leaving the page doesn't call it off.
    val updates by model.agentUpdates.collectAsState()
    val busy = updates["${m.machineId}/${a.name}"]?.busy == true
    val res = updates["${m.machineId}/${a.name}"]?.answer
    val available = u.state == "AGENT_UPDATE_STATE_AVAILABLE"
    // One row: what is out, and the button to it beside it (工单 #286 同批), not a link on a line of its own.
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(
            when (u.state) {
                // The version here is said under its name, above: not again here.
                "AGENT_UPDATE_STATE_AVAILABLE" -> t("${u.latest} is out", "有新版 ${u.latest}")
                "AGENT_UPDATE_STATE_CURRENT" -> t("Up to date", "已是最新版")
                else -> t("Latest version unknown: ${u.detail}", "最新版未知：${u.detail}")
            },
            style = MaterialTheme.typography.bodySmall, color = if (available) MaterialTheme.colorScheme.onSurface else aide.faint, modifier = Modifier.weight(1f),
        )
        if (available && m.online && m.unreachable.isEmpty()) TintedButton(
            enabled = !busy, contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp), modifier = Modifier.padding(start = 8.dp),
            onClick = { model.askAgentUpdate(m.machineId, a.name) },
        ) { Text(if (busy) t("Updating…", "正在更新…") else t("Update", "更新")) }
    }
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
 * Signing a coding agent in on m from Aide: Claude Code's command line (工单 #51, the owner's choice A; 工单 #118), whose
 * own sign-in starts there and gives an address, no browser on that computer counted on — the address opens on this
 * phone (or is copied to any device), and the code the page shows goes back from here; or Antigravity's ACP server (工单
 * #183), which finishes in the browser on that computer and takes no code back. While it waits, stopping it. The same
 * entry on its machine's list, its bot's page, a session that failed not signed in (工单 #108), and its account's
 * section, where a relogin shows its progress (工单 #238).
 */
@Composable
internal fun AgentSignIn(model: AppModel, m: Machine, agent: String = "claude") {
    if (!m.online || m.unreachable.isNotEmpty()) return
    val scope = rememberCoroutineScope()
    val login = m.status?.agents?.firstOrNull { it.name == agent }?.login
    val waiting = login?.state == "AGENT_LOGIN_STATE_WAITING"
    val uri = LocalUriHandler.current
    val context = LocalContext.current
    var code by rememberSaveable { mutableStateOf("") }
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
                PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = {
                    (context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("sign-in", login.url))
                    model.say(t("Copied the sign-in address", "已复制登录地址"))
                }) { Text(t("Copy address", "复制地址")) }
            }
            if (!login.codeSent && !login.noCode) {
                IosField(code, { code = it }, Modifier.fillMaxWidth(), label = t("Code", "授权码"), placeholder = t("Paste the code the page shows", "粘贴页面给出的授权码"))
                PlainButton(
                    contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp),
                    onClick = { val c = code.trim(); if (c.isNotEmpty()) scope.launch { model.startAgentLogin(m.machineId, agent, code = c); code = "" } },
                ) { Text(t("Submit code", "提交授权码")) }
            }
        }
        PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { scope.launch { model.startAgentLogin(m.machineId, agent, cancel = true) } }) { Text(t("Cancel sign-in", "取消登录")) }
    } else Column {
        PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { scope.launch { model.startAgentLogin(m.machineId, agent) } }) { Text(t("Sign in on ${m.machineName}", "在 ${m.machineName} 上登录")) }
        Text(
            if (agent == "claude") t("Claude Code's sign-in on ${m.machineName} gives an address you open on any device; Aide never handles the account or the token.", "在 ${m.machineName} 上启动 Claude Code 的登录，给出登录地址，你在任意设备上打开它登录；Aide 不经手账号和令牌。")
            else t("${agentTitle(agent)}'s sign-in opens Google's sign-in page in the browser on ${m.machineName}; Aide never handles the account or the token.", "在 ${m.machineName} 上启动 ${agentTitle(agent)} 的登录，会在那台电脑的浏览器里打开 Google 账号授权页；Aide 不经手账号和令牌。"),
            style = MaterialTheme.typography.labelSmall, color = aide.faint,
        )
    }
}

/** What came of a relogin stays said on its entry this long once it ended (工单 #238). */
private const val RELOGIN_OUTCOME_MINUTES = 30L

/**
 * The account an agent Aide signs in (Claude Code, Antigravity) is signed in to, and switching it (工单 #238), as the
 * desktop has it: the account the agent names, or that it names none (Antigravity's server never does), never left
 * blank; "Switch account…" says first what it does, then signs the agent out on its machine and in afresh, its progress
 * and outcome said here, where it was asked, with the default model the new account no longer offers said at once and
 * set aside with one press. An agent whose sign-out Aide can't drive says why and what to do by hand.
 */
@Composable
internal fun SignedInAccount(model: AppModel, m: Machine, a: AgentStatus) {
    if (!a.available || a.capabilities?.loginInAide != true) return
    val scope = rememberCoroutineScope()
    var asking by remember(a.name) { mutableStateOf(false) }
    var howTo by remember(a.name) { mutableStateOf(false) }
    val title = agentTitle(a.name)
    val reachable = m.online && m.unreachable.isEmpty()
    val signedIn = a.loggedIn || a.loginUnconfirmed
    val l = a.login?.takeIf { it.relogin }?.takeIf {
        it.state == "AGENT_LOGIN_STATE_WAITING" || (instantOrNull(it.endedAt)?.let { e -> e.plusSeconds(RELOGIN_OUTCOME_MINUTES * 60).isAfter(Instant.now()) } ?: false)
    }
    val waiting = l?.state == "AGENT_LOGIN_STATE_WAITING"
    val gone = a.login?.takeIf { it.relogin && it.state == "AGENT_LOGIN_STATE_SUCCEEDED" && it.modelGone.isNotEmpty() && a.defaults?.model == it.modelGone }?.modelGone
    val small = MaterialTheme.typography.bodySmall
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        // The account it is signed in to, as one more row of its parts' table (工单 #286 同批): "账号" and the address,
        // or, said as short, that it names none.
        if (!signedIn) Text(t("$title is not signed in.", "$title 现在没有登录。"), style = small, color = MaterialTheme.colorScheme.onSurface)
        else Row(Modifier.semantics(mergeDescendants = true) {}) {
            Text(t("Account", "账号"), style = small, color = aide.faint, modifier = Modifier.weight(0.42f), maxLines = 1)
            Text(
                when {
                    a.signedInAs.isNotEmpty() -> a.signedInAs
                    a.name == "antigravity" -> t("Not said", "不报出")
                    else -> t("Not said (API key or third-party provider)", "未报出（API 密钥或第三方登录）")
                },
                style = small, color = if (a.signedInAs.isNotEmpty()) MaterialTheme.colorScheme.onSurface else aide.faint,
                modifier = Modifier.weight(0.58f), maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
        }
        if (waiting) Text(
            if (l?.noCode == true) t("Signed out of the old account. Finish signing in with the Google account to switch to in the browser on ${m.machineName} (if the old account is picked, choose \"Use another account\").", "已退出原来的账号。在 ${m.machineName} 的浏览器里用要换成的 Google 账号完成授权（若默认选中了原来的账号，在授权页上点「使用其他账号」）。")
            else t("Signed out of the old account. Open the sign-in address below, sign in with the account to switch to, then enter the code the page shows.", "已退出原来的账号。打开下面的登录地址，用要换成的账号登录，再把页面给出的授权码填回来。"),
            style = MaterialTheme.typography.labelSmall, color = aide.faint,
        )
        when (l?.state) {
            "AGENT_LOGIN_STATE_SUCCEEDED" -> Text(t("Switched: $title is signed in, and its models were read again.", "换号完成，$title 已登录，模型清单已重新读取。"), style = small, color = aide.greenText)
            "AGENT_LOGIN_STATE_FAILED" -> Text(t("Not switched: ${l?.detail.orEmpty().ifEmpty { "no reason given" }}", "这次没换成：${l?.detail.orEmpty().ifEmpty { "没有给出原因" }}"), style = small, color = aide.redText)
            "AGENT_LOGIN_STATE_TIMED_OUT" -> Text(t("Not switched: the sign-in wasn't finished within 15 minutes and was stopped.", "这次没换成：15 分钟内没有完成登录，已停止。"), style = small, color = aide.redText)
            "AGENT_LOGIN_STATE_CANCELLED" -> Text(t("Switching was cancelled.", "已取消换号。"), style = small, color = aide.redText)
        }
        if (l?.modelsStale == true) Text(t("Its models couldn't be read again after switching: the ones shown may still be the old account's. Check the machine again in a moment.", "换号后没能重新读到模型清单，现在显示的可能还是原账号的；稍后到机器页重新检查一次。"), style = small, color = aide.redText)
        if (gone != null) {
            Text(t("The default model $gone isn't offered by the new account: new tasks that name no model will fail to start until it's changed.", "之前设的默认模型 $gone 新账号不提供了：不改的话，没指定模型的新任务会启动失败。"), style = small, color = aide.redText)
            if (reachable) PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = {
                // Its sessions then run with the model the new account itself starts with.
                val d = a.defaults ?: io.aide.android.api.AgentDefaults()
                scope.launch { model.setAgentDefaults(m.machineId, d.copy(agent = a.name, model = "", effort = "")) }
            }) { Text(t("Use the new account's own default", "改用新账号自己的默认模型")) }
        }
        when {
            waiting -> AgentSignIn(model, m, a.name)
            // Why Aide can't switch it, and how to by hand: a tap away, not a paragraph on every machine card.
            a.capabilities?.relogin != true -> if (howTo || !signedIn) Text(
                if (a.name == "antigravity") t("Antigravity doesn't say which Google account it is signed in to, and Aide doesn't read its credentials. The Antigravity ACP server on ${m.machineName} has no sign-out (ACP logout), so Aide can't switch its account. To switch: update the Antigravity ACP server from Aide's Connect page on a computer first; or send /logout in an Antigravity task on ${m.machineName}, then sign in here. After switching, check that its model list changed.", "Antigravity 不报出登录的是哪个 Google 账号，Aide 也不去读它的凭据。${m.machineName} 上的 Antigravity ACP 服务端不支持退出登录（ACP logout），Aide 没法替它换号。要换号：先在电脑上的 Aide「连接」页把 Antigravity ACP 服务端更新到新版；或在 ${m.machineName} 上的一个 Antigravity 任务里发送 /logout，再回到这里登录。换号后可看模型清单是否跟着变了来确认。")
                else t("Aide can't sign $title out: sign it out of its account in a terminal on ${m.machineName}, then come back to sign it in.", "Aide 没法替 $title 退出登录：请在 ${m.machineName} 的终端里先退出它当前的账号，再回来登录。"),
                style = MaterialTheme.typography.labelSmall, color = aide.faint,
            ) else if (signedIn) PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { howTo = true }) { Text(t("How to switch account…", "怎么换号…")) }
            !reachable -> Unit
            signedIn && asking -> {
                Text(t("$title is signed out on ${m.machineName} first, then signed in afresh. Until that's done it is signed out, and new tasks for it fail; tasks already running are not affected.", "会先在 ${m.machineName} 上退出 $title 现在的账号，再发起一次全新登录。登录完成前它是未登录的，这期间派给它的新任务会失败；正在跑的任务不受影响。"), style = small)
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { asking = false; scope.launch { model.startAgentLogin(m.machineId, a.name, relogin = true) } }) { Text(t("Sign out and sign in again", "退出并重新登录")) }
                    PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { asking = false }) { Text(t("Not now", "先不换")) }
                }
            }
            signedIn -> PlainButton(contentPadding = PaddingValues(end = 10.dp, top = 8.dp, bottom = 8.dp), onClick = { asking = true }) { Text(t("Switch account / sign in again…", "切换账号 / 重新登录…")) }
            // Signed out (a relogin that did not finish leaves it so): signed in again here; Claude Code's sign-in is
            // offered where its state is said, already.
            a.name != "claude" -> AgentSignIn(model, m, a.name)
        }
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
 * Projects on this machine (#210 project-level auto-allow, #216 .antigravityignore viewer/editor), below its coding
 * agents. The list says what tells them apart, nothing more (工单 #286): a row each, its name and its path, and its
 * auto-allow only when it is not the default. What is set on one, its auto-allow and its ignore rules, is in its sheet,
 * a tap away; a file name is never put on the list.
 */
@Composable
internal fun MachineProjects(model: AppModel, m: Machine, projects: List<io.aide.android.api.Project>) {
    if (projects.isEmpty()) return
    var opened by remember { mutableStateOf<io.aide.android.api.Project?>(null) }
    // Projects that are the same folder (工单 #297), as its machine says: each such folder said once, to merge.
    val twins = remember(projects) { duplicateGroups(projects) }
    var merging by remember(m.machineId) { mutableStateOf<Pair<io.aide.android.api.Project, List<io.aide.android.api.Project>>?>(null) }
    var expanded by remember(m.machineId) { mutableStateOf(false) }
    val collapsible = projects.size > 3
    val shown = if (collapsible) projects.take(2) else projects
    Column(Modifier.fillMaxWidth().padding(top = 2.dp)) {
        Row(Modifier.fillMaxWidth().padding(bottom = 2.dp), verticalAlignment = Alignment.CenterVertically) {
            // How many, as every section's heading gives it: a count badge after the name, not "（n）".
            Row(Modifier.weight(1f).semantics(mergeDescendants = true) {}, verticalAlignment = Alignment.CenterVertically) {
                Text(t("Projects", "项目"), style = MaterialTheme.typography.labelLarge, color = aide.faint)
                HSpace(6)
                CountBadge(projects.size)
            }
            if (collapsible) {
                // The count is beside the heading already.
                ExpandLink(if (expanded) t("Collapse", "收起") else t("Show all", "展开全部"), expanded, Modifier.padding(horizontal = 6.dp, vertical = 6.dp), MaterialTheme.typography.labelMedium) { expanded = !expanded }
            }
        }
        twins.forEach { g ->
            Row(Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(
                    t("${projectTitle(g.first)}: ${g.second.size + 1} projects are the same folder", "${projectTitle(g.first)} 有 ${g.second.size + 1} 个项目是同一个文件夹"),
                    style = MaterialTheme.typography.bodySmall, color = Warning, modifier = Modifier.weight(1f),
                )
                if (m.online) TintedButton(
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp), modifier = Modifier.padding(start = 8.dp),
                    onClick = { merging = g },
                ) { Text(t("Merge", "合并")) }
            }
        }
        @Composable fun ProjectRow(i: Int, p: io.aide.android.api.Project) {
            if (i > 0) Hairline(Modifier.padding(start = 40.dp))
            val autoAllow = io.aide.android.model.normalizeAutoAllow(p.acpAutoAllow)
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(Radius.Sm)).rowPress { opened = p }.padding(vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                IconTile(AideIcons.Folder, aide.fill, MaterialTheme.colorScheme.onSurfaceVariant, size = 30.dp, iconSize = 16.dp, corner = 8.dp)
                HSpace(10)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                    Text(projectTitle(p), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    projectPathLine(p).takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = aide.faint, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) }
                    if (autoAllow != "off") Text(
                        t("Auto-allow: ", "自动放行：") + io.aide.android.model.autoAllowLabel(autoAllow),
                        style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                }
                HSpace(6)
                Chevron()
            }
        }
        shown.forEachIndexed { i, p -> ProjectRow(i, p) }
        if (collapsible) Reveal(expanded) { projects.drop(shown.size).forEachIndexed { i, p -> ProjectRow(shown.size + i, p) } }
    }
    opened?.let { p ->
        // Read from the list as it is now, so a change made in the sheet shows there at once.
        ProjectSheet(model, m, projects.firstOrNull { it.projectId == p.projectId } ?: p) { opened = null }
    }
    merging?.let { (keep, drops) -> MergeProjectsAlert(model, m, keep, drops) { merging = null } }
}

/**
 * Projects of a machine that are the same folder (工单 #297): by the one to keep, the others its machine names
 * (Project.duplicateOf); one whose kept project isn't listed is left out.
 */
internal fun duplicateGroups(projects: List<io.aide.android.api.Project>): List<Pair<io.aide.android.api.Project, List<io.aide.android.api.Project>>> =
    projects.filter { it.duplicateOf.isNotEmpty() }.groupBy { it.duplicateOf }
        .mapNotNull { (keep, drops) -> projects.firstOrNull { it.projectId == keep && it.duplicateOf.isEmpty() }?.let { it to drops } }

/** A project's second line: its folder; with the id too when another project is that folder (工单 #297), to tell them apart. */
internal fun projectPathLine(p: io.aide.android.api.Project): String =
    if (p.duplicateOf.isEmpty()) p.path else listOf(p.path, p.projectId).filter { it.isNotEmpty() }.joinToString(" · ")

/**
 * Merging projects that are the same folder (工单 #297), asked first: which is kept and which go, by name and folder;
 * the kept one takes their coding agents, sessions and settings. Asked of the app, so the alert closed meanwhile doesn't
 * call it off.
 */
@Composable
private fun MergeProjectsAlert(model: AppModel, m: Machine, keep: io.aide.android.api.Project, drops: List<io.aide.android.api.Project>, onDismiss: () -> Unit) {
    var busy by remember(keep.projectId) { mutableStateOf(false) }
    val title = projectTitle(keep)
    val gone = drops.joinToString("\n") { t("· ${projectTitle(it)} (${projectPathLine(it)})", "· ${projectTitle(it)}（${projectPathLine(it)}）") }
    IosAlert(
        onDismissRequest = { if (!busy) onDismiss() },
        title = t("Merge into $title?", "合并到「$title」？"),
        message = t(
            "Kept: $title (${keep.path.ifEmpty { keep.projectId }})\nMerged into it and removed:\n$gone\nTheir coding agents, sessions, agent defaults and bot settings move to the kept project.",
            "保留：$title（${keep.path.ifEmpty { keep.projectId }}）\n合并进去后移除：\n$gone\n它们的编码 Agent、会话、Agent 默认设置和 bot 参数都改到保留的项目上。",
        ),
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !busy, onClick = onDismiss),
            AlertAction(if (busy) t("Merging…", "合并中…") else t("Merge Them", "确认合并"), AlertRole.Preferred, enabled = !busy) {
                busy = true
                model.scope.launch {
                    val ok = model.mergeProjects(m.machineId, keep.projectId, drops.map { it.projectId })
                    busy = false
                    if (ok) {
                        model.say(t("Merged into $title", "已合并到「$title」"))
                        onDismiss()
                    }
                }
            },
        ),
    )
}

/** A project's name: the one the owner gave it, else its folder's, else its id. */
private fun projectTitle(p: io.aide.android.api.Project): String =
    p.name.ifEmpty { p.path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\').ifEmpty { p.projectId } }

/**
 * One project's sheet (工单 #286): where it is, its auto-allow (#210) as a choice of three, and its ignore rules (#216)
 * said as whether there are any, the editor a tap away. With its machine offline, nothing here can be changed.
 */
@Composable
private fun ProjectSheet(model: AppModel, m: Machine, p: io.aide.android.api.Project, onDismiss: () -> Unit) {
    val scope = rememberCoroutineScope()
    var editingIgnore by remember { mutableStateOf(false) }
    val autoAllow = io.aide.android.model.normalizeAutoAllow(p.acpAutoAllow)
    IosSheet(onDismissRequest = onDismiss, title = projectTitle(p)) {
        Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (p.path.isNotEmpty()) Text(p.path, style = MaterialTheme.typography.bodySmall, color = aide.faint, modifier = Modifier.fillMaxWidth())
            if (!m.online) Text(t("${m.machineName} is offline: these can be changed once it's back.", "${m.machineName} 离线，回来后才能修改。"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            SectionHeader(t("Auto-allow", "自动放行"))
            GroupRows(io.aide.android.model.autoAllowOptions()) { (id, label) ->
                CheckRow(label, checked = id == autoAllow) {
                    if (m.online && id != autoAllow) scope.launch {
                        if (model.setProjectAutoAllow(m.machineId, p.projectId, id)) model.say(t("Project auto-allow is now $label", "项目自动放行已改为 $label"))
                    }
                }
            }
            SectionHeader(t("Antigravity context", "Antigravity 上下文"))
            Row(
                Modifier.fillMaxWidth().aideCard().rowPress { if (m.online) editingIgnore = true }.heightIn(min = 48.dp).padding(horizontal = 16.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text(t("Ignore rules", "忽略规则"), style = IosType.Body)
                    Text(
                        if (p.hasAntigravityIgnore) t("Set: some paths are kept out of its context", "已设置：部分路径不进它的上下文") else t("None: every path can be read", "未设置：所有路径都会读取"),
                        style = IosType.Footnote, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (m.online) Chevron()
            }
            // 归档该项目全部已完成 (工单 #292 条目 5): what finished of its sessions, as 归档全部已完成 takes it (model/Bulk.kt);
            // nothing at work, asking or failed. Said with an undo, as that one is.
            val world by model.world.collectAsState()
            val done = io.aide.android.model.finishedOf(world.sessions.values, m.machineId, p.projectId, world.unfinishedIds)
            SectionHeader(t("Sessions", "会话"))
            Row(
                Modifier.fillMaxWidth().aideCard().dimPress(enabled = done.isNotEmpty()) { model.archiveAllDone(done); onDismiss() }.heightIn(min = 48.dp).padding(horizontal = 16.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    t("Archive All Finished in This Project (${done.size})", "归档该项目全部已完成（${done.size}）"),
                    style = IosType.Body, color = if (done.isEmpty()) aide.disabled else MaterialTheme.colorScheme.primary,
                )
            }
        }
    }
    if (editingIgnore) ProjectIgnoreDialog(model, m.machineId, p) { editingIgnore = false }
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
    val pTitle = projectTitle(project)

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
        title = t("Ignore rules · $pTitle", "忽略规则 · $pTitle"),
        message = path.ifEmpty { t("Patterns excluded from Antigravity context indexing in this project.", "排除在 Antigravity 上下文索引之外的路径规则（一行一条，留空保存则移除文件）。") },
        actions = listOf(
            AlertAction(t("Cancel", "取消"), AlertRole.Cancel, enabled = !saving, onClick = onDismiss),
            AlertAction(if (saving) t("Saving…", "保存中…") else t("Save", "保存"), AlertRole.Preferred, enabled = !loading && !saving) {
                saving = true
                scope.launch {
                    val saved = model.setProjectIgnore(machineId, project.projectId, content)
                    saving = false
                    if (saved != null) {
                        model.say(t("Saved the ignore rules", "已保存忽略规则"))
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

/**
 * What can be updated, at the top of the 机器 page (所有者 2026-12-16, 样式 A): a blue banner, "有 N 项可以更新", what they
 * are, and one button for all of them. Blue, not orange: orange is only for what waits on the owner. Each also says so on
 * its own row, and the 机器 tab carries their count.
 */
@Composable
internal fun UpdatesBanner(model: AppModel, ups: List<io.aide.android.model.PendingUpdate>) {
    if (ups.isEmpty()) return
    // The run is the app's (工单 #297 #8): this banner scrolled away, the tab left or the banner gone with the first
    // update done, it goes on; the banner only shows it. What didn't update, by name (工单 #288), and the one being
    // updated now with its place in the run.
    val run by model.updateRun.collectAsState()
    val busy = run.busy
    val failed = run.failed
    val doing = run.doing
    val many = ups.map { it.machine.machineId }.distinct().size > 1
    val what = ups.joinToString(" · ") { u -> u.title + (if (many) t(" (${u.machine.machineName})", "（${u.machine.machineName}）") else "") } +
        (if (!many) " · ${ups.first().machine.machineName}" else "")
    Row(
        Modifier.fillMaxWidth().padding(top = 8.dp).clip(RoundedCornerShape(Radius.Lg))
            .background(Brush.linearGradient(listOf(Color(0xFF2B88D8), Color(0xFF0063B1)))).padding(14.dp)
            .semantics(mergeDescendants = true) {},
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(36.dp).clip(RoundedCornerShape(Radius.Md)).background(Color.White.copy(alpha = 0.18f)), contentAlignment = Alignment.Center) {
            Icon(AideIcons.Refresh, null, Modifier.size(20.dp), tint = Color.White)
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(t("${ups.size} can be updated", "有 ${ups.size} 项可以更新"), color = Color.White, fontWeight = FontWeight.SemiBold, style = IosType.Label)
            Text(
                doing?.let { (i, n, name) -> t("Updating $i of $n: $name", "正在更新 $i/$n：$name") }
                    ?: if (failed.isNotEmpty()) t("Didn't update: ${failed.joinToString(", ")}. Open its agent to see why.", "没更新成功：${failed.joinToString("、")}。点进对应的 Agent 看原因。") else what,
                color = Color.White.copy(alpha = 0.88f), style = IosType.Caption, maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
        }
        Spacer(Modifier.width(10.dp))
        Box(
            Modifier.clip(RoundedCornerShape(Radius.Md)).background(if (busy) Color.White.copy(alpha = 0.6f) else Color.White)
                .clickable(enabled = !busy, role = Role.Button) {
                    model.updateAll(ups, ups.map { u -> u.title + (if (many) t(" (${u.machine.machineName})", "（${u.machine.machineName}）") else "") })
                }
                .padding(horizontal = 12.dp, vertical = 7.dp),
        ) {
            Text(
                when { busy -> t("Updating…", "更新中…"); ups.size == 1 -> t("Update", "更新"); else -> t("Update all", "全部更新") },
                color = Color(0xFF0063B1), style = IosType.Footnote, fontWeight = FontWeight.SemiBold,
            )
        }
    }
}

/** A blue "新版 X" on an agent's row (样式 A): white words on the accent, as the tab's count. */
@Composable
internal fun NewVersionPill(latest: String) = Text(
    t("New $latest", "新版 $latest"), color = Color.White, style = IosType.Micro, fontWeight = FontWeight.SemiBold, maxLines = 1,
    modifier = Modifier.clip(CircleShape).background(aide.accent).padding(horizontal = 8.dp, vertical = 3.dp),
)
