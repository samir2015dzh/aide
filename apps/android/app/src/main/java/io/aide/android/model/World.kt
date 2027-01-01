package io.aide.android.model

import io.aide.android.api.Client
import io.aide.android.api.Device
import io.aide.android.api.GetStatusResponse
import io.aide.android.api.Machine
import io.aide.android.api.Project
import io.aide.android.api.Session
import io.aide.android.api.SessionCursor
import io.aide.android.api.SessionStatus
import io.aide.android.api.WatchResponse
import io.aide.android.push.LiveNotices
import io.aide.android.ui.t
import java.time.Instant

/**
 * What this phone knows of the owner's world, as the core's Watch gives it
 * (docs/state-sync.md): the first message carries everything, then each
 * change. Sessions are merged, a later state winning, so older pages
 * already loaded stay.
 */
data class World(
    val status: GetStatusResponse = GetStatusResponse(),
    val machines: List<Machine> = emptyList(),
    val clients: List<Client> = emptyList(),
    val devices: List<Device> = emptyList(),
    val projects: List<Project> = emptyList(),
    val sessions: Map<String, Session> = emptyMap(),
    val next: SessionCursor? = null,
    /** The first message came. */
    val watched: Boolean = false,
    /** Moves when the counts of work change (工单 #142): the usage card asks again. */
    val workVersion: Long = 0,
) {
    fun apply(r: WatchResponse): World {
        val sameContext = !r.reset || sameWorldContext(status, watched, r.status)
        val base = if (r.reset) {
            World(
                status = if (sameContext) status else (r.status ?: GetStatusResponse()),
                sessions = if (sameContext) keepOnReset(sessions, r) else emptyMap(),
                watched = true,
                next = r.next,
                workVersion = if (sameContext) workVersion else 0L,
            )
        } else {
            this
        }
        val removedMachines = if (r.reset) emptySet() else r.removedMachineIds.toSet()
        val baseSessions = if (removedMachines.isEmpty()) base.sessions else base.sessions.filterValues { it.machineId !in removedMachines }
        return base.copy(
            status = r.status ?: base.status,
            machines = upsert(base.machines, r.machines, r.removedMachineIds) { it.machineId }.sortedBy { it.machineName.lowercase() },
            clients = upsert(base.clients, r.clients, r.removedGrantIds) { it.grantId }.sortedBy { it.label.lowercase() },
            devices = upsert(base.devices, r.devices, r.removedDeviceKeyIds) { it.keyId },
            projects = upsert(base.projects, r.projects, r.removedProjects.map { "${it.machineId}/${it.projectId}" }) { "${it.machineId}/${it.projectId}" },
            sessions = mergeSessions(baseSessions, r.sessions, r.deletedSessionIds),
            workVersion = if (r.workVersion != 0L) r.workVersion else base.workVersion,
        )
    }

    /** The rooms of several bots on the owner's machines (G2-b/c), deduplicating replicated shadow rooms: newest first. */
    val rooms: List<io.aide.android.api.Room> get() {
        val online = machines.filter { it.online || it.local }.mapTo(HashSet()) { it.machineId }
        return oneShadowEach(machines.flatMap { it.status?.rooms.orEmpty() }.filter { !it.direct }, online)
            .sortedByDescending { instant(it.updatedAt) }
    }

    fun machineName(id: String): String = machines.firstOrNull { it.machineId == id }?.machineName ?: id.take(12)

    /** A project as the owner knows it (工单 #50): the name they gave it, else its id. */
    fun projectTitle(machineId: String, projectId: String): String =
        projects.firstOrNull { it.machineId == machineId && it.projectId == projectId }?.name?.trim()?.ifEmpty { null } ?: projectId

    /** Who sent a session's work, as the person knows them: "You", or the agent's grant name. */
    fun senderName(s: Session): String {
        val who = when {
            s.createdBy == "owner" -> t("You", "你")
            else -> clients.firstOrNull { it.clientId == s.createdBy }?.label
                ?: t("Disconnected agent", "已断开的 Agent")
        }
        return if (s.createdAs.isNotEmpty() && s.createdAs != who) "$who · ${s.createdAs}" else who
    }

    /**
     * A session as screens show it: while its machine can't be read (offline, or not answering) its state is not
     * known, as it may have finished or asked something meanwhile, so it is neither at work nor waiting for the
     * person, and reads "state unknown" with when it last changed, until the machine is back (as packages/core
     * withKnownState).
     */
    fun shown(s: Session): Session =
        if (s.status == SessionStatus.ARCHIVED || stateKnown(s)) s
        else s.copy(status = SessionStatus.UNKNOWN, progress = s.progress?.copy(pendingQuestion = null))

    /** The limits sessions' states are worked out with. */
    val stateLimits: StateLimits get() = StateLimits.of(status)

    /**
     * Whether a session's state is known now: not while its machine can't be read, nor once it has not been heard
     * from for the lost limit (this phone lost the relay), as packages/core stateKnown.
     */
    fun stateKnown(s: Session, now: Instant = Instant.now()): Boolean {
        val m = machines.firstOrNull { it.machineId == s.machineId } ?: return true // not listed yet
        if (m.unreachable.isNotEmpty()) return false
        val link = sessionStateOf(s, Liveness.of(m), stateLimits, now).link
        return link != SessionLink.LOST && link != SessionLink.CHECKING
    }

    /** What a session is doing and how fresh that is, from what is last known of it (docs/session-states.md). */
    fun view(s: Session, now: Instant = Instant.now()): StateView =
        sessionStateOf(sessions[s.sessionId] ?: s, Liveness.of(machines.firstOrNull { it.machineId == s.machineId }), stateLimits, now)

    // Worked out once for this world (a new one comes with each change), not again by each reader (工单 #288).
    val buckets: Buckets by lazy { Buckets.of(sessions.values.map { shown(it) }) }

    /** 未完成 (工单 #306), from the sessions as last known: one whose machine went offline stays. */
    val interruptions: List<Interruption> by lazy { interruptions(sessions.values) }
    val unfinishedIds: Set<String> by lazy { interruptions.mapTo(HashSet()) { it.session.sessionId } }

    /** What 需要你处理 lists and counts of the sessions (所有者 2026-12-22): one that failed is 未完成's, said and counted there, but for one put off and due. */
    val asking: List<Session> by lazy { buckets.needsYou.filter { isDue(it) || !LiveNotices.failed(it) } }

    /** 稍后再看: the sessions put off, from what is last known of them too. */
    val putOff: List<Session> by lazy { putOffSessions(sessions.values) }

    /** Machines whose DSH plugin does not come up (工单 #307): 需要你处理 lists and counts them beside its sessions. */
    val silentBridges: List<Machine> by lazy { bridgesSilent(machines) }

    /** One bot's tasks (工单 #97, #102): the buckets every task is put in, of its sessions alone (botSessions, as its face reads them), so both say a task the same. */
    fun bucketsOf(b: Bot): Buckets = Buckets.of(botSessions(b, sessions.values).map { shown(it) })
}

