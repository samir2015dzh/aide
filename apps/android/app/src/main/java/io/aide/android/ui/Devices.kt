package io.aide.android.ui

import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.remember
import kotlinx.coroutines.launch
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.derivedStateOf
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.aide.android.model.AppModel
import io.aide.android.model.AsideClient
import io.aide.android.model.agoText
import io.aide.android.model.botCounts
import io.aide.android.model.instantOrNull
import io.aide.android.model.machineAgents
import io.aide.android.model.manyMachines
import java.time.Instant

// The devices (工单 #63): what left the Bot tab — the counts at the top, and each machine as a device: online, version,
// what runs, each coding agent's connection in full (versions, parts, sign-in, the bridge plugin, pause, checked when),
// checking again and the hidden ones, and Aide's own client connected there (工单 #64: a connection, no bot).

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun DevicesTab(model: AppModel, openSettings: (String) -> Unit = {}, openSession: (String) -> Unit) {
    val world by model.world.collectAsState()
    val personas by model.personas.collectAsState()
    LaunchedEffect(Unit) { model.loadPersonas() }
    val now = Instant.now()
    val r = rememberRoster(world, personas)
    val counts = botCounts(r.all)
    val list = rememberLazyListState()
    var pickedMachine by rememberSaveable { mutableStateOf<String?>(null) }
    val shownMachines = pickedMachine?.let { id -> r.machines.filter { it.machine.machineId == id } }?.ifEmpty { r.machines } ?: r.machines
    Column(Modifier.fillMaxSize()) {
        // The counts are the tiles below, said once (工单 #193): no summary under the title repeats them.
        PageTitle(t("Machines", "机器"), collapsed = list.collapsed())
        SyncLine(model)
        if (manyMachines(r.machines.size)) {
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                // Every capsule counts the same thing, the coding agents (工单 #286 同批): "全部" all of them, a machine its own.
                FilterCapsule(t("All", "全部"), r.machines.sumOf { g -> g.bots.count { it.coding } }, pickedMachine == null) { pickedMachine = null }
                r.machines.forEach { g ->
                    val m = g.machine
                    FilterCapsule(m.machineName.ifEmpty { m.machineId.take(12) }, g.bots.count { it.coding }, pickedMachine == m.machineId) { pickedMachine = m.machineId }
                }
            }
        }
        // Pulled down: read again now, as on Home (工单 #288).
        var refreshing by remember { mutableStateOf(false) }
        val pull = rememberPullToRefreshState()
        val scope = rememberCoroutineScope()
        PullToRefreshBox(isRefreshing = refreshing, onRefresh = { scope.launch { refreshing = true; model.refresh(); refreshing = false } }, modifier = Modifier.fillMaxSize(), state = pull, indicator = {
            val shown by remember { derivedStateOf { refreshing || pull.distanceFraction > 0f } }
            if (shown) ActivityIndicator(Modifier.align(Alignment.TopCenter).graphicsLayer { translationY = pull.distanceFraction.coerceAtMost(1f) * 56.dp.toPx() - 8.dp.toPx(); alpha = if (refreshing) 1f else pull.distanceFraction.coerceAtMost(1f) }, size = 24.dp)
        }) {
        CompositionLocalProvider(LocalScrolling provides list.isScrollInProgress) {
            LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 24.dp)) {
                // Always there, so that what comes in over the rest is seen while the list is at its top.
                item(key = "top") { Spacer(Modifier.height(1.dp)) }
                // What can be updated, above all (所有者 2026-12-16, 样式 A).
                val ups = io.aide.android.model.pendingUpdates(world.machines)
                if (ups.isNotEmpty()) item(key = "updates") { Box(Modifier.itemMotion(this)) { UpdatesBanner(model, ups) } }
                // The counts (工单 #56), of the same state as each bot: ready over all, the unknown apart; a count of none
                // is not said (所有者 2026-12-30).
                val running = r.all.sumOf { it.running }
                val tiles = listOf(counts.ready, counts.unknown, running).count { it > 0 }
                if (tiles > 0) item(key = "counts") {
                    // Another tile, or one less: the row changes as a whole.
                    Swap(Triple(counts, running, tiles), Modifier.itemMotion(this), key = { (c, n) -> Triple(c.ready > 0, c.unknown > 0, n > 0) }) { (counts, running, tiles) -> Row(Modifier.fillMaxWidth().padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (counts.ready > 0) StatTile(t("Ready", "可以用"), "${counts.ready}", Modifier.weight(1f).riseIn("tile-ready", 0), of = "${counts.total}", tone = Tone.Good, icon = AideIcons.CheckCircle, alone = tiles == 1)
                        if (counts.unknown > 0) StatTile(t("Unknown", "未知"), "${counts.unknown}", Modifier.weight(1f).riseIn("tile-unknown", 1), icon = AideIcons.Question, alone = tiles == 1)
                        if (running > 0) StatTile(t("Running", "进行中"), "$running", Modifier.weight(1f).riseIn("tile-running", 2), tone = Tone.Live, icon = AideIcons.Bolt, live = true, alone = tiles == 1)
                    } }
                }
                if (world.machines.isEmpty() && world.watched) item(key = "none") {
                    Text(t("No machine yet: open Aide on a computer and log in with this account.", "还没有机器：在电脑上打开 Aide，用这个账号登录。"), color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(vertical = 12.dp))
                }
                shownMachines.forEach { g ->
                    val m = g.machine
                    val codingBots = g.bots.filter { it.coding }
                    val clients = r.aside.filter { it.machineId == m.machineId }
                    val projects = world.projects.filter { it.machineId == m.machineId }
                    val totalRows = 1 + codingBots.size + clients.size + (if (projects.isNotEmpty()) 1 else 0) + 1
                    var idx = 0
                    val headIdx = idx++
                    item(key = "h-${m.machineId}", contentType = "machine-head") {
                        Box(Modifier.itemMotion(this).padding(top = 12.dp)) { MachineHead(m, world.devices, Modifier.groupRow(headIdx, totalRows)) }
                    }
                    val agents = machineAgents(m, now)
                    codingBots.forEach { b ->
                        val rowIdx = idx++
                        item(key = "ag-${m.machineId}-${b.key}", contentType = "machine-agent") {
                            val a = agents.firstOrNull { it.agent == b.agent }?.status
                            // Which coding agents the machine has, a row each (所有者 2026-12-16): its name without the
                            // machine, its version, its state; the rest (its parts, sign-in, updating it) on its page.
                            Row(
                                Modifier.itemMotion(this).groupRow(rowIdx, totalRows).rowPress { openSettings(b.key) }.padding(horizontal = 16.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                BotAvatar(b, 30, still = true)
                                HSpace(10)
                                Column(Modifier.weight(1f)) {
                                    Text(b.shortName, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    val out = a?.update?.takeIf { it.state == "AGENT_UPDATE_STATE_AVAILABLE" }?.latest
                                    val version = a?.version?.takeIf { it.isNotEmpty() }?.let { "v$it" }
                                    // Ready and a newer version out: the pill says that (样式 A), its state goes without saying.
                                    val pill = out != null && b.state.usable == io.aide.android.model.Usable.YES
                                    if (version != null || out != null) Row {
                                        version?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = aide.faint, maxLines = 1) }
                                        if (!pill) out?.let { Text((if (version != null) " · " else "") + t("$it is out", "有新版 $it"), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary, maxLines = 1) }
                                    }
                                }
                                val latest = a?.update?.takeIf { it.state == "AGENT_UPDATE_STATE_AVAILABLE" }?.latest
                                if (latest != null && b.state.usable == io.aide.android.model.Usable.YES) NewVersionPill(latest) else BotPill(b)
                                HSpace(6)
                                Chevron()
                            }
                        }
                    }
                    clients.forEach { c ->
                        val rowIdx = idx++
                        item(key = "cl-${m.machineId}-${c.client.clientId}", contentType = "machine-client") {
                            Box(Modifier.itemMotion(this).groupRow(rowIdx, totalRows).padding(horizontal = 12.dp, vertical = 6.dp)) { AideClientRow(c, now) }
                        }
                    }
                    if (projects.isNotEmpty()) {
                        val rowIdx = idx++
                        item(key = "pr-${m.machineId}", contentType = "machine-projects") {
                            Box(Modifier.itemMotion(this).groupRow(rowIdx, totalRows).padding(horizontal = 12.dp, vertical = 8.dp)) {
                                MachineProjects(model, m, projects)
                            }
                        }
                    }
                    val footIdx = idx
                    item(key = "f-${m.machineId}", contentType = "machine-foot") {
                        Box(Modifier.itemMotion(this).groupRow(footIdx, totalRows)) { MachineFoot(model, m, empty = g.bots.isEmpty()) }
                    }
                }
                val elsewhere = r.aside.filter { a -> a.machineId.isEmpty() || world.machines.none { it.machineId == a.machineId } }
                if (elsewhere.isNotEmpty()) {
                    item(key = "clients-h") { Box(Modifier.itemMotion(this).padding(top = 12.dp)) { SectionHeader(t("Aide clients", "Aide 客户端连接"), count = elsewhere.size) } }
                    elsewhere.forEachIndexed { i, a -> item(key = "c-${a.client.clientId}") { Box(Modifier.itemMotion(this).groupRow(i, elsewhere.size).padding(horizontal = 16.dp, vertical = 8.dp)) { AideClientRow(a, now) } } }
                }
            }
        }
        }
    }
}

/** Aide's own client logged in on a machine (client@…): a connection of the account on that device, not an agent (工单 #64). */
@Composable
private fun AideClientRow(a: AsideClient, now: Instant) {
    val c = a.client
    Column(Modifier.fillMaxWidth().aideInset().padding(12.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(t("Aide client", "Aide 客户端"), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
            if (c.online) StatusPill(t("Connected now", "现在连着账号"), Tone.Good)
            else StatusPill(instantOrNull(c.lastSeen)?.let { t("Last ${agoText(it, now)}", "上次 ${agoText(it, now)}") } ?: t("Not yet", "还没连上过"), Tone.Quiet)
        }
        Text(t("Aide’s command line here, logged in as “${c.label}”: a connection of this device, not an agent.", "这台机器上的 Aide 命令行以「${c.label}」登录你的账号：它是这台设备的连接，不是 Agent。"), style = MaterialTheme.typography.labelSmall, color = aide.faint)
    }
}
