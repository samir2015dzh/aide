package io.aide.android.model

import io.aide.android.api.AttachmentInfo
import io.aide.android.api.BackgroundStopped
import io.aide.android.api.CacheWarmupEvent
import io.aide.android.api.DiffStat
import io.aide.android.api.Question
import io.aide.android.api.SessionEvent
import io.aide.android.api.SessionRescued
import io.aide.android.api.WorkspaceRequest
import io.aide.android.ui.t
import java.time.Duration
import java.time.Instant

/** One thing a conversation shows, in order. */
sealed interface Item {
    val key: String

    /** from: who wrote it ("owner", an agent's client id, or "" when not known); fromName: an agent's name. */
    /** files: what went with it (工单 #143); text the words alone, without the list of them the machine adds for the agent. */
    data class User(override val key: String, val text: String, val from: String = "", val fromName: String = "", val files: List<AttachmentInfo> = emptyList(), val turn: Int = 0, val route: String = "") : Item
    /** turnId: its turn's; kept: the pictures the turn kept of what its replies showed, by path (工单 #158), once the turn ends. */
    data class Agent(override val key: String, val text: String, val turnId: String = "", val kept: Map<String, AttachmentInfo> = emptyMap()) : Item
    /** The reply the agent is writing now; gone once a stored event follows. */
    data class Draft(override val key: String, val text: String) : Item
    /** A run of tool calls, one line until opened. */
    data class Tools(override val key: String, val calls: List<Tool>) : Item
    data class Asked(override val key: String, val question: Question, val resolution: String?) : Item
    /** files: what came with a message to the session (工单 #240). */
    data class Message(override val key: String, val from: String, val text: String, val sent: Boolean, val files: List<AttachmentInfo> = emptyList()) : Item
    /** A managed workspace's request after one change: shown only, answered by the coordinator through Aide's messages. */
    data class Workspace(override val key: String, val request: WorkspaceRequest) : Item
    /**
     * text: the agent's raw message, shown only under Details; kind and provider: what the machine made of it (工单 #105).
     * auth: it failed not signed in (工单 #108), which signing in from Aide fixes for Claude Code.
     */
    data class Error(override val key: String, val text: String, val kind: String = "", val provider: String = "", val resetsAt: String = "", val resetSource: String = "") : Item {
        val auth get() = kind == "FAILURE_KIND_AUTH"
    }
    /** resetsAt, resetSource: when it can be tried again, and where that comes from (Failure's, 工单 #293). */
    data class TurnEnd(override val key: String, val failed: Boolean, val text: String, val kind: String = "", val provider: String = "", val resetsAt: String = "", val resetSource: String = "") : Item {
        val auth get() = kind == "FAILURE_KIND_AUTH"
    }
    /**
     * What a turn that went well came to (#325), under its reply: how long it went, in ms (null when its start is not
     * among the events), and the files it changed. Only for one that changed files or went on for a minute or more.
     */
    data class TurnSum(override val key: String, val turn: Int, val took: Long?, val files: Int, val insertions: Int, val deletions: Int) : Item
    /** The session was rolled back to the end of turn: turns turn+1 to lastTurn, above, were discarded. */
    data class Rollback(override val key: String, val turn: Int, val lastTurn: Int) : Item
    /** Rescued from an interrupted or corrupted session (工单 #211). */
    data class Rescued(override val key: String, val info: SessionRescued) : Item
    /** Antigravity prompt-cache warmup ping (工单 #214). */
    data class Warmup(override val key: String, val info: CacheWarmupEvent) : Item
    /** A turn the session began by itself as work its agent left in the background ended (工单 #276); by: what ended. */
    data class Woken(override val key: String, val turn: Int, val by: String) : Item
    /** That work stopped with its agent's process instead, and won't wake the session (工单 #276). */
    data class Stopped(override val key: String, val info: BackgroundStopped) : Item
    /** One of the owner's agents stopped or archived the session for the owner (工单 #284): who, and when (ts). */
    data class Controlled(override val key: String, val archived: Boolean, val name: String, val ts: String) : Item
    /** Its agent compacted its context here, the conversation so far now a summary of it (工单 #292): when (ts). */
    data class Compacted(override val key: String, val ts: String) : Item
    /** Where DSH runs the session from here on: a DSH of Aide's own while DSH Desktop can't; there again. */
    data class DshRuns(override val key: String, val inDesktop: Boolean) : Item
}