/** Deduplicates read-only shadow rooms replicated across multiple machines by roomId, keeping newest updatedAt (online preferred on ties) and max unread. */
fun oneShadowEach(rooms: List<io.aide.android.api.Room>, onlineIds: Set<String> = emptySet()): List<io.aide.android.api.Room> {
    val out = ArrayList<io.aide.android.api.Room>(rooms.size)
    val shadowIdx = HashMap<String, Int>()
    for (r in rooms) {
        if (!r.shadow) {
            out += r
            continue
        }
        val idx = shadowIdx[r.roomId]
        if (idx == null) {
            shadowIdx[r.roomId] = out.size
            out += r
            continue
        }
        val prev = out[idx]
        val prevAt = instant(prev.updatedAt)
        val curAt = instant(r.updatedAt)
        val preferCur = curAt.isAfter(prevAt) || (curAt == prevAt && r.hostMachineId in onlineIds && prev.hostMachineId !in onlineIds)
        val chosen = if (preferCur) r else prev
        val unread = maxOf(prev.unread, r.unread)
        out[idx] = if (chosen.unread == unread) chosen else chosen.copy(unread = unread)
    }
    return out
}

private fun sameWorldContext(prev: GetStatusResponse, prevWatched: Boolean, cur: GetStatusResponse?): Boolean {
    if (cur == null) return true
    if (!cur.initialized || cur.signedOut || cur.removed) return false
    if (prevWatched && prev.ownerId != cur.ownerId) return false
    return true
}

private fun olderThanCursor(s: Session, c: SessionCursor): Boolean {
    val st = instant(s.updatedAt)
    val ct = instant(c.updatedAt)
    return st.isBefore(ct) || (st == ct && s.sessionId < c.sessionId)
}

private fun keepOnReset(held: Map<String, Session>, r: WatchResponse): Map<String, Session> {
    if (held.isEmpty()) return held
    val present = r.machines.map { it.machineId }.toSet()
    val authoritative = r.machines.isNotEmpty() || r.status?.relayConnected == true
    val listed = r.sessions.map { it.sessionId }.toSet()
    val reachable = r.machines.filter { it.unreachable.isEmpty() && !it.syncing }.map { it.machineId }.toSet()
    return held.filterValues { s ->
        if (authoritative && s.machineId.isNotEmpty() && s.machineId !in present && s.sessionId !in listed) return@filterValues false
        if (reachable.isEmpty()) return@filterValues true
        s.sessionId in listed || s.machineId !in reachable || (r.next != null && olderThanCursor(s, r.next))
    }
}

fun <T> upsert(list: List<T>, changed: List<T>, removed: List<String>, key: (T) -> String): List<T> {
    if (changed.isEmpty() && removed.isEmpty()) return list
    val gone = removed.toSet() + changed.map(key).toSet()
    return list.filter { key(it) !in gone } + changed.filter { key(it) !in removed.toSet() }
}

