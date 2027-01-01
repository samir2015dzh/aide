@file:OptIn(ExperimentalSerializationApi::class)

package io.aide.android.api

import kotlinx.serialization.EncodeDefault
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

// The aide.local.v1 messages the app reads and sends, as protojson has
// them: lowerCamelCase names, 64-bit integers as strings, enums by name,
// timestamps as RFC 3339, bytes as base64, defaults left out. Only the
// fields the app uses; the rest are ignored. A request's field whose
// default is not proto's (zero) is sent always (@EncodeDefault).

/** A 64-bit integer, a string in protojson (a number is taken too). */
object Int64 : KSerializer<Long> {
    override val descriptor = PrimitiveSerialDescriptor("Int64", PrimitiveKind.STRING)
    override fun serialize(encoder: Encoder, value: Long) = encoder.encodeString(value.toString())
    override fun deserialize(decoder: Decoder): Long {
        if (decoder is JsonDecoder) {
            val p = decoder.decodeJsonElement() as? JsonPrimitive ?: return 0
            return p.longOrNull ?: p.content.toLongOrNull() ?: 0
        }
        return decoder.decodeString().toLongOrNull() ?: 0
    }
}

@Serializable
data class GetStatusResponse(
    val initialized: Boolean = false,
    val ownerId: String = "",
    val relayUrl: String = "",
    val relayConnected: Boolean = false,
    val version: String = "",
    val hosted: Boolean = false,
    val deviceKeyId: String = "",
    val removed: Boolean = false,
    val signedOut: Boolean = false,
    val account: String = "",
    val mcpUrl: String = "",
    val abilities: List<String> = emptyList(),
    /** The limits sessions' states are worked out with (docs/session-states.md). */
    val stateLimits: StateLimits? = null,
)

@Serializable
data class StateLimits(val lostAfterSeconds: Int = 0, val stallAfterSeconds: Int = 0)

/** A time a machine could not be read for at least the lost limit; to is "" while it lasts. */
@Serializable
data class LostSpan(val from: String = "", val to: String = "")

/** What the last run of an agent here showed of its sign-in (工单 #180): when (RFC 3339), and its words when it failed so. */
@Serializable
data class SignInSeen(val signedIn: Boolean = false, val at: String = "", val why: String = "")

/** A check of an agent that failed (工单 #201): what it found, when (RFC 3339), how many in a row; held: not counted yet. */
@Serializable
data class AgentCheckFailure(val reason: String = "", val at: String = "", val inARow: Int = 0, val problem: String = "", val held: Boolean = false)

@Serializable
data class AgentStatus(
    val name: String = "",
    val available: Boolean = false,
    /** The owner hid it (SetAgentHidden): left out of the machine's list, as on the desktop. */
    val hidden: Boolean = false,
    val version: String = "",
    val loggedIn: Boolean = false,
    /** loggedIn is false because the check could not tell (工单 #108): unconfirmed, not signed out. */
    val loginUnconfirmed: Boolean = false,
    val detail: String = "",
    val checking: Boolean = false,
    /** The models it offers here, to pick a contact's from. */
    val models: List<AgentModel> = emptyList(),
    /** An ACP agent's models as its sessions here found them, by where (Antigravity's: none machine-wide, 工单 #187 返修, #203). */
    val modelCatalogs: List<AgentModelCatalog> = emptyList(),
    /** Its per-session modes (permission presets) here. */
    val modes: List<AgentMode> = emptyList(),
    /** What its sessions run with when none is chosen: the machine's defaults for it, else its own (工单 #99). */
    val defaults: AgentDefaults? = null,
    val own: AgentDefaults? = null,
    /** The owner paused it here (SetAgentPaused): no new session starts with it until it resumes. */
    val pause: AgentPause? = null,
    /** When it last resumed by itself, once its pause came to its end (RFC 3339). */
    val autoResumedAt: String = "",
    /** Claude plan usage read on that machine (Claude Code only). */
    val usage: ClaudeUsage? = null,
    /** Its CLI's own update check (工单 #178): null for one with no updater, or not checked yet. */
    val update: AgentUpdate? = null,
    /** What its sign-in rests on when its last run here decided it (工单 #180); null when its own check did. */
    val signInSeen: SignInSeen? = null,
    /** Its last failed check while none answered since (工单 #201): what its state rests on; null none. */
    val lastFailure: AgentCheckFailure? = null,
    /** Why it is not available: an AgentProblem name ("AGENT_PROBLEM_NOT_FOUND", …); "" when it is. */
    val problem: String = "",
    /** When the check the rest says came from ended (RFC 3339); "" never checked. */
    val checkedAt: String = "",
    /** Claude only: the Claude desktop app, apart from the command line (loggedIn is the command line's own sign-in). */
    val desktop: ClaudeDesktop? = null,
    /** DSH only: the Aide bridge plugin in DSH Desktop. */
    val dshBridge: DSHBridge? = null,
    /** Its sign-in started from Aide (工单 #51); null: none. */
    val login: AgentLogin? = null,
    /** The kind the owner filed it as (SetAgentCategory, 工单 #93): "" told from what it is, "local", "personal". */
    val category: String = "",
    /** Truthful capability declaration for this provider on this machine (工单 #110 / #112). */
    val capabilities: AgentCapabilities? = null,
    /** Origin of this agent: "builtin", "registry", or "local" (工单 #110). */
    val source: String = "",
    val registryId: String = "",
    val registryVersion: String = "",
    val protocolVersion: Int = 0,
    /** True when the machine's check already listed every model it offers outside a session (#218). */
    val allModels: Boolean = false,
    /** Startup workspace snapshot & behavior guidance pack toggle and prompt text (工单 #209). */
    val kickoffPack: Boolean = false,
    val kickoffGuidance: String = "",
    /** Its automatic quota warm-up (工单 #222); null for an agent that has none. */
    val quotaWarmup: QuotaWarmup? = null,
    /** The account it is signed in to, as the agent itself says it (工单 #238: Claude Code's email); "" when it names none. */
    val signedInAs: String = "",
    /** Its quota recovery policy (工单 #265); the session page reads whether auto-resume is on (工单 #293). */
    val quotaRecovery: QuotaRecoveryPolicy? = null,
    /** Its accounts on that machine (工单 #191): the system default (id "") first; empty for an agent that takes none. */
    val accounts: List<AgentAccount> = emptyList(),
    /** The one new sessions and its checks go with: "" the system default. */
    val activeAccount: String = "",
)

/**
 * One account of a coding agent on its machine (工单 #191), with its own name and plan usage, read only (工单 #294):
 * signedInAs as the agent names it ("" none named), usage its own reading (the active one's is the agent's), noUsage
 * the agent gives none for it.
 */
@Serializable
data class AgentAccount(
    val id: String = "",
    val label: String = "",
    val dir: String = "",
    /** An AgentAccountSignIn name ("AGENT_ACCOUNT_SIGN_IN_SIGNED_IN", …); "" not checked yet. */
    val signIn: String = "",
    val checkedAt: String = "",
    val signedInAs: String = "",
    val usage: ClaudeUsage? = null,
    val noUsage: Boolean = false,
)

/** machine.v1.QuotaRecoveryPolicy, what the session page reads of it (工单 #293). */
@Serializable
data class QuotaRecoveryPolicy(val autoResumeOnReset: Boolean = false)

/**
 * local.v1's Get/SetQuotaRecoveryPolicyRequest (工单 #265): the phone sets only auto-resume (工单 #293 跟进), so the policy
 * goes back as its machine gave it, every field as JSON (model/Resets.kt withAutoResume), none of the other paths lost.
 */
@Serializable data class GetQuotaRecoveryPolicyRequest(val machineId: String, val agent: String)

@Serializable data class SetQuotaRecoveryPolicyRequest(val machineId: String, val policy: JsonObject)

/** machine.v1.QuotaWarmup (工单 #222, #278): what is set, how it stands ("watching", "waiting_reading", "running", "stopped") and why, and what it sent. */
@Serializable
data class QuotaWarmup(
    val enabled: Boolean = false,
    val onReset: Boolean = false,
    val dailyTimes: List<String> = emptyList(),
    val state: String = "",
    val detail: String = "",
    val nextResetAt: String = "",
    val records: List<QuotaWarmupRecord> = emptyList(),
    /** Why it waits for a reading (工单 #278): "no_reading", "refresh_failed", "not_reread", "signed_out", … */
    val reason: String = "",
    /** When it reads again, while it waits. */
    val rereadAt: String = "",
)

@Serializable
data class QuotaWarmupRecord(
    val at: String = "",
    val trigger: String = "",
    val windows: List<String> = emptyList(),
    val windowResetAt: String = "",
    val model: String = "",
    @Serializable(with = Int64::class) val inputTokens: Long = 0,
    @Serializable(with = Int64::class) val outputTokens: Long = 0,
    val costUsd: Double = 0.0,
    val ok: Boolean = false,
    val error: String = "",
    val millis: Int = 0,
)

@Serializable data class SetAgentQuotaWarmupRequest(val machineId: String, val agent: String, val enabled: Boolean = false, val onReset: Boolean = false, val dailyTimes: List<String> = emptyList())