/** What a session's conversation says of where DSH runs it, as the desktop's (chat.dshByItself, dshInDesktop). */
fun dshRunsNote(inDesktop: Boolean): String =
    if (inDesktop) t("DSH Desktop is open again and runs this session.", "DSH Desktop 已经打开，这个会话已切回去跑。")
    else t("DSH Desktop can't be used right now, so a separate DSH started by Aide (ACP) runs this session. It moves back once DSH Desktop is open.", "DSH Desktop 现在用不了，这个会话先由 Aide 另外启动的 DSH（ACP）来跑。打开 DSH Desktop 后会自动切回去。")

/** What a compaction of the agent's context says in the conversation, as the desktop's (session.json chat.compacted). */
fun compactedNote(): String = t(
    "Context compacted: the agent summarized the conversation above and goes on from the summary",
    "上下文已压缩：前面的对话已由 Agent 概括成摘要，之后按摘要接着做",
)

data class Tool(val callId: String, val name: String, val summary: String, val result: String? = null, val isError: Boolean = false, val title: String = "", val reason: String = "", val decision: String = "", val kind: String = "",
    /** Its turn was cut short before it answered, so nobody can say whether it took effect (工单 #323). */
    val unknown: Boolean = false) {
    /**
     * The line it shows by: the machine's title, else its summary when that reads as one (Aide's own
     * sessions), never raw arguments spread across the row (a machine from before titles): "" then,
     * the name alone shows and the arguments fold under it.
     */
    val line: String get() = title.ifEmpty { if (summary.trimStart().startsWith("{")) "" else summary.lineSequence().firstOrNull().orEmpty() }
}

/**
 * A session's events folded into what its page shows (as the iPhone's
 * AideSessions Transcript): consecutive tool calls in one group, each
 * with its result; questions with how they were resolved; the draft being
 * written last, until a stored event ends it. turn: the turn the first event is in, when the events before it are
 * not here (工单 #308); 0 from the session's start.
 */
class Transcript(turn: Int = 0) {
    private val items = mutableListOf<Item>()
    // The stored items as one list, made again only when a stored event changed them: a draft growing keeps the same
    // instance, so what is worked out from the stored items (a turn's words, the stage checklist) is not redone for
    // every piece of the draft (工单 #288).
    private var snapshot: List<Item>? = null
    /** The reply being written; a transcript made again from the stored events takes it over. */
    internal var draft: String? = null
    private var currentTurn: Int = turn
    /** The turn going on: its id, and when it started. */
    private var started: Pair<String, Instant>? = null
    var lastSeq: Long = 0
        private set

