package io.aide.android.model

import io.aide.android.api.Machine
import io.aide.android.ui.t

// What can be updated now, every machine's (所有者 2026-12-16: "Claude Code 有更新、DSH 插件有更新都没有提醒", 样式 A):
// a coding agent's command line with a newer version out, DSH's Aide plugin out of date, Aide itself on a machine with a
// newer release found. Only what can be done from here now: a machine that is off, or can't be reached, waits.

enum class UpdateKind { AGENT, DSH_PLUGIN, AIDE }

data class PendingUpdate(val machine: Machine, val kind: UpdateKind, val agent: String, val from: String, val to: String) {
    val key: String get() = "${machine.machineId}/$kind/$agent"

    /** Its name, as its row says it. */
    val title: String get() = when (kind) {
        UpdateKind.AGENT -> agentTitle(agent)
        UpdateKind.DSH_PLUGIN -> t("DSH plugin", "DSH 插件")
        UpdateKind.AIDE -> "Aide"
    }
}

fun pendingUpdates(machines: List<Machine>): List<PendingUpdate> = machines.filter { it.online && it.unreachable.isEmpty() }.flatMap { m ->
    val agents = m.status?.agents.orEmpty().filter { !it.hidden }
    val cli = agents.mapNotNull { a ->
        a.update?.takeIf { a.available && it.state == "AGENT_UPDATE_STATE_AVAILABLE" && it.latest.isNotEmpty() }?.let { PendingUpdate(m, UpdateKind.AGENT, a.name, a.version, it.latest) }
    }
    val plugin = agents.firstOrNull { it.name == "deepseek" && it.available }?.dshBridge?.takeIf { bridgeView(it) == BridgeView.OUTDATED }?.let {
        PendingUpdate(m, UpdateKind.DSH_PLUGIN, "deepseek", it.version, it.latestVersion)
    }
    val aide = m.status?.selfUpdate?.takeIf { it.unsupported.isEmpty() && it.available.isNotEmpty() && it.waiting.isEmpty() }?.let {
        PendingUpdate(m, UpdateKind.AIDE, "", m.status.version.ifEmpty { m.version }, it.available)
    }
    cli + listOfNotNull(plugin, aide)
}

/**
 * "Update all" as it goes (工单 #297 #8): run by the app, not by the banner, so it goes on with the banner scrolled away or
 * the page left. busy until it ends (its agents looked at again too); doing: the one being updated, its place in the run
 * and its name; failed: what didn't update, by name, once it ended.
 */
data class UpdateRun(val busy: Boolean = false, val doing: Triple<Int, Int, String>? = null, val failed: List<String> = emptyList())

/** An update asked from one row (工单 #297 #8), kept by the app as its run: under way, and what its machine last answered. */
data class Asked<T>(val busy: Boolean = false, val answer: T? = null)