@Serializable
data class AgentCapabilities(
    val selectModel: Boolean = false,
    val switchModelInSession: Boolean = false,
    val selectEffort: Boolean = false,
    val selectMode: Boolean = false,
    val loginInAide: Boolean = false,
    val usage: Boolean = false,
    val fork: Boolean = false,
    val rollback: Boolean = false,
    val steer: Boolean = false,
    val resume: Boolean = false,
    val images: Boolean = false,
    val audio: Boolean = false,
    /** Aide signs it out and in afresh (工单 #238): Claude Code; Antigravity whose server offers ACP's logout. */
    val relogin: Boolean = false,
)
/**
 * aide.machine.v1.AgentLogin; state is an AgentLoginState name. url: the address its sign-in printed, to open on any
 * device; codeSent: the code the page showed went to it (工单 #118); noCode: it finishes in the browser on that machine
 * (Antigravity's, 工单 #183). relogin: it signed the agent out first (工单 #238); modelGone: the machine's default model
 * the new account no longer offers; modelsStale: its models could not be read again after it.
 */
@Serializable
data class AgentLogin(
    val state: String = "", val detail: String = "", val startedAt: String = "", val endedAt: String = "", val url: String = "", val codeSent: Boolean = false,
    val noCode: Boolean = false, val relogin: Boolean = false, val modelGone: String = "", val modelsStale: Boolean = false,
)

@Serializable data class StartAgentLoginRequest(val machineId: String, val agent: String, val cancel: Boolean = false, val code: String = "", val relogin: Boolean = false)
@Serializable data class StartAgentLoginResponse(val login: AgentLogin? = null)

@Serializable
data class ClaudeDesktop(val installed: Boolean = false, val signedIn: Boolean = false)

/** aide.machine.v1.AgentPause; resumeAt empty: only the owner resumes it. Times are RFC 3339. */
@Serializable
data class AgentPause(val since: String = "", val resumeAt: String = "")

/** fetchedAt (RFC 3339): when it was read; stale: the last reading, kept after a refresh that failed (工单 #86, #217). */
@Serializable
data class ClaudeUsage(
    val windows: List<UsageWindow> = emptyList(),
    val fetchedAt: String = "",
    val stale: Boolean = false,
    val unavailable: String = "",
    val renew: String = "",
    val detail: String = "",
    val source: String = "",
    val plan: String = "",
    val lastAttemptAt: String = "",
)

@Serializable
data class UsageWindow(
    val key: String = "",
    val utilization: Double = 0.0,
    val resetsAt: String = "",
    val label: String = "",
    // Points used an hour, when it runs out, and whether that is before it resets (工单 #265): the badge's colour (#304).
    val burnRatePerHour: Double = 0.0,
    val estimatedExhaustionAt: String = "",
    val exhaustsBeforeReset: Boolean = false,
)

/**
 * resolved: the specific model an alias id runs on that machine (Claude Code's "opus" → "claude-opus-5-5", 工单 #99);
 * source: where its agent offers it from (DSH's provider lines, 工单 #98 补充).
 */
@Serializable
data class AgentModel(
    val id: String = "",
    val name: String = "",
    val efforts: List<String> = emptyList(),
    val resolved: String = "",
    val source: String = "",
    val contextWindow: Int = 0,
    val maxOutputTokens: Int = 0,
    val capabilities: List<String> = emptyList(),
    val inputCostPerMillion: Double = 0.0,
    val outputCostPerMillion: Double = 0.0,
)

/**
 * aide.machine.v1.AgentModelCatalog: the models an ACP agent's session offered (each with its reasoning efforts, 工单
 * #197), where (scope) and when; state "known" when it said them. defaultModel: what a new session starts on.
 */
@Serializable
data class AgentModelCatalog(
    val scope: String = "",
    val source: String = "",
    val state: String = "",
    val models: List<AgentModel> = emptyList(),
    val defaultModel: String = "",
    val currentModel: String = "",
    @Serializable(with = Int64::class) val observedAtUnixMs: Long = 0,
    @Serializable(with = Int64::class) val expiresAtUnixMs: Long = 0,
)

@Serializable
data class ModelCatalogSync(
    val source: String = "",
    val modelCount: Int = 0,
    val syncedAt: String = "",
    val lastAttemptAt: String = "",
    val lastError: String = "",
)

/**
 * aide.identity.v1.AgentDefaults, as far as the phone reads and sets it (工单 #220). speed (Codex's, its enum's name) is
 * only carried, so a default set here leaves the one set on the desktop as it was: aided keeps the record whole.
 */
@Serializable
data class AgentDefaults(val agent: String = "", val model: String = "", val effort: String = "", val mode: String = "", val speed: String = "", val project: String = "")

@Serializable data class SetAgentDefaultsRequest(val machineId: String, val defaults: AgentDefaults)

@Serializable
data class AgentMode(val id: String = "", val name: String = "")

/** aide.machine.v1.HerStatus: what a machine says of Her, which Aide no longer has. */
@Serializable
data class HerStatus(
    /** Her is on there: said by a machine whose Aide still has her. */
    val enabled: Boolean = false,
    /** Why it can't run Her: "removed" from every machine since Aide dropped her. */
    val unsupported: String = "",
    /** Her was on there once and her data is still there. */
    val data: Boolean = false,
)

@Serializable
data class SilentBurnAlert(
    val sessionId: String = "",
    val title: String = "",
    val agent: String = "",
    val kind: String = "",
    val unattendedSince: String = "",
    @Serializable(with = Int64::class) val burnedInputTokens: Long = 0,
    @Serializable(with = Int64::class) val burnedOutputTokens: Long = 0,
    val burnedTurns: Int = 0,
    val costUsd: Double = 0.0,
    val detail: String = "",
    /** 工单 #243: the last activity seen, how often the agent went on by itself, the finished turns' own use (no
     *  background use), and whether its agent process still runs. */
    val lastActivityAt: String = "",
    val wakes: Int = 0,
    @Serializable(with = Int64::class) val turnInputTokens: Long = 0,
    @Serializable(with = Int64::class) val turnOutputTokens: Long = 0,
    val turnCostUsd: Double = 0.0,
    val agentProcess: Boolean = false,
)

@Serializable
data class MachineStatus(
    val name: String = "",
    val platform: String = "",
    val agents: List<AgentStatus> = emptyList(),
    val runningSessions: Int = 0,
    val maxSessions: Int = 0,
    val paused: Boolean = false,
    val version: String = "",
    val her: HerStatus? = null,
    /** The rooms of several bots it hosts (G2-b/c), followed on the Watch. */
    val rooms: List<Room> = emptyList(),
    /** What its coding agents said for rooms an away host keeps, waiting at the post office (工单 #74). */
    val roomOutbox: List<RoomOutbox> = emptyList(),
    /** Open model catalog sync status (工单 #114). */
    val modelCatalog: ModelCatalogSync? = null,
    /** Background silent quota burn alerts (工单 #215). */
    val silentBurns: List<SilentBurnAlert> = emptyList(),
    /** Updating Aide there from this phone (工单 #250); null from an Aide before it. */
    val selfUpdate: SelfUpdate? = null,
)

/**
 * Whether Aide on a machine can be updated from a device, and how that stands (工单 #250): unsupported "app" (the Aide
 * app's own aided, which the app updates) or "manual" (not run as its service there); a newer release found; the version
 * an update asked for waits to install until its sessions end; why the last one asked for failed.
 */
@Serializable
data class SelfUpdate(val unsupported: String = "", val available: String = "", val waiting: String = "", val error: String = "")

@Serializable data class RoomWaiting(val roomId: String = "", val messages: Int = 0, val since: String = "")
@Serializable data class ListRoomWaitingRequest(val machineId: String)
@Serializable data class ListRoomWaitingResponse(val rooms: List<RoomWaiting> = emptyList())
@Serializable data class RoomOutbox(val roomId: String = "", val hostMachineId: String = "", val replies: Int = 0, val since: String = "")

@Serializable
data class Machine(
    val machineId: String = "",
    val machineName: String = "",
    val online: Boolean = false,
    val lastSeen: String = "",
    val status: MachineStatus? = null,
    val local: Boolean = false,
    val deviceKeyId: String = "",
    val version: String = "",
    val unreachable: String = "",
    val syncing: Boolean = false,
    /** When this phone last knew it was there, once it no longer is. */
    val heardAt: String = "",
    val unreachableSince: String = "",
    val lostSpans: List<LostSpan> = emptyList(),
)

@Serializable
data class GrantSpec(
    val label: String = "",
    val machineIds: List<String> = emptyList(),
    val projectIds: List<String> = emptyList(),
    val agents: List<String> = emptyList(),
    val taskVisibility: String = "",
    val ttlDays: Int = 0,
    val maxConcurrentSessions: Int = 0,
)