    fun add(e: SessionEvent) {
        if (e.agentDraft != null) {
            draft = if (e.agentDraft.whole || draft == null) e.agentDraft.text else draft + e.agentDraft.text
            return
        }
        if (e.seq != 0L && e.seq <= lastSeq) return // seen already (a stream again after a reconnect)
        if (e.seq != 0L) lastSeq = e.seq
        draft = null
        snapshot = null
        val key = "e${e.seq}"
        when {
            e.turnStarted != null -> {
                started = instantOrNull(e.ts)?.let { e.turnId to it }
                currentTurn = if (e.turnStarted.turn > 0) e.turnStarted.turn else currentTurn + 1
                val lastIdx = items.indexOfLast { it is Item.User }
                if (lastIdx >= 0) {
                    val u = items[lastIdx] as Item.User
                    if (u.turn == 0 && items.subList(lastIdx + 1, items.size).none { it is Item.Agent || it is Item.TurnEnd }) {
                        items[lastIdx] = u.copy(turn = currentTurn)
                    }
                }
                if (e.turnStarted.woken) items += Item.Woken(key, currentTurn, e.turnStarted.wokenBy)
            }
            e.userMessage != null -> items += Item.User(key, userWords(e.userMessage.text, e.userMessage.attachments.size), e.userMessage.from, e.userMessage.fromName, e.userMessage.attachments, turn = currentTurn, route = e.userMessage.route)
            e.agentMessage != null -> if (e.agentMessage.text.isNotBlank()) items += Item.Agent(key, e.agentMessage.text, e.turnId)
            e.toolCall != null -> {
                val t = Tool(e.toolCall.callId, e.toolCall.name.ifEmpty { e.toolCall.kind }, e.toolCall.summary, title = e.toolCall.title, reason = e.toolCall.reason, decision = e.toolCall.decision, kind = e.toolCall.kind)
                val last = items.lastOrNull()
                if (last is Item.Tools) items[items.lastIndex] = last.copy(calls = last.calls + t) else items += Item.Tools(key, listOf(t))
            }
            e.toolResult != null -> {
                val i = items.indexOfLast { it is Item.Tools && it.calls.any { c -> c.callId == e.toolResult.callId } }
                if (i >= 0) {
                    val g = items[i] as Item.Tools
                    items[i] = g.copy(calls = g.calls.map { c ->
                        if (c.callId == e.toolResult.callId) c.copy(result = e.toolResult.summary, isError = e.toolResult.isError) else c
                    })
                }
            }
            e.questionAsked?.question != null -> items += Item.Asked(key, e.questionAsked.question, null)
            e.questionResolved != null -> {
                val i = items.indexOfLast { it is Item.Asked && it.question.questionId == e.questionResolved.questionId }
                if (i >= 0) items[i] = (items[i] as Item.Asked).copy(resolution = e.questionResolved.resolution.ifEmpty { "QUESTION_RESOLUTION_ANSWERED" })
            }
            e.messageReceived != null -> items += Item.Message(key, e.messageReceived.fromName.ifEmpty { e.messageReceived.from }, e.messageReceived.text, sent = false, files = e.messageReceived.attachments)
            e.messageSent != null -> items += Item.Message(key, e.messageSent.toName.ifEmpty { e.messageSent.to }, e.messageSent.text, sent = true)
            e.workspaceRequest != null -> items += Item.Workspace(key, e.workspaceRequest)
            e.rolledBack != null -> {
                if (e.rolledBack.turn >= 0) currentTurn = e.rolledBack.turn
                items += Item.Rollback(key, e.rolledBack.turn, e.rolledBack.lastTurn)
            }
            e.sessionRescued != null -> items += Item.Rescued(key, e.sessionRescued)
            e.cacheWarmup != null -> items += Item.Warmup(key, e.cacheWarmup)
            e.backgroundStopped != null -> items += Item.Stopped(key, e.backgroundStopped)
            // Status changes are the page's head's to show, but for a compaction of the agent's context: said where it happened.
            e.status?.reason == "compacted" -> items += Item.Compacted(key, e.ts)
            e.status?.reason == "dsh_by_itself" || e.status?.reason == "dsh_desktop" -> items += Item.DshRuns(key, e.status.reason == "dsh_desktop")
            e.agentControl != null && (e.agentControl.action == "interrupt" || e.agentControl.action == "archive") ->
                items += Item.Controlled(key, e.agentControl.action == "archive", e.agentControl.byName.ifEmpty { e.agentControl.by }, e.ts)
            e.error != null -> items += Item.Error(key, e.error.message.ifEmpty { e.error.failure?.message.orEmpty() }, e.error.failure?.kind.orEmpty(), e.error.failure?.provider.orEmpty(),
                e.error.failure?.resetsAt.orEmpty(), e.error.failure?.resetSource.orEmpty())
            e.turnCompleted != null -> {
                if (e.turnCompleted.turn > 0) currentTurn = e.turnCompleted.turn
                if (e.turnCompleted.shown.isNotEmpty()) {
                    val kept = e.turnCompleted.shown.associateBy { it.path }
                    items.replaceAll { if (it is Item.Agent && it.turnId == e.turnId) it.copy(kept = kept) else it }
                }
                if (e.turnCompleted.isError) cutShort()
                val f = e.turnCompleted.failure
                if (e.turnCompleted.isError || f != null) items += Item.TurnEnd(key, true, f?.message?.ifEmpty { null } ?: e.turnCompleted.result, f?.kind.orEmpty(), f?.provider.orEmpty(),
                    f?.resetsAt.orEmpty(), f?.resetSource.orEmpty())
                else {
                    // Only its own start tells how long it went: another turn's, this one's not read, would tell wrong.
                    val took = started?.takeIf { it.first == e.turnId }?.let { (_, from) -> instantOrNull(e.ts)?.let { Duration.between(from, it).toMillis() } }
                    val d = e.turnCompleted.diffStat ?: DiffStat()
                    if (d.filesChanged > 0 || (took ?: 0) >= 60_000) items += Item.TurnSum(key, currentTurn, took, d.filesChanged, d.insertions, d.deletions)
                }
                started = null
            }
        }
    }