/**
 * Sessions merged by id, the later updated_at winning, less those deleted. What the owner has seen of the same finished
 * turns is kept whichever state wins, the more seen (工单 #285, packages/core mergeSessions): seeing moves no session's
 * time, so a state that says it was seen can be an earlier one than the one held (its machine restarted, or is an
 * older one), and its result stayed new here however often it was opened.
 */
fun mergeSessions(held: Map<String, Session>, changed: List<Session>, deleted: List<String> = emptyList()): Map<String, Session> {
    if (changed.isEmpty() && deleted.isEmpty()) return held
    val out = held.toMutableMap()
    for (s in changed) {
        val old = out[s.sessionId]
        out[s.sessionId] = when {
            old == null -> s
            instant(s.updatedAt) >= instant(old.updatedAt) -> withSeen(s, old)
            else -> withSeen(old, s)
        }
    }
    deleted.forEach(out::remove)
    return out
}

/** a, with what b says the owner has seen of the same finished turns when that is more (a itself otherwise). */
fun withSeen(a: Session, b: Session): Session {
    val seen = a.seen ?: return a
    val other = b.seen ?: return a
    if ((a.progress?.turnCount ?: 0) != (b.progress?.turnCount ?: 0) || other.turns <= seen.turns) return a
    return a.copy(seen = seen.copy(turns = other.turns))
}

fun instant(ts: String): Instant = if (ts.isEmpty()) Instant.EPOCH else runCatching { Instant.parse(ts) }.getOrDefault(Instant.EPOCH)

/**
 * The sessions as the menu lists them (newest first): those that need the person, those with a result not opened yet
 * (until it is opened, even while its machine is lost), those at work, the rest.
 */
data class Buckets(val needsYou: List<Session>, val unseen: List<Session>, val inProgress: List<Session>, val recent: List<Session>) {
    companion object {
        fun of(all: Collection<Session>): Buckets {
            val sorted = all.filter { it.status != SessionStatus.ARCHIVED }.sortedByDescending { instant(it.updatedAt) }
            val needs = sorted.filter { needsYou(it) }
            val news = sorted.filter { it !in needs && doneUnseen(it) }
            val working = sorted.filter { it !in needs && it !in news && it.status in setOf(SessionStatus.RUNNING, SessionStatus.PREPARING, SessionStatus.QUEUED) }
            val rest = sorted.filter { it !in needs && it !in news && it !in working }
            return Buckets(needs, news, working, rest)
        }
    }
}

/**
 * Waiting for an answer, stopped by a failure the owner has not put away (工单 #306), or put off until a time that has
 * come, as the desktop's needsAttention; not while it is put off.
 */
fun needsYou(s: Session): Boolean = !isPutOff(s) &&
    (isDue(s) || s.status == SessionStatus.WAITING_INPUT || s.progress?.pendingQuestion != null || (LiveNotices.failed(s) && !s.interruptionDismissed))

/** Finished well, its result not opened yet, nor put off; one whose state is not known now stays with it. */
fun doneUnseen(s: Session): Boolean = !isPutOff(s) && s.status in setOf(SessionStatus.IDLE, SessionStatus.UNKNOWN) && s.progress?.lastFailure == null && unseen(s)

/** A session's title in lists: its own, else the first line of its last message, else its id. */
/** Whether a session can be archived now, as the desktop's (packages/core isArchivable): idle or crashed, no turn running. */
fun isArchivable(s: Session): Boolean = s.status == SessionStatus.IDLE || s.status == SessionStatus.CRASHED

fun displayTitle(s: Session): String = s.title.ifBlank { s.progress?.lastMessageExcerpt?.lineSequence()?.firstOrNull()?.take(60).orEmpty() }.ifBlank { s.sessionId.take(12) }

fun isLive(s: Session): Boolean = s.status in setOf(SessionStatus.RUNNING, SessionStatus.PREPARING, SessionStatus.QUEUED)

/** The coding agents' names as people know them. */
fun agentTitle(id: String): String = when (id) {
    "claude" -> "Claude Code"
    "codex" -> "Codex"
    "gemini" -> "Gemini CLI"
    // DSH is the tool; DeepSeek is the account in it (工单 #53), said on its own line, never as the agent's name.
    "deepseek" -> "DSH"
    "antigravity" -> "Antigravity"
    "codebuddy" -> "CodeBuddy"
    "cursor" -> "Cursor CLI"
    "copilot" -> "Copilot"
    "opencode" -> "OpenCode"
    "qwen" -> "Qwen Code"
    "kimi" -> "Kimi Code"
    "kiro" -> "Kiro CLI"
    "qoder" -> "Qoder"
    "qodercn" -> "Qoder CN"
    "pi" -> "Pi"
    "omp" -> "oh-my-pi"
    "zcode" -> "ZCode"
    "mcode" -> "MiniMax Code"
    "goose" -> "Goose"
    "auggie" -> "Auggie"
    else -> id.replaceFirstChar { it.uppercase() }
}