@Serializable
data class Client(
    val clientId: String = "",
    val grantId: String = "",
    val label: String = "",
    val fingerprint: String = "",
    val spec: GrantSpec? = null,
    val expiresAt: String = "",
    val online: Boolean = false,
    /** Online by its last call, no connection now (an MCP connection, 工单 #94): lastSeen is when. */
    val recent: Boolean = false,
    val lastSeen: String = "",
    val revoked: Boolean = false,
    val custodian: String = "",
    val herMachineId: String = "",
    /** The kind the owner set (工单 #52): "personal", "local", or "" to tell from its name. */
    val category: String = "",
    val categoryMachineId: String = "",
    /** The icon the owner picked: "bot:<shape>:<colour>" its character's look (工单 #83); else its seed's. */
    val icon: String = "",
    /** Whether a message can go to it: its inbox is registered at the post office (工单 #161); null from an older relay. */
    val mailable: Boolean? = null,
)

@Serializable
data class Device(
    val keyId: String = "",
    val label: String = "",
    val platform: String = "",
    val thisDevice: Boolean = false,
    val machineId: String = "",
    val machineOnline: Boolean = false,
    /** Set up before accounts: a root key of its own in the root cert. */
    val legacy: Boolean = false,
)

@Serializable
data class Project(
    val machineId: String = "",
    val projectId: String = "",
    val description: String = "",
    val path: String = "",
    /** The coding agents that may work in it; empty: all. */
    val agents: List<String> = emptyList(),
    /** What the owner calls it (工单 #50); empty: its id. */
    val name: String = "",
    /** The DSH permission preset its DSH sessions start with when none is chosen (工单 #89); empty: DSH's own. */
    val dshPreset: String = "",
    val workspace: String = "",
    /** Project-level default ACP scoped read-only auto-allow (工单 #210). */
    val acpAutoAllow: String = "",
    /** Whether <path>/.antigravityignore exists and has rules (工单 #216). */
    val hasAntigravityIgnore: Boolean = false,
    /** Another project of its machine is the same folder (工单 #297): the id of the one to keep; empty: no other is. */
    val duplicateOf: String = "",
)

/** A project as the owner knows it: the name they gave it, else its id. */
fun Project.title(): String = name.trim().ifEmpty { projectId }

@Serializable
data class ProjectRef(val machineId: String = "", val projectId: String = "")

@Serializable
data class Failure(
    val kind: String = "",
    val message: String = "",
    val retryable: Boolean = false,
    val hint: String = "",
    val provider: String = "",
    /** When it can be tried again (工单 #293, RFC 3339): the quota's reset, a rate limit's end, or the machine's retry; "" when nothing says. */
    val resetsAt: String = "",
    /** Where resetsAt comes from: RESET_SOURCE_AGENT, _USAGE_WINDOW (exact), _ESTIMATE (never shown as exact), _RETRY. */
    val resetSource: String = "",
)

@Serializable
data class QuestionOption(val label: String = "", val description: String = "")

@Serializable
data class QuestionItem(
    val id: String = "",
    val header: String = "",
    val text: String = "",
    val options: List<QuestionOption> = emptyList(),
    val multiSelect: Boolean = false,
    val allowOther: Boolean = false,
    val secret: Boolean = false,
    val optional: Boolean = false,
)

@Serializable
data class Question(
    val questionId: String = "",
    val items: List<QuestionItem> = emptyList(),
    val askedAt: String = "",
    val expiresAt: String = "",
)

@Serializable
data class Answer(val itemId: String = "", val selected: List<String> = emptyList(), val text: String = "")

@Serializable
data class SessionUsage(
    @Serializable(with = Int64::class) val inputTokens: Long = 0,
    @Serializable(with = Int64::class) val outputTokens: Long = 0,
    val costUsd: Double = 0.0,
    val costEstimated: Boolean = false,
    /** How full the context is (the latest request's prompt); 0: the agent doesn't say. Not a sum, unlike the tokens above. */
    @Serializable(with = Int64::class) val contextTokens: Long = 0,
    @Serializable(with = Int64::class) val cacheReadTokens: Long = 0,
    @Serializable(with = Int64::class) val cacheWriteTokens: Long = 0,
    @Serializable(with = Int64::class) val thinkingTokens: Long = 0,
    @Serializable(with = Int64::class) val ttftMs: Long = 0,
    @Serializable(with = Int64::class) val streamingMs: Long = 0,
    /** How large the agent says its context is (ACP usage_update.size, 工单 #287); 0: it doesn't say. The latest, as contextTokens. */
    @Serializable(with = Int64::class) val contextWindow: Long = 0,
)

typealias Usage = SessionUsage

@Serializable
data class SessionProgress(
    val phase: String = "",
    val lastMessageExcerpt: String = "",
    val currentTool: String = "",
    val usage: SessionUsage? = null,
    val lastFailure: Failure? = null,
    val pendingQuestion: Question? = null,
    val turnStartedAt: String = "",
    /** When its last event was recorded. */
    val lastEventAt: String = "",
    /** Seq of the last recorded event on the machine. */
    @Serializable(with = Int64::class) val lastEventSeq: Long = 0,
    /** Turns finished. */
    val turnCount: Int = 0,
)

/** What the owner has seen of a session, kept by its machine (MarkSessionSeen). */
@Serializable
data class SessionSeen(
    val turns: Int = 0,
    /** The pending question a desktop told the owner of, and whether the owner was at a desktop while it waited. */
    val questionId: String = "",
    val questionPresent: Boolean = false,
)

object SessionStatus {
    const val QUEUED = "SESSION_STATUS_QUEUED"
    const val PREPARING = "SESSION_STATUS_PREPARING"
    const val RUNNING = "SESSION_STATUS_RUNNING"
    const val IDLE = "SESSION_STATUS_IDLE"
    const val ARCHIVED = "SESSION_STATUS_ARCHIVED"
    const val CRASHED = "SESSION_STATUS_CRASHED"
    const val WAITING_INPUT = "SESSION_STATUS_WAITING_INPUT"
    /** Not known now: its machine can't be read (World.shown). */
    const val UNKNOWN = "SESSION_STATUS_UNSPECIFIED"
}

@Serializable
data class SessionCacheStatus(
    val warmth: String = "",
    val ttlSeconds: Int = 0,
    val lastRequestAt: String = "",
    val expiresAt: String = "",
    @Serializable(with = Int64::class) val contextTokens: Long = 0,
    val warmupCount: Int = 0,
    @Serializable(with = Int64::class) val warmupInputTokens: Long = 0,
    @Serializable(with = Int64::class) val warmupOutputTokens: Long = 0,
    val autoWarmup: Boolean = false,
    val unavailableReason: String = "",
    val lastDropCause: String = "",
    @Serializable(with = Int64::class) val lastDropWastedTokens: Long = 0,
)

@Serializable
data class Session(
    val sessionId: String = "",
    val machineId: String = "",
    val projectId: String = "",
    val agent: String = "",
    val status: String = "",
    val createdBy: String = "",
    val progress: SessionProgress? = null,
    val createdAt: String = "",
    val updatedAt: String = "",
    val error: String = "",
    val branch: String = "",
    val result: String = "",
    val title: String = "",
    val createdAs: String = "",
    val model: String = "",
    val effort: String = "",
    /** Unset from an older machine, which keeps nothing seen. */
    val seen: SessionSeen? = null,
    /** Archived, its worktree kept: it had changes not in the last turn's snapshot (Session.workspace_kept). */
    val workspaceKept: Boolean = false,
    /** The mode it runs with (工单 #170): "" from an older machine, or none chosen. */
    val mode: String = "",
    val workspace: String = "",
    val forkedFromSessionId: String = "",
    val forkedFromTurn: Int = 0,
    val forkNative: Boolean = false,
    val rescuedFromSessionId: String = "",
    val acpAutoAllow: String = "",
    val cacheStatus: SessionCacheStatus? = null,
    /** Continue On (工单 #250): the session it went on from, on another machine; and, archived here, where it went on. */
    val continuedFromSessionId: String = "",
    val continuedFromMachineId: String = "",
    val continuedToSessionId: String = "",
    val continuedToMachineId: String = "",
    /** The work its agent left running in the background between turns (工单 #276), as the agent described each; empty: none. */
    val backgroundTasks: List<String> = emptyList(),
    /** Started by an agent expecting a pull request (工单 #277). */
    val expectPullRequest: Boolean = false,
    /** Its last turn ended, but its work is not done (工单 #277): why. Unset once a turn ends done, and while one runs. */
    val unfinished: TurnUnfinished? = null,
    /** Where its last turn's receipt went (工单 #277); unset when the turn had no agent to write to. */
    val receipt: ReceiptDelivery? = null,
    /** When its machine resumes it by itself after its quota resets (工单 #293, RFC 3339); "" when none is scheduled. */
    val quotaResumeAt: String = "",
    /** Pinned to the top of the lists by the owner (工单 #295), kept by its machine. */
    val pinned: Boolean = false,
    /** The owner's words not sent yet, kept by its machine for every device (工单 #296); unset when none was ever kept. */
    val draft: SessionDraft? = null,
    /** While its turn runs, whether a message can go into that turn (工单 #302): a SteerSupport; "" with none running, or from an older machine. */
    val steer: String = "",
    /** What waits for the next turn (工单 #302), in the order the agent will be given it. */
    val queuedMessages: List<QueuedMessage> = emptyList(),
    /** The owner put away what its last turn left broken off (工单 #306), kept by its machine until its next turn. */
    val interruptionDismissed: Boolean = false,
    /** Put off by the owner until a time (稍后再看), kept by its machine; unset when it is not. */
    val later: SessionLater? = null,
)