    /** The turn ended before its last calls answered. */
    private fun cutShort() {
        val from = items.indexOfLast { it is Item.User || it is Item.Woken || it is Item.TurnEnd }
        for (i in from + 1..items.lastIndex) (items[i] as? Item.Tools)?.let { g ->
            items[i] = g.copy(calls = g.calls.map { if (it.result == null && it.decision != "deny") it.copy(unknown = true) else it })
        }
    }

    /** What to show now: the stored items, then the draft. */
    fun items(): List<Item> = stored().let { done -> draft?.takeIf { it.isNotBlank() }?.let { done + Item.Draft("draft", it) } ?: done }

    /** The stored items alone, the same instance until a stored event changes them. */
    fun stored(): List<Item> = snapshot ?: items.toList().also { snapshot = it }
}

/** How long a turn went, in words, as the desktop's (took.ts). */
fun tookText(ms: Long): String {
    val s = maxOf(1, Math.round(ms / 1000.0))
    return when {
        s < 60 -> t("$s s", "$s 秒")
        s < 3600 -> t("${s / 60} min ${s % 60} s", "${s / 60} 分 ${s % 60} 秒")
        else -> t("${s / 3600} h ${s / 60 % 60} min", "${s / 3600} 小时 ${s / 60 % 60} 分")
    }
}

// What the machine adds after a message's words, for its agent, listing the files that went with it
// (aide-machine/src/message.rs new_message; packages/core transcript.ts userWords).
private const val ATTACHED_LIST = "[Aide] Attached files, saved on this machine outside the worktree:"

/** A message's words as its writer wrote them: without the list of its files the machine added for the agent (工单 #143). */
fun userWords(text: String, attachments: Int): String {
    if (attachments == 0) return text
    val i = text.lastIndexOf(ATTACHED_LIST)
    return if (i < 0) text else text.substring(0, i).trimEnd()
}

/** What a call did, as the desktop says it (core steps.ts): read, search, edit, shell, network, mcp, else other. */
private val verbKinds = listOf("read", "search", "edit", "shell", "network", "mcp")
fun Tool.verbKind(): String = if (decision == "deny") "deny" else kind.takeIf { it in verbKinds } ?: "other"

/** The agent reported no name of its own, only what kind of call it was ("other"): no name to show. */
val Tool.unnamed: Boolean get() = name.isEmpty() || name == kind

/** A group's line, the desktop's (core stepSummary): "读取了 3 个文件、运行了 2 条命令", in the order the kinds first came. */
fun stepSummary(calls: List<Tool>, zh: Boolean): String {
    val counts = LinkedHashMap<String, Int>()
    calls.forEach { counts[it.verbKind()] = (counts[it.verbKind()] ?: 0) + 1 }
    return counts.entries.joinToString(if (zh) "、" else " · ") { (k, n) -> if (zh) stepCountZh(k, n) else stepCountEn(k, n) }
}

private fun stepCountZh(k: String, n: Int) = when (k) {
    "read" -> "读取了 $n 个文件"
    "search" -> "搜索了 $n 次"
    "edit" -> "编辑了 $n 个文件"
    "shell" -> "运行了 $n 条命令"
    "network" -> "访问了 $n 个网页"
    "mcp" -> "调用了 $n 个工具"
    "deny" -> "拒绝了 $n 个操作"
    else -> "使用了 $n 个工具"
}

private fun stepCountEn(k: String, n: Int): String {
    val (verb, one, many) = when (k) {
        "read" -> Triple("Read", "file", "files")
        "search" -> Triple("Searched", "time", "times")
        "edit" -> Triple("Edited", "file", "files")
        "shell" -> Triple("Ran", "command", "commands")
        "network" -> Triple("Visited", "page", "pages")
        "mcp" -> Triple("Called", "tool", "tools")
        "deny" -> Triple("Denied", "action", "actions")
        else -> Triple("Used", "tool", "tools")
    }
    return "$verb $n ${if (n == 1) one else many}"
}