/** due: the time has come, as the session's machine says. */
@Serializable data class SessionLater(val until: String = "", val due: Boolean = false)

object SteerSupport {
    const val YES = "STEER_SUPPORT_YES"
    /** The agent takes input only between turns. */
    const val AGENT_CANNOT = "STEER_SUPPORT_AGENT_CANNOT"
    /** Another of the owner's agents asked for the turn. */
    const val OTHERS_TURN = "STEER_SUPPORT_OTHERS_TURN"
}

/** How a message sent while a turn ran reached the agent (工单 #302). */
object MessageRoute {
    const val STEERED = "MESSAGE_ROUTE_STEERED"
    const val QUEUED = "MESSAGE_ROUTE_QUEUED"
    const val STEER_FAILED = "MESSAGE_ROUTE_STEER_FAILED"
}

/** A message waiting for the next turn (工单 #302); route: a MessageRoute. */
@Serializable
data class QueuedMessage(
    val text: String = "",
    val attachments: List<AttachmentInfo> = emptyList(),
    val from: String = "",
    val fromName: String = "",
    val clientMessageIds: List<String> = emptyList(),
    val route: String = "",
)

/** A message the owner is writing to a session, as its machine kept it (工单 #296): text "" once it went or was cleared. */
@Serializable
data class SessionDraft(val text: String = "", val updatedAt: String = "")

/** Why a turn that ended is not the end of its work (工单 #277). */
@Serializable
data class TurnUnfinished(val turn: Int = 0, val reasons: List<UnfinishedReason> = emptyList(), val at: String = "")

/** kind: an UnfinishedReason.Kind (KIND_BACKGROUND, KIND_SAYS_UNFINISHED, KIND_OUTPUTS_MISSING, KIND_NO_PULL_REQUEST, KIND_BACKGROUND_STOPPED). */
@Serializable
data class UnfinishedReason(val kind: String = "", val detail: String = "") {
    companion object {
        const val BACKGROUND = "KIND_BACKGROUND"
        const val SAYS_UNFINISHED = "KIND_SAYS_UNFINISHED"
        const val OUTPUTS_MISSING = "KIND_OUTPUTS_MISSING"
        const val NO_PULL_REQUEST = "KIND_NO_PULL_REQUEST"
        const val BACKGROUND_STOPPED = "KIND_BACKGROUND_STOPPED"
    }
}

/** What became of a turn's receipt (工单 #277); kind: the receipt's (turn_done, turn_unfinished, failure, interrupted). */
@Serializable
data class ReceiptDelivery(val turn: Int = 0, val kind: String = "", val recipients: List<ReceiptRecipient> = emptyList())

/** An agent the receipt was for: its inbox and name; state STATE_SENT, STATE_WAITING or STATE_DROPPED, and why. */
@Serializable
data class ReceiptRecipient(
    val inbox: String = "",
    val name: String = "",
    val state: String = "",
    val reason: String = "",
    val at: String = "",
    val messageId: String = "",
    /** The inbox it was for, before the agent connected again. */
    val redirectedFrom: String = "",
) {
    companion object {
        const val SENT = "STATE_SENT"
        const val WAITING = "STATE_WAITING"
        const val DROPPED = "STATE_DROPPED"
        /** The agent that asked for the turn acknowledged it handled: read and reported (工单 #285). */
        const val HANDLED = "STATE_HANDLED"
    }
}

// Continue On (工单 #250, docs/continue-on.md): a session moved to another of the owner's machines.

@Serializable
data class ListContinueTargetsRequest(val sessionId: String)

/** The owner's other machines, each whether it can take the session and why not; refused: the session can't move at all. */
@Serializable
data class ListContinueTargetsResponse(
    val targets: List<ContinueTarget> = emptyList(),
    /** Its turn runs: the move waits for it (or interrupts it). */
    val busy: Boolean = false,
    val refused: String = "",
    val refusedCode: String = "",
)

@Serializable
data class ContinueTarget(
    val machineId: String = "",
    val machineName: String = "",
    val available: Boolean = false,
    val reason: String = "",
    /** offline, unreachable, or the reason key (continue_no_project…). */
    val code: String = "",
)

@Serializable
data class ContinueSessionOnRequest(val sessionId: String, val machineId: String, val interrupt: Boolean = false)

/** A stage of the move: waiting, preparing, sending (bytes of total), restoring, finishing, done (with the new session). */
@Serializable
data class ContinueSessionOnProgress(
    val stage: String = "",
    @Serializable(with = Int64::class) val sent: Long = 0,
    @Serializable(with = Int64::class) val total: Long = 0,
    val session: Session? = null,
)

@Serializable
data class SessionCursor(val updatedAt: String = "", val sessionId: String = "")

@Serializable
data class WatchResponse(
    val reset: Boolean = false,
    val status: GetStatusResponse? = null,
    val machines: List<Machine> = emptyList(),
    val removedMachineIds: List<String> = emptyList(),
    val clients: List<Client> = emptyList(),
    val removedGrantIds: List<String> = emptyList(),
    val devices: List<Device> = emptyList(),
    val removedDeviceKeyIds: List<String> = emptyList(),
    val projects: List<Project> = emptyList(),
    val removedProjects: List<ProjectRef> = emptyList(),
    val sessions: List<Session> = emptyList(),
    val deletedSessionIds: List<String> = emptyList(),
    val next: SessionCursor? = null,
    /** Moves when this device's counts of work changed: ask QueryWork again (工单 #142). */
    @Serializable(with = Int64::class) val workVersion: Long = 0,
)

// QueryWork (docs/work-stats.md §7): the work over a range by day, grouped by the dimensions asked (工单 #142).

@Serializable
data class QueryWorkRequest(
    val timeZone: String = "",
    /** YYYY-MM-DD in timeZone, and how many days from it. */
    val firstDay: String = "",
    val days: Int = 0,
    /** WORK_BUCKET_HOUR or WORK_BUCKET_DAY. */
    val bucket: String = "",
    /** WORK_DIMENSION_AGENT, WORK_DIMENSION_MACHINE, …; none: everything together. */
    val groupBy: List<String> = emptyList(),
)

/** The dimensions asked for; the others are empty. */
@Serializable
data class WorkGroup(val client: String = "", val agent: String = "", val machineId: String = "", val projectId: String = "")

@Serializable
data class SessionCount(val bucket: Int = 0, val group: WorkGroup? = null, val sessions: Int = 0, val done: Int = 0)

@Serializable
data class TurnCount(
    val bucket: Int = 0,
    val group: WorkGroup? = null,
    val turns: Int = 0,
    @Serializable(with = Int64::class) val inputTokens: Long = 0,
    @Serializable(with = Int64::class) val outputTokens: Long = 0,
)

@Serializable
data class QueryWorkResponse(val sessions: List<SessionCount> = emptyList(), val turns: List<TurnCount> = emptyList())

// Session events (aide.session.v1.SessionEvent): one of the kinds is set.

@Serializable data class StatusChanged(val status: String = "", val reason: String = "")
/** woken: the session began it by itself, as work its agent left in the background ended (工单 #276); wokenBy: what ended. */
@Serializable data class TurnStarted(val asker: String = "", val turn: Int = 0, val woken: Boolean = false, val wokenBy: String = "")
@Serializable data class AttachmentInfo(
    val name: String = "",
    val mediaType: String = "",
    @Serializable(with = Int64::class) val size: Long = 0,
    val path: String = "",
    val sha256: String = "",
    val image: Boolean = false,
)
/** clientMessageIds: the sends it records (SendMessageRequest.clientMessageId), for the outbox (工单 #115). */
/** route: a MessageRoute, for one sent while a turn ran (工单 #302). */
@Serializable data class UserMessage(val text: String = "", val attachments: List<AttachmentInfo> = emptyList(), val from: String = "", val fromName: String = "", val clientMessageIds: List<String> = emptyList(), val route: String = "")
@Serializable data class AgentMessage(val text: String = "")
@Serializable data class AgentDraft(val text: String = "", val whole: Boolean = false)
/** title: the line it shows by when summary is its raw arguments (a session read from DSH's or Claude Desktop's records). */
@Serializable data class ToolCall(val callId: String = "", val kind: String = "", val name: String = "", val summary: String = "", val decision: String = "", val reason: String = "", val title: String = "")
@Serializable data class ToolResult(val callId: String = "", val summary: String = "", val isError: Boolean = false, val truncated: Boolean = false, val preview: Boolean = false)
/** shown: the pictures its replies showed, kept with the session (工单 #158), by the path the reply wrote. */
@Serializable data class TurnCompleted(
    val result: String = "",
    val isError: Boolean = false,
    val usage: SessionUsage? = null,
    val diffStat: DiffStat? = null,
    val commit: String = "",
    val failure: Failure? = null,
    val shown: List<AttachmentInfo> = emptyList(),
    val turn: Int = 0,
)
@Serializable data class ErrorEvent(val message: String = "", val failure: Failure? = null)
@Serializable data class QuestionAsked(val question: Question? = null)
@Serializable data class QuestionResolved(val questionId: String = "", val resolution: String = "", val by: String = "", val answers: List<Answer> = emptyList(), val clientMessageIds: List<String> = emptyList())
@Serializable data class MessageReceived(val messageId: String = "", val from: String = "", val fromName: String = "", val text: String = "", val attachments: List<AttachmentInfo> = emptyList())
@Serializable data class RolledBack(val turn: Int = 0, val lastTurn: Int = 0, val by: String = "")
@Serializable data class MessageSent(val messageId: String = "", val to: String = "", val toName: String = "", val text: String = "")
/** A managed workspace's request as it stands after one change (docs/workspace-requests.md); from: "agent" or a client id. */
@Serializable data class WorkspaceRequest(
    val requestId: String = "", val kind: String = "", val status: String = "", val from: String = "", val fromName: String = "",
    val item: String = "", val note: String = "",
)
@Serializable data class SessionRescued(
    val fromSessionId: String = "",
    val fromTitle: String = "",
    val recoveredTurns: Int = 0,
    val modifiedFiles: List<String> = emptyList(),
    val recoveredItems: List<String> = emptyList(),
    val missingItems: List<String> = emptyList(),
)
@Serializable data class CacheWarmupEvent(
    val auto: Boolean = false,
    val usage: SessionUsage? = null,
    val hit: Boolean = false,
    val error: String = "",
)

/** Work left in the background stopped with its agent's process, and won't wake the session (工单 #276): "idle", "released" or "exited". */
@Serializable data class BackgroundStopped(val tasks: List<String> = emptyList(), val reason: String = "")

/** One of the owner's agents stopped ("interrupt") or archived ("archive") the session for the owner (工单 #284): its client id and its name then. */
@Serializable data class AgentControl(val action: String = "", val by: String = "", val byName: String = "")

@Serializable
data class SessionEvent(
    @Serializable(with = Int64::class) val seq: Long = 0,
    val ts: String = "",
    val turnId: String = "",
    val status: StatusChanged? = null,
    val turnStarted: TurnStarted? = null,
    val userMessage: UserMessage? = null,
    val agentMessage: AgentMessage? = null,
    val toolCall: ToolCall? = null,
    val toolResult: ToolResult? = null,
    val turnCompleted: TurnCompleted? = null,
    val error: ErrorEvent? = null,
    val questionAsked: QuestionAsked? = null,
    val questionResolved: QuestionResolved? = null,
    val agentDraft: AgentDraft? = null,
    val messageReceived: MessageReceived? = null,
    val messageSent: MessageSent? = null,
    val workspaceRequest: WorkspaceRequest? = null,
    val rolledBack: RolledBack? = null,
    val sessionRescued: SessionRescued? = null,
    val cacheWarmup: CacheWarmupEvent? = null,
    val backgroundStopped: BackgroundStopped? = null,
    val agentControl: AgentControl? = null,
)

// Requests and the answers the app reads.

@Serializable data class Empty(val unused: String? = null)
/** Setting a new server up with the setup code it printed, and the account and password it will keep (docs/accounts.md). */
@Serializable data class SetupRequest(
    val relayUrl: String,
    val setupCode: String,
    val account: String,
    val password: String,
    val label: String,
    @EncodeDefault val platform: String = "android",
)
@Serializable data class SetupResponse(val ownerId: String = "")
/** Logging in to the owner's server with the account and password: the server signs this phone in at once. */
@Serializable data class LogInRequest(
    val relayUrl: String,
    val account: String,
    val password: String,
    val label: String,
    @EncodeDefault val platform: String = "android",
)
@Serializable data class LogInResponse(val ownerId: String = "")
/** The account, as the server keeps it; off: logging in is turned off; convert: an old password login waits to be converted. */
@Serializable data class GetLoginResponse(val account: String = "", val server: String = "", val convert: Boolean = false, val off: Boolean = false)
/** A new name or password, or logging in off or on, with the current password; account and newPassword empty: kept. */
@Serializable data class SetLoginRequest(val currentPassword: String, val account: String = "", val newPassword: String = "", val off: Boolean = false)
/** How many devices and agents a new password signed out. */
@Serializable data class SetLoginResponse(val signedOut: Int = 0)
@Serializable data class ListDevicesResponse(val devices: List<Device> = emptyList())
@Serializable data class RemoveDeviceRequest(val keyId: String, val eraseHer: Boolean = false)
@Serializable data class RemoveDeviceResponse(val reissuedMachines: Int = 0, val reissuedGrants: Int = 0)
@Serializable data class SessionIdRequest(val sessionId: String)
@Serializable data class SetSessionModeRequest(val sessionId: String, val mode: String)
@Serializable data class SetSessionModelRequest(val sessionId: String, val model: String = "", val effort: String = "")
@Serializable data class SessionResponse(val session: Session? = null)
@Serializable data class SetSessionDraftRequest(val sessionId: String, val text: String)
@Serializable data class StreamSessionEventsRequest(
    val sessionId: String,
    @Serializable(with = Int64::class) val afterSeq: Long = 0,
    @EncodeDefault val follow: Boolean = true,
    @EncodeDefault val view: String = "EVENT_VIEW_BASIC",
    @EncodeDefault val partial: Boolean = true,
)
/** A page of a session's stored events (工单 #308): the last ones, or those just before beforeSeq. */
@Serializable data class ListSessionEventsRequest(
    val sessionId: String,
    @Serializable(with = Int64::class) val beforeSeq: Long = 0,
    val limit: Int = 0,
    @EncodeDefault val view: String = "EVENT_VIEW_BASIC",
)
@Serializable data class ListSessionEventsResponse(val events: List<SessionEvent> = emptyList(), val hasMoreBefore: Boolean = false)
@Serializable data class AnswerQuestionRequest(val sessionId: String, val questionId: String, val answers: List<Answer> = emptyList(), val decline: Boolean = false)
@Serializable data class SetSessionPinnedRequest(val sessionId: String, val pinned: Boolean = false)
@Serializable data class SetInterruptionDismissedRequest(val sessionId: String, val dismissed: Boolean = false)
/** until: RFC 3339; null takes it back. */
@Serializable data class SetSessionLaterRequest(val sessionId: String, val until: String? = null)
@Serializable data class MarkSessionSeenRequest(val sessionId: String, val opened: Boolean = false, val questionId: String = "", val present: Boolean = false, val read: Boolean = false)
@Serializable data class AnswerQuestionResponse(val session: Session? = null)
@Serializable data class MachineIdRequest(val machineId: String)

/** What its release channel says (工单 #178): state an AgentUpdateState name; never "current" when it can't tell. */
@Serializable
data class AgentUpdate(val state: String = "", val latest: String = "", val detail: String = "")

@Serializable data class UpdateMachineAgentRequest(val machineId: String, val name: String)

@Serializable data class UpdateMachineRequest(val machineId: String, val now: Boolean = false)

/** outcome: "current" (nothing newer), "updating" (installed; it restarts on latest), "waiting" (busy sessions run there). */
@Serializable
data class UpdateMachineResponse(val version: String = "", val latest: String = "", val outcome: String = "", val busy: Int = 0)

/** Its CLI's updater ran: succeeded by exit code 0; what it printed, as it printed it; the version read back after. */
@Serializable
data class UpdateAgentResponse(val succeeded: Boolean = false, val command: String = "", val message: String = "", val output: String = "", val version: String = "")

/** resumeAt (RFC 3339), with paused: when it resumes by itself; null: when the owner resumes it. */
@Serializable data class SetAgentHiddenRequest(val machineId: String, val agent: String, val hidden: Boolean)
@Serializable data class SetAgentCategoryRequest(val machineId: String, val agent: String, val category: String)

@Serializable data class SetAgentPausedRequest(val machineId: String, val agent: String, val paused: Boolean, val resumeAt: String? = null)

/** An agent's grant to revoke (工单 #82: deleting it from the roster). */
@Serializable data class RevokeClientRequest(val grantId: String)

/** DeepSeek Harness's own sessions on the owner's machines (docs: aide.machine.v1.DSHSession); takeover: the owner took it over in Aide. */
@Serializable data class DSHSession(
    val sessionId: String = "",
    val title: String = "",
    val cwd: String = "",
    val state: String = "",
    val createdAt: String = "",
    val lastActivityAt: String = "",
    val turnOpen: Boolean = false,
    val archived: Boolean = false,
    val agentPreset: String = "",
    val error: String = "",
    val takeover: Boolean = false,
)
/** The Aide bridge plugin in DSH Desktop (aide.machine.v1.DSHBridge). */
@Serializable data class DSHBridge(
    val state: String = "",
    val version: String = "",
    val detail: String = "",
    /** The package Aide prepared, when there is one of the version it ships (工单 #46). */
    val packagePath: String = "",
    /** The version this machine's Aide ships: a running plugin of an older one is out of date. */
    val latestVersion: String = "",
    /** The last install handed to DSH (工单 #59). */
    val install: DSHBridgeInstall? = null,
    /** Out of date, as the machine works it out (工单 #283): older than latestVersion, or incompatible. */
    val outdated: Boolean = false,
    /** While out of date: when the machine found it so (its one reminder for the owner); null: not out of date. */
    val outdatedSince: String? = null,
    /**
     * Installed and not answering: why, as the machine works it out (工单 #307): DSH_BRIDGE_OFFLINE_DSH_CLOSED, _RESTART,
     * _STARTING, _SILENT, _UNKNOWN; "": it answers, is not installed, or its install says the rest, or an older machine.
     */
    val offline: String = "",
    /** The version in DSH Desktop's profile, whether it answers or not (工单 #307); "" when it can't be read. */
    val installedVersion: String = "",
    /** Files may go with a message (工单 #315): false from an older plugin, and from an older machine. */
    val attachments: Boolean = false,
    /** A message can be steered into the running turn, and what waits listed and changed: false from a plugin before 0.10.0, and from an older machine. */
    val queue: Boolean = false,
)

/** How the install handed to DSH went (工单 #59): DSH_BRIDGE_INSTALL_STATE_RUNNING, _DONE, _RESTART, _FAILED. */
@Serializable data class DSHBridgeInstall(val state: String = "", val sessionId: String = "", val reason: String = "", val startedAt: String = "", val reportedAt: String = "")
@Serializable data class InstallDSHBridgeResponse(val sessionId: String = "", val packagePath: String = "")
/** dshHome: the DSH home that machine reads DSH's sessions from. */
@Serializable data class DSHBridgeEntry(val machineId: String = "", val bridge: DSHBridge = DSHBridge(), val dshHome: String = "")
@Serializable data class SetDSHTakeoverRequest(val machineId: String, val sessionId: String, val on: Boolean)
@Serializable data class SetDSHTakeoverResponse(val session: DSHSession = DSHSession())
@Serializable data class DSHModel(val provider: String = "", val model: String = "", val effort: String = "")
@Serializable data class DSHModelOption(
    val provider: String = "",
    val providerName: String = "",
    val model: String = "",
    val modelName: String = "",
    val efforts: List<String> = emptyList(),
)
@Serializable data class DSHPermissionOption(val id: String = "", val name: String = "", val description: String = "")
@Serializable data class DSHSessionOptionsRequest(val machineId: String, val sessionId: String)
@Serializable data class DSHSessionOptionsResponse(
    val models: List<DSHModelOption> = emptyList(),
    val permissions: List<DSHPermissionOption> = emptyList(),
    val currentModel: DSHModel? = null,
    val currentPermission: String = "",
)
@Serializable data class SendDSHMessageRequest(
    val machineId: String,
    val sessionId: String,
    val text: String,
    val requestId: String,
    val model: DSHModel? = null,
    val permission: String = "",
    val attachments: List<AttachmentIn> = emptyList(),
    val steer: Boolean = false,
)
/** steered: it went into the turn that ran. */
@Serializable data class SendDSHMessageResponse(val requestId: String = "", val steered: Boolean = false)
@Serializable data class DSHSessionQueueRequest(val machineId: String, val sessionId: String)
/** action: DSH_QUEUE_ACTION_EDIT (its words become text), _SEND_NOW, _REMOVE. */
@Serializable data class UpdateDSHQueueRequest(val machineId: String, val sessionId: String, val itemId: String, val action: String, val text: String = "")
/** What the session has not taken yet, in the order it will; running: a turn of it runs in DSH Desktop now. */
@Serializable data class DSHSessionQueueResponse(val items: List<DSHQueuedMessage> = emptyList(), val running: Boolean = false)
/** from: as UserMessage's ("": typed in DSH); steering: it goes into the turn that runs; editable: only the owner's words, no files. */
@Serializable data class DSHQueuedMessage(
    val itemId: String = "",
    val text: String = "",
    val attachments: List<AttachmentInfo> = emptyList(),
    val from: String = "",
    val fromName: String = "",
    val requestId: String = "",
    val steering: Boolean = false,
    val editable: Boolean = false,
)
@Serializable data class InterruptDSHSessionRequest(val machineId: String, val sessionId: String)
@Serializable data class InterruptDSHSessionResponse(val interrupted: Boolean = false)
/** lost: its machine can't be reached, and the session is as last read (readAt): its state last known, nothing can be sent. */
@Serializable data class DSHSessionEntry(val machineId: String = "", val machineName: String = "", val session: DSHSession = DSHSession(), val lost: Boolean = false, val readAt: String = "")
@Serializable data class DSHUnreachable(val machineId: String = "", val machineName: String = "", val error: String = "")
@Serializable data class ListDSHSessionsResponse(val sessions: List<DSHSessionEntry> = emptyList(), val unreachable: List<DSHUnreachable> = emptyList(), val bridges: List<DSHBridgeEntry> = emptyList())
@Serializable data class ReadDSHSessionRequest(
    val machineId: String,
    val sessionId: String,
    @Serializable(with = Int64::class) val beforeSeq: Long = 0,
    @Serializable(with = Int64::class) val afterSeq: Long = 0,
    @EncodeDefault val limit: Int = 200,
    @EncodeDefault val view: String = "EVENT_VIEW_FULL",
)
@Serializable data class ReadDSHSessionResponse(val session: DSHSession = DSHSession(), val events: List<SessionEvent> = emptyList(), val hasMoreBefore: Boolean = false, val hasMoreAfter: Boolean = false)
/** A Claude Code session the Claude desktop app has on a machine, not started by Aide (aide.machine.v1.ClaudeSession). */
@Serializable data class ClaudeSession(
    val sessionId: String = "",
    val title: String = "",
    val cwd: String = "",
    val repo: String = "",
    val createdAt: String = "",
    val lastActivityAt: String = "",
    val archived: Boolean = false,
    val model: String = "",
    val status: String = "",
    val error: String = "",
)
@Serializable data class ClaudeSessionEntry(val machineId: String = "", val machineName: String = "", val session: ClaudeSession = ClaudeSession(), val lost: Boolean = false, val readAt: String = "")
@Serializable data class ClaudeIndexEntry(val machineId: String = "", val indexes: List<String> = emptyList())
@Serializable data class ListClaudeSessionsResponse(val sessions: List<ClaudeSessionEntry> = emptyList(), val unreachable: List<DSHUnreachable> = emptyList(), val indexes: List<ClaudeIndexEntry> = emptyList())
/** A file a session keeps (SessionService.ReadAttachment, 工单 #156): by its SHA-256, or a picture a reply showed by its path. */
@Serializable data class ReadAttachmentRequest(val sessionId: String, val sha256: String = "", val path: String = "")
/** data: the file's bytes, base64 as Connect's JSON gives them. */
@Serializable data class ReadAttachmentResponse(
    val name: String = "",
    val mediaType: String = "",
    @Serializable(with = Int64::class) val size: Long = 0,
    val sha256: String = "",
    val data: String = "",
)
/** afterSeq: what was written after that event only (工单 #251); with neither, the last page. */
@Serializable data class ReadClaudeSessionRequest(
    val machineId: String,
    val sessionId: String,
    @Serializable(with = Int64::class) val beforeSeq: Long = 0,
    @Serializable(with = Int64::class) val afterSeq: Long = 0,
    @EncodeDefault val limit: Int = 200,
    @EncodeDefault val view: String = "EVENT_VIEW_FULL",
)
@Serializable data class ReadClaudeSessionResponse(val session: ClaudeSession = ClaudeSession(), val events: List<SessionEvent> = emptyList(), val hasMoreBefore: Boolean = false, val hasMoreAfter: Boolean = false)
@Serializable data class ListSessionsRequest(@EncodeDefault val limit: Int = 50, val before: SessionCursor? = null, @EncodeDefault val view: String = "SESSION_VIEW_BASIC")
@Serializable data class ListSessionsResponse(val sessions: List<Session> = emptyList(), val next: SessionCursor? = null)


@Serializable data class DiffStat(val filesChanged: Int = 0, val insertions: Int = 0, val deletions: Int = 0)

/** aide.session.v1.Notice: what a machine sealed to this phone's notice key. */
@Serializable
data class Notice(
    val kind: String = "",
    val sessionId: String = "",
    val title: String = "",
    val grant: String = "",
    val agent: String = "",
    val project: String = "",
    val machine: String = "",
    val question: Question? = null,
    val failure: String = "",
    val failureMessage: String = "",
    val turn: Int = 0,
    val diffStat: DiffStat? = null,
    val roomId: String = "",
    val roomLine: String = "",
    /** A bot's page a tap opens, by its roster key (工单 #283: DSH's, its plugin out of date); the phone's own notices only. */
    val botKey: String = "",
    /** What it says, where the phone worked it out itself (工单 #283). */
    val line: String = "",
)

/** aide.session.v1.Attachment: a file sent with a message (工单 #91); data is its bytes, base64 as JSON carries bytes. */
@Serializable data class AttachmentIn(val name: String, val mediaType: String = "", val data: String)
@Serializable data class StartSessionBody(
    val idempotencyKey: String,
    val projectId: String,
    val agent: String,
    val prompt: String,
    val model: String = "",
    val effort: String = "",
    val mode: String = "",
    val attachments: List<AttachmentIn> = emptyList(),
    val acpAutoAllow: String = "",
    val autoWarmup: Boolean = false,
)
typealias StartSessionSpec = StartSessionBody

@Serializable data class SendMessageRequest(
    val sessionId: String,
    val text: String,
    val attachments: List<AttachmentIn> = emptyList(),
    val clientMessageId: String = "",
    @Serializable(with = Int64::class) val clientSeq: Long = 0,
    /** Into the running turn, or the next one (工单 #302): a SendMode. */
    val mode: String = SendMode.UNSPECIFIED,
)
object SendMode {
    const val UNSPECIFIED = "SEND_MODE_UNSPECIFIED"
    const val STEER = "SEND_MODE_STEER"
    const val QUEUE = "SEND_MODE_QUEUE"
}
@Serializable data class StartSessionRequest(val machineId: String, val session: StartSessionBody)

// Contacts (docs/personas.md): aide.identity.v1.Persona and LocalService's calls for them.

@Serializable
data class Persona(
    val personaId: String = "",
    val name: String = "",
    val icon: String = "",
    val color: String = "",
    val machineId: String = "",
    val projectId: String = "",
    val agent: String = "",
    val model: String = "",
    val effort: String = "",
    val mode: String = "",
    /** The session it talks in now; "" before its first message or once its presets changed. */
    val sessionId: String = "",
)

@Serializable data class ListPersonasResponse(val personas: List<Persona> = emptyList())
@Serializable data class SavePersonaRequest(val persona: Persona)
@Serializable data class SavePersonaResponse(val persona: Persona? = null)
@Serializable data class DeletePersonaRequest(val personaId: String)

// Rooms (ROOMS-DESIGN-2026-11-22, G2-a): the owner's conversation with a personal agent, kept on a host machine.
@Serializable data class RoomMember(val botKey: String = "", val address: String = "", val name: String = "", val agent: String = "", val projectId: String = "", val sessionId: String = "", val machineId: String = "")
// G2-b/c: rooms of several bots, run by hand (only those the owner names are woken) or as a round table.
@Serializable data class Room(
    val roomId: String = "", val name: String = "", val hostMachineId: String = "", val members: List<RoomMember> = emptyList(), val direct: Boolean = false,
    val mode: String = "", val maxRounds: Int = 0, val round: Int = 0, val run: String = "", val unread: Int = 0, val lastLine: String = "", val seenMessageId: String = "",
    val updatedAt: String = "",
    /** What the host last told the owner of it (工单 #69, #70), and when. */
    val notice: String = "", val noticeAt: String = "",
    /** Read-only shadow conversation aggregating 1:1 agent mailbox traffic (工单 #124). */
    val shadow: Boolean = false,
    /** Put away by the owner (工单 #202): off its bot's conversations, and not the one its page opens on. */
    val archived: Boolean = false,
    /** A direct conversation's own title (工单 #202): the owner's first message in it, worked out by its host; "" before. */
    val title: String = "",
    /** Room discussion mode extensions (#256). */
    val defaultSpeaker: String = "",
    val speakerOrder: List<String> = emptyList(),
    val parentRoomId: String = "",
    val topicTitle: String = "",
)
@Serializable data class RoomDelivery(val botKey: String = "", val state: String = "", val reason: String = "", val copyId: String = "", val reminded: Boolean = false, val untaken: Boolean = false)
@Serializable data class RoomMessage(
    val messageId: String = "", val roomId: String = "", val from: String = "", val fromName: String = "", val text: String = "", val at: String = "",
    val deliveries: List<RoomDelivery> = emptyList(), val inReplyTo: String = "", val mentions: List<String> = emptyList(), val round: Int = 0,
    @SerialName("final") val isFinal: Boolean = false, val finalSha256: String = "", val late: Boolean = false, val asks: List<String> = emptyList(), val system: Boolean = false,
    val toName: String = "", val subject: String = "", val lightChat: Boolean = false,
    /** A shadow letter's sender's own word of when it sent it (工单 #163); at is the post office's. */
    val claimedAt: String = "",
    /** Blind independent review flags (#256). */
    val hiddenBlind: Boolean = false,
    val blindRoundId: String = "",
    val blindSummary: Boolean = false,
    /** An external event an inbound webhook put in (工单 #281; from is "hook"): outside data, not the owner's words. */
    val hook: RoomHookEvent? = null,
)
@Serializable data class RoomHookEvent(val hookId: String = "", val hookName: String = "", val source: String = "", val event: String = "", val receiptId: String = "", val test: Boolean = false)
@Serializable data class OpenDirectRoomRequest(val clientId: String)
@Serializable data class OpenDirectRoomResponse(val room: Room? = null)
@Serializable data class ListRoomMessagesRequest(val machineId: String, val roomId: String, @EncodeDefault val limit: Int = 200)
/** unreachedMachineIds: a shadow conversation's, the owner's machines that keep a copy and did not answer (工单 #164). */
@Serializable data class ListRoomMessagesResponse(val room: Room? = null, val messages: List<RoomMessage> = emptyList(), val unreachedMachineIds: List<String> = emptyList())
// resendOf: the owner's earlier message sent again in its place (工单 #233); a machine from before it posts the text as a new one.
@Serializable data class PostRoomMessageRequest(val machineId: String, val roomId: String, val text: String, val idempotencyKey: String, val mentions: List<String> = emptyList(), val lightChat: Boolean = false, val resendOf: String = "")
@Serializable data class CreateRoomMember(val botKey: String, val projectId: String = "", val name: String = "")
@Serializable data class CreateRoomRequest(
    val name: String,
    val members: List<CreateRoomMember>,
    val mode: String,
    val maxRounds: Int,
    val defaultSpeaker: String = "",
    val speakerOrder: List<String> = emptyList(),
    val parentRoomId: String = "",
    val topicTitle: String = "",
    val hostMachineId: String = "",
)
// Whether the members picked for a room can be reached now, asked for real (工单 #159).
@Serializable data class CheckRoomMembersRequest(val members: List<CreateRoomMember>)
@Serializable data class RoomMemberCheck(val botKey: String = "", val problem: String = "", val detail: String = "", val lastSeen: String = "")
@Serializable data class CheckRoomMembersResponse(val members: List<RoomMemberCheck> = emptyList())
@Serializable data class RoomPatch(
    val roomId: String,
    val name: String? = null,
    val mode: String? = null,
    val maxRounds: Int? = null,
    val archived: Boolean? = null,
    val defaultSpeaker: String? = null,
    val speakerOrder: List<String> = emptyList(),
    val setSpeakerOrder: Boolean = false,
)
@Serializable data class UpdateRoomRequest(val machineId: String, val room: RoomPatch)
@Serializable data class RoomRef(val machineId: String, val roomId: String)
@Serializable data class RoomMessageRef(val machineId: String, val roomId: String, val messageId: String)

// Agent recheck (#217), kickoff pack (#209), auto-allow (#210), ignore (#216), fork (#206), rescue (#211), warmup (#214), Antigravity archive/stats/search (#207/#208).

@Serializable data class CheckAgentsRequest(
    val machineId: String = "",
    val rescanHidden: Boolean = false,
    val onPurpose: Boolean = false,
    val agent: String = "",
)

@Serializable data class SetAgentKickoffPackRequest(val machineId: String, val agent: String, val enabled: Boolean = false)

@Serializable data class SetProjectAutoAllowRequest(val machineId: String, val projectId: String, val acpAutoAllow: String = "")
/** Projects of one machine that are the same folder folded into keepProjectId (工单 #297). */
@Serializable data class MergeProjectsRequest(val machineId: String, val keepProjectId: String, val dropProjectIds: List<String>)
@Serializable data class SetSessionAutoAllowRequest(val sessionId: String, val acpAutoAllow: String = "")

@Serializable data class GetProjectIgnoreRequest(val machineId: String, val projectId: String)
@Serializable data class GetProjectIgnoreResponse(val projectId: String = "", val path: String = "", val exists: Boolean = false, val content: String = "")
@Serializable data class SetProjectIgnoreRequest(val machineId: String, val projectId: String, val content: String = "")
@Serializable data class SetProjectIgnoreResponse(val path: String = "", val exists: Boolean = false)

/** aide.session.v1.PreviewRollbackRequest (工单 #310): to before the message of event messageSeq. */
@Serializable data class PreviewRollbackRequest(val sessionId: String, val messageSeq: Long)

/** aide.session.v1.RollbackFile: change, what the rollback does to it; uncommitted, no snapshot holds what is lost of it; inTheWay, it is where the rollback puts a file back. */
@Serializable data class RollbackFile(val path: String = "", val change: String = "", val uncommitted: Boolean = false, val inTheWay: Boolean = false)

/**
 * aide.session.v1.RollbackPreview: what a rollback does to the worktree's files as they are. changed, tracked files;
 * removed, new ones a snapshot holds; newFiles, those none holds, kept unless their deletion is asked for. The lists
 * are capped, the counts are not. token goes back with the rollback, refused once a file changed.
 */
@Serializable data class RollbackPreview(
    val token: String = "",
    val turn: Int = 0,
    val changed: List<RollbackFile> = emptyList(),
    val changedCount: Int = 0,
    val uncommittedCount: Int = 0,
    val removed: List<RollbackFile> = emptyList(),
    val removedCount: Int = 0,
    val newFiles: List<RollbackFile> = emptyList(),
    val newCount: Int = 0,
    val inTheWayCount: Int = 0,
)

/** aide.local.v1.RollbackSessionRequest; previewToken "" with a machine that has no previews. */
@Serializable data class RollbackSessionRequest(val sessionId: String, val messageSeq: Long, val previewToken: String = "", val deleteNewFiles: Boolean = false)

@Serializable data class ForkSessionRequest(
    val sessionId: String,
    val turn: Int = 0,
    val prompt: String = "",
    val idempotencyKey: String = "",
    val title: String = "",
    val shareWorkspace: Boolean = false,
)

@Serializable data class RescueSessionRequest(
    val sessionId: String,
    val prompt: String = "",
    val model: String = "",
    val idempotencyKey: String = "",
    val title: String = "",
)

@Serializable data class WarmSessionCacheRequest(val sessionId: String)
@Serializable data class SetSessionAutoWarmupRequest(val sessionId: String, val autoWarmup: Boolean = false)
@Serializable data class GetSessionStatsRequest(val sessionId: String)

@Serializable data class ContextCategoryStat(
    val key: String = "",
    val label: String = "",
    @Serializable(with = Int64::class) val tokens: Long = 0,
    val estimated: Boolean = false,
)

@Serializable data class CompactionCheckpointStat(
    val stepIndex: Int = 0,
    val active: Boolean = false,
    @Serializable(with = Int64::class) val summaryTokensEst: Long = 0,
    val timestamp: String = "",
)

@Serializable data class AntigravityTurnStat(
    val turn: Int = 0,
    val stepIndex: Int = 0,
    val model: String = "",
    @Serializable(with = Int64::class) val uncachedInputTokens: Long = 0,
    @Serializable(with = Int64::class) val cacheReadTokens: Long = 0,
    @Serializable(with = Int64::class) val cacheWriteTokens: Long = 0,
    @Serializable(with = Int64::class) val outputTokens: Long = 0,
    @Serializable(with = Int64::class) val thinkingTokens: Long = 0,
    @Serializable(with = Int64::class) val contextTokens: Long = 0,
    val cacheHitPercent: Double = 0.0,
    @Serializable(with = Int64::class) val ttftMs: Long = 0,
    @Serializable(with = Int64::class) val streamingMs: Long = 0,
    val tokensPerSecond: Double = 0.0,
    val costUsd: Double = 0.0,
    val cacheAnomaly: String = "",
    @Serializable(with = Int64::class) val gapMs: Long = 0,
    val timestamp: String = "",
)

@Serializable data class AntigravitySessionStats(
    val sessionId: String = "",
    val source: String = "",
    val model: String = "",
    @Serializable(with = Int64::class) val contextUsedTokens: Long = 0,
    @Serializable(with = Int64::class) val contextMaxTokens: Long = 0,
    val contextCategories: List<ContextCategoryStat> = emptyList(),
    @Serializable(with = Int64::class) val uncachedInputTokens: Long = 0,
    @Serializable(with = Int64::class) val cacheReadTokens: Long = 0,
    @Serializable(with = Int64::class) val cacheWriteTokens: Long = 0,
    @Serializable(with = Int64::class) val outputTokens: Long = 0,
    @Serializable(with = Int64::class) val thinkingTokens: Long = 0,
    val cacheHitPercent: Double = 0.0,
    val compactionCount: Int = 0,
    val compactions: List<CompactionCheckpointStat> = emptyList(),
    @Serializable(with = Int64::class) val avgTtftMs: Long = 0,
    val tokensPerSecond: Double = 0.0,
    val peakTokensPerSecond: Double = 0.0,
    val referenceCostUsd: Double = 0.0,
    val warmupCount: Int = 0,
    @Serializable(with = Int64::class) val warmupInputTokens: Long = 0,
    @Serializable(with = Int64::class) val warmupOutputTokens: Long = 0,
    val cacheAnomalyCount: Int = 0,
    val turns: List<AntigravityTurnStat> = emptyList(),
    val cacheStatus: SessionCacheStatus? = null,
)

@Serializable data class AntigravitySession(
    val sessionId: String = "",
    val title: String = "",
    val cwd: String = "",
    val createdAt: String = "",
    val lastActivityAt: String = "",
    val source: String = "",
    val error: String = "",
    val turns: Int = 0,
    val model: String = "",
    val toolCalls: Int = 0,
    val errorCount: Int = 0,
    val userTurns: Int = 0,
)

@Serializable data class AntigravitySessionEntry(
    val machineId: String = "",
    val machineName: String = "",
    val session: AntigravitySession = AntigravitySession(),
)

@Serializable data class AntigravityFolderEntry(val machineId: String = "", val folder: String = "")

@Serializable data class ListAntigravitySessionsRequest(val machineId: String = "")
@Serializable data class ListAntigravitySessionsResponse(
    val sessions: List<AntigravitySessionEntry> = emptyList(),
    val unreachable: List<DSHUnreachable> = emptyList(),
    val folders: List<AntigravityFolderEntry> = emptyList(),
)

@Serializable data class ReadAntigravitySessionRequest(
    val machineId: String,
    val sessionId: String,
    @Serializable(with = Int64::class) val afterSeq: Long = 0,
    @Serializable(with = Int64::class) val beforeSeq: Long = 0,
    @EncodeDefault val limit: Int = 200,
    @EncodeDefault val view: String = "EVENT_VIEW_FULL",
)

@Serializable data class ReadAntigravitySessionResponse(
    val session: AntigravitySession = AntigravitySession(),
    val events: List<SessionEvent> = emptyList(),
    val hasMoreBefore: Boolean = false,
    val hasMoreAfter: Boolean = false,
    val stats: AntigravitySessionStats? = null,
)

@Serializable data class SearchAntigravitySessionsRequest(
    val machineId: String = "",
    val query: String,
    @EncodeDefault val scope: String = "all",
    @EncodeDefault val limit: Int = 50,
)

@Serializable data class AntigravitySearchHit(
    val sessionId: String = "",
    val isAppSession: Boolean = false,
    val title: String = "",
    val turn: Int = 0,
    @Serializable(with = Int64::class) val eventSeq: Long = 0,
    val stepIndex: Int = 0,
    val kind: String = "",
    val snippet: String = "",
    val matchIndex: Int = 0,
    val matchLength: Int = 0,
    val timestamp: String = "",
    val cwd: String = "",
)

@Serializable data class AntigravitySearchHitEntry(
    val machineId: String = "",
    val machineName: String = "",
    val hit: AntigravitySearchHit = AntigravitySearchHit(),
)

@Serializable data class SearchAntigravitySessionsResponse(
    val hits: List<AntigravitySearchHitEntry> = emptyList(),
    val unreachable: List<DSHUnreachable> = emptyList(),
)

// Batch #255 / #258 / #263 models.
@Serializable data class GetDiffRequest(
    val sessionId: String,
    val turn: Int = 0,
    @Serializable(with = Int64::class) val offset: Long = 0,
)

@Serializable data class GetDiffResponse(
    val diff: String = "",
    val stat: DiffStat? = null,
    val truncated: Boolean = false,
    @Serializable(with = Int64::class) val nextOffset: Long = 0,
    val baseCommit: String = "",
    val headCommit: String = "",
    /** The repository an in-place session works in, whose changes these are (工单 #314); "" for a session's own worktree. */
    val repository: String = "",
    /** Others it edited files in, not shown. */
    val otherRepositories: List<String> = emptyList(),
)

@Serializable data class SessionCheckpoint(
    val turn: Int = 0,
    val prompt: String = "",
    val commit: String = "",
    val stat: DiffStat? = null,
    val at: String = "",
)

@Serializable data class ListSessionCheckpointsResponse(
    val checkpoints: List<SessionCheckpoint> = emptyList(),
)

@Serializable data class RestartSessionResponse(
    val session: Session? = null,
    val previousPid: Int = 0,
    val newPid: Int = 0,
)

@Serializable data class ForwardedInfo(
    val sourceSessionId: String = "",
    val sourceSessionTitle: String = "",
    val sourceMachineId: String = "",
    val sourceMachineName: String = "",
    @Serializable(with = Int64::class) val sourceEventSeq: Long = 0,
    val sourceAuthor: String = "",
    val expectReply: Boolean = false,
)

@Serializable data class ForwardSessionMessageRequest(
    val sourceSessionId: String,
    @Serializable(with = Int64::class) val sourceEventSeq: Long = 0,
    val text: String = "",
    val targetSessionId: String,
    val expectReply: Boolean = true,
    val includeAttachments: Boolean = true,
    val note: String = "",
)

@Serializable data class ForwardSessionMessageResponse(
    val targetSession: Session? = null,
    val forwardedText: String = "",
    val attachmentCount: Int = 0,
)
