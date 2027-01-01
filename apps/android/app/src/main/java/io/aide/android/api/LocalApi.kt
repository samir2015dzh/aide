package io.aide.android.api

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import java.time.Instant

/**
 * LocalService (aide.local.v1) of the core in this app's process: the
 * only API the app uses, as on the iPhone.
 */
class LocalApi(port: Long, token: String) {
    val client = ConnectClient("http://127.0.0.1:$port", token, "aide.local.v1.LocalService")

    /** The answer decoded off the caller's (the UI's) thread; one that does not fit Res is an ApiError, as callers expect. */
    suspend inline fun <reified Req, reified Res> call(method: String, req: Req, timeoutSeconds: Long = 30): Res {
        val out = client.unary(method, ConnectClient.json.encodeToJsonElement(req), timeoutSeconds)
        return withContext(Dispatchers.Default) { decode<Res>(method, out) }
    }

    inline fun <reified Req, reified Res> stream(method: String, req: Req): Flow<Res> =
        client.stream(method, ConnectClient.json.encodeToJsonElement(req)) { decode<Res>(method, it) }

    inline fun <reified Res> decode(method: String, e: JsonElement): Res = try {
        ConnectClient.json.decodeFromJsonElement(e)
    } catch (x: SerializationException) {
        throw ApiError("internal", "unreadable answer to $method: ${x.message}")
    } catch (x: IllegalArgumentException) { // what a JSON element of the wrong kind throws
        throw ApiError("internal", "unreadable answer to $method: ${x.message}")
    }

    /** A call to which only the answer's raw JSON matters (Her's). */
    suspend inline fun <reified Req> raw(method: String, req: Req, timeoutSeconds: Long = 30): JsonElement =
        client.unary(method, ConnectClient.json.encodeToJsonElement(req), timeoutSeconds)

    suspend fun status(): GetStatusResponse = call("GetStatus", Empty())
    fun watch(): Flow<WatchResponse> = stream("Watch", Empty())

    // The account (docs/accounts.md). The server checks a password with
    // Argon2id, which takes a moment: these wait longer than the rest.

    /** Sets a new server up with the setup code it printed, and logs this phone in to it. */
    suspend fun setup(relayUrl: String, setupCode: String, account: String, password: String, label: String, platform: String = "android"): SetupResponse =
        call("Setup", SetupRequest(relayUrl, setupCode, account, password, label, platform), timeoutSeconds = 60)

    /** Logs this phone in to the owner's server: it is signed in at once. */
    suspend fun logIn(relayUrl: String, account: String, password: String, label: String, platform: String = "android"): LogInResponse =
        call("LogIn", LogInRequest(relayUrl, account, password, label, platform), timeoutSeconds = 60)

    suspend fun getLogin(): GetLoginResponse = call("GetLogin", Empty())

    suspend fun setLogin(req: SetLoginRequest): SetLoginResponse = call("SetLogin", req, timeoutSeconds = 60)

    suspend fun listDevices(): ListDevicesResponse = call("ListDevices", Empty())

    /** Signs another device out: it can no longer connect, and its own machine is removed. */
    suspend fun removeDevice(keyId: String, eraseHer: Boolean): RemoveDeviceResponse =
        call("RemoveDevice", RemoveDeviceRequest(keyId, eraseHer), timeoutSeconds = 60)

    /** Forgets the owner on this phone once it was signed out, so that it can log in again. */
    suspend fun leave() {
        call<Empty, JsonElement>("Leave", Empty())
    }

    /** Signs the current signed-out profile back in using its kept device key. */
    suspend fun signIn() {
        call<Empty, JsonElement>("SignIn", Empty(), timeoutSeconds = 60)
    }

    /** Switches to a fresh uninitialized profile so the user can log in to another account. */
    suspend fun addProfile() {
        call<Empty, JsonElement>("AddProfile", Empty())
    }

    suspend fun listDSHSessions(): ListDSHSessionsResponse = call("ListDSHSessions", Empty(), timeoutSeconds = 60)

    /** The Claude desktop app's Claude Code sessions on the owner's machines (docs/claude-sessions.md). */
    suspend fun listClaudeSessions(): ListClaudeSessionsResponse = call("ListClaudeSessions", Empty(), timeoutSeconds = 60)

    suspend fun readClaudeSession(machineId: String, sessionId: String, beforeSeq: Long = 0, afterSeq: Long = 0): ReadClaudeSessionResponse =
        call("ReadClaudeSession", ReadClaudeSessionRequest(machineId, sessionId, beforeSeq, afterSeq), timeoutSeconds = 60)

    suspend fun readAttachment(sessionId: String, sha256: String, path: String): ReadAttachmentResponse =
        call("ReadAttachment", ReadAttachmentRequest(sessionId, sha256, path), timeoutSeconds = 60)

    suspend fun readDSHSession(machineId: String, sessionId: String, beforeSeq: Long = 0, afterSeq: Long = 0): ReadDSHSessionResponse =
        call("ReadDSHSession", ReadDSHSessionRequest(machineId, sessionId, beforeSeq, afterSeq), timeoutSeconds = 60)

    /** Taking over a DSH session (docs/dsh-takeover.md). */
    suspend fun setDSHTakeover(machineId: String, sessionId: String, on: Boolean): SetDSHTakeoverResponse =
        call("SetDSHTakeover", SetDSHTakeoverRequest(machineId, sessionId, on), timeoutSeconds = 30)

    /** DSH has 25 s to take it, on the machine: more here, for the way there, and more still for the files on it. */
    suspend fun sendDSHMessage(
        machineId: String,
        sessionId: String,
        text: String,
        requestId: String,
        model: DSHModel? = null,
        permission: String = "",
        files: List<AttachmentIn> = emptyList(),
        steer: Boolean = false,
    ): SendDSHMessageResponse =
        call("SendDSHMessage", SendDSHMessageRequest(machineId, sessionId, text, requestId, model, permission, files, steer), timeoutSeconds = if (files.isEmpty()) 45 else 150)

    suspend fun dshSessionQueue(machineId: String, sessionId: String): DSHSessionQueueResponse =
        call("DSHSessionQueue", DSHSessionQueueRequest(machineId, sessionId), timeoutSeconds = 30)

    suspend fun updateDSHQueue(machineId: String, sessionId: String, itemId: String, action: String, text: String = ""): DSHSessionQueueResponse =
        call("UpdateDSHQueue", UpdateDSHQueueRequest(machineId, sessionId, itemId, action, text), timeoutSeconds = 45)

    suspend fun dshSessionOptions(machineId: String, sessionId: String): DSHSessionOptionsResponse =
        call("DSHSessionOptions", DSHSessionOptionsRequest(machineId, sessionId), timeoutSeconds = 30)

    suspend fun interruptDSHSession(machineId: String, sessionId: String): InterruptDSHSessionResponse =
        call("InterruptDSHSession", InterruptDSHSessionRequest(machineId, sessionId), timeoutSeconds = 30)

    /** The work over a range, counted by aided from what it holds (工单 #142). */
    suspend fun queryWork(req: QueryWorkRequest): QueryWorkResponse = call("QueryWork", req)

    suspend fun listSessions(before: SessionCursor? = null): ListSessionsResponse =
        call("ListSessions", ListSessionsRequest(before = before))

    fun sessionEvents(sessionId: String, afterSeq: Long): Flow<SessionEvent> =
        stream("StreamSessionEvents", StreamSessionEventsRequest(sessionId, afterSeq))

    /** The limit events just before beforeSeq, oldest first; the session's last ones with 0. */
    suspend fun listSessionEvents(sessionId: String, beforeSeq: Long, limit: Int): ListSessionEventsResponse =
        call("ListSessionEvents", ListSessionEventsRequest(sessionId, beforeSeq, limit))

    suspend fun answer(sessionId: String, questionId: String, answers: List<Answer>, decline: Boolean): Session? =
        call<AnswerQuestionRequest, AnswerQuestionResponse>("AnswerQuestion", AnswerQuestionRequest(sessionId, questionId, answers, decline)).session

    /** The owner opened the session's page (docs/session-states.md §7). */
    suspend fun markSeen(sessionId: String): Session? =
        call<MarkSessionSeenRequest, SessionResponse>("MarkSessionSeen", MarkSessionSeenRequest(sessionId, opened = true)).session

    /** Keeps the words being written to the session on its machine (工单 #296); "" once they went. */
    suspend fun setSessionDraft(sessionId: String, text: String): Session? =
        call<SetSessionDraftRequest, SessionResponse>("SetSessionDraft", SetSessionDraftRequest(sessionId, text)).session

    /** Marked read from a list, not opened (工单 #242's 全部标为已读): what finished well is seen, nothing else. */
    suspend fun markRead(sessionId: String): Session? =
        call<MarkSessionSeenRequest, SessionResponse>("MarkSessionSeen", MarkSessionSeenRequest(sessionId, read = true)).session

    /** Pins a session to the top of the lists, or unpins it (工单 #295), on its machine. */
    suspend fun setPinned(sessionId: String, pinned: Boolean): Session? =
        call<SetSessionPinnedRequest, SessionResponse>("SetSessionPinned", SetSessionPinnedRequest(sessionId, pinned)).session

    /** Puts away what its last turn left broken off, or brings it back (工单 #306); a machine older than that says unimplemented. */
    suspend fun setInterruptionDismissed(sessionId: String, dismissed: Boolean): Session? =
        call<SetInterruptionDismissedRequest, SessionResponse>("SetInterruptionDismissed", SetInterruptionDismissedRequest(sessionId, dismissed)).session

    /** Puts a session off until a time (稍后再看), or, null, takes that back; a machine older than that says unimplemented. */
    suspend fun setSessionLater(sessionId: String, until: Instant?): Session? =
        call<SetSessionLaterRequest, SessionResponse>("SetSessionLater", SetSessionLaterRequest(sessionId, until?.toString())).session

    suspend fun interrupt(sessionId: String): Session? =
        call<SessionIdRequest, SessionResponse>("InterruptSession", SessionIdRequest(sessionId)).session

    suspend fun interruptSession(sessionId: String): Session? = interrupt(sessionId)

    // Contacts (docs/personas.md), kept on the owner's server for every device.

    suspend fun listPersonas(): List<Persona> = call<Empty, ListPersonasResponse>("ListPersonas", Empty()).personas

    suspend fun savePersona(p: Persona): Persona? = call<SavePersonaRequest, SavePersonaResponse>("SavePersona", SavePersonaRequest(p)).persona

    suspend fun deletePersona(id: String) {
        call<DeletePersonaRequest, JsonElement>("DeletePersona", DeletePersonaRequest(id))
    }

    /** Starts a task: an agent on a machine, in one of its projects (工单 #41: no contact needed first). */
    suspend fun startSession(
        machineId: String,
        projectId: String,
        agent: String,
        prompt: String,
        key: String,
        model: String = "",
        effort: String = "",
        mode: String = "",
        files: List<AttachmentIn> = emptyList(),
        acpAutoAllow: String = "",
        autoWarmup: Boolean = false,
    ): Session? =
        call<StartSessionRequest, SessionResponse>(
            "StartSession",
            StartSessionRequest(machineId, StartSessionBody(key, projectId, agent, prompt, model, effort, mode, files, acpAutoAllow, autoWarmup)),
            timeoutSeconds = 120,
        ).session

    /** The owner's next message in a conversation (工单 #67 rule 1, #115 weak-network dedup). */
    suspend fun sendMessage(
        sessionId: String,
        text: String,
        files: List<AttachmentIn> = emptyList(),
        clientMessageId: String = "",
        clientSeq: Long = 0,
        mode: String = SendMode.UNSPECIFIED,
    ): Session? =
        call<SendMessageRequest, SessionResponse>(
            "SendMessage",
            SendMessageRequest(sessionId, text, files, clientMessageId, clientSeq, mode),
            timeoutSeconds = 120,
        ).session
    /** Archived on its machine: the one archive Aide and the agent's side share (工单 #67 rule 6). */
    suspend fun archive(sessionId: String, on: Boolean): Session? =
        call<SessionIdRequest, SessionResponse>(if (on) "ArchiveSession" else "UnarchiveSession", SessionIdRequest(sessionId)).session

    /** Its mode changed while it runs (工单 #170): from its next tool call, or its agent's next step; DSH says mode_fixed. */
    suspend fun setSessionMode(sessionId: String, mode: String): Session? =
        call<SetSessionModeRequest, SessionResponse>("SetSessionMode", SetSessionModeRequest(sessionId, mode)).session

    /** Its model and reasoning effort changed in place, in the same conversation (工单 #296): an ACP agent's that switches models within a session; others say model_fixed. */
    suspend fun setSessionModel(sessionId: String, model: String, effort: String): Session? =
        call<SetSessionModelRequest, SessionResponse>("SetSessionModel", SetSessionModelRequest(sessionId, model, effort)).session

    /** The machines a session can go on on (工单 #250), each checked through the relay. */
    suspend fun listContinueTargets(sessionId: String): ListContinueTargetsResponse =
        call("ListContinueTargets", ListContinueTargetsRequest(sessionId), timeoutSeconds = 60)

    /** Moves it there: its stages as they come, the last done with the new session; cancelled before then, both undo. */
    fun continueSessionOn(sessionId: String, machineId: String, interrupt: Boolean = false): Flow<ContinueSessionOnProgress> =
        stream("ContinueSessionOn", ContinueSessionOnRequest(sessionId, machineId, interrupt))

    suspend fun forkSession(
        sessionId: String,
        turn: Int = 0,
        prompt: String = "",
        idempotencyKey: String = java.util.UUID.randomUUID().toString(),
        title: String = "",
        shareWorkspace: Boolean = false,
    ): Session? =
        call<ForkSessionRequest, SessionResponse>(
            "ForkSession",
            ForkSessionRequest(sessionId, turn, prompt, idempotencyKey, title, shareWorkspace),
            timeoutSeconds = 120,
        ).session

    /** What rolling the session back to before that message does to its files (工单 #310). */
    suspend fun previewRollback(sessionId: String, messageSeq: Long): RollbackPreview =
        call("PreviewSessionRollback", PreviewRollbackRequest(sessionId, messageSeq), timeoutSeconds = 120)

    suspend fun rollbackSession(req: RollbackSessionRequest): Session? =
        call<RollbackSessionRequest, SessionResponse>("RollbackSession", req, timeoutSeconds = 120).session

    suspend fun rescueSession(
        sessionId: String,
        prompt: String = "",
        model: String = "",
        idempotencyKey: String = java.util.UUID.randomUUID().toString(),
        title: String = "",
    ): Session? =
        call<RescueSessionRequest, SessionResponse>(
            "RescueSession",
            RescueSessionRequest(sessionId, prompt, model, idempotencyKey, title),
            timeoutSeconds = 120,
        ).session

    suspend fun setSessionAutoAllow(sessionId: String, acpAutoAllow: String): Session? =
        call<SetSessionAutoAllowRequest, SessionResponse>("SetSessionAutoAllow", SetSessionAutoAllowRequest(sessionId, acpAutoAllow)).session

    suspend fun setProjectAutoAllow(machineId: String, projectId: String, acpAutoAllow: String) {
        call<SetProjectAutoAllowRequest, JsonElement>("SetProjectAutoAllow", SetProjectAutoAllowRequest(machineId, projectId, acpAutoAllow))
    }

    suspend fun mergeProjects(machineId: String, keepProjectId: String, dropProjectIds: List<String>) {
        call<MergeProjectsRequest, JsonElement>("MergeProjects", MergeProjectsRequest(machineId, keepProjectId, dropProjectIds))
    }

    suspend fun setAgentDefaults(machineId: String, defaults: AgentDefaults) {
        call<SetAgentDefaultsRequest, JsonElement>("SetAgentDefaults", SetAgentDefaultsRequest(machineId, defaults))
    }

    suspend fun setAgentQuotaWarmup(req: SetAgentQuotaWarmupRequest) {
        call<SetAgentQuotaWarmupRequest, JsonElement>("SetAgentQuotaWarmup", req)
    }

    /**
     * An agent's quota recovery policy on a machine (工单 #265), as its machine has it, every field; null when it gives
     * none for agent.
     */
    suspend fun quotaRecoveryPolicy(machineId: String, agent: String): JsonObject? {
        val ps = ((raw("GetQuotaRecoveryPolicy", GetQuotaRecoveryPolicyRequest(machineId, agent)) as? JsonObject)?.get("policies") as? JsonArray)
            ?.mapNotNull { it as? JsonObject }.orEmpty()
        return ps.firstOrNull { (it["agent"] as? JsonPrimitive)?.contentOrNull == agent } ?: ps.firstOrNull()
    }

    /** Sets an agent's whole quota recovery policy on a machine (工单 #265): the policy as its machine keeps it, or null if it said none. */
    suspend fun setQuotaRecoveryPolicy(machineId: String, policy: JsonObject): JsonObject? =
        (raw("SetQuotaRecoveryPolicy", SetQuotaRecoveryPolicyRequest(machineId, policy)) as? JsonObject)?.get("policy") as? JsonObject

    suspend fun setAgentKickoffPack(machineId: String, agent: String, enabled: Boolean) {
        call<SetAgentKickoffPackRequest, JsonElement>("SetAgentKickoffPack", SetAgentKickoffPackRequest(machineId, agent, enabled))
    }

    suspend fun warmSessionCache(sessionId: String): Session? =
        call<WarmSessionCacheRequest, SessionResponse>("WarmSessionCache", WarmSessionCacheRequest(sessionId), timeoutSeconds = 60).session

    suspend fun setSessionAutoWarmup(sessionId: String, autoWarmup: Boolean): Session? =
        call<SetSessionAutoWarmupRequest, SessionResponse>("SetSessionAutoWarmup", SetSessionAutoWarmupRequest(sessionId, autoWarmup)).session

    suspend fun getSessionStats(sessionId: String): AntigravitySessionStats =
        call("GetSessionStats", GetSessionStatsRequest(sessionId), timeoutSeconds = 60)

    suspend fun listAntigravitySessions(machineId: String = ""): ListAntigravitySessionsResponse =
        call("ListAntigravitySessions", ListAntigravitySessionsRequest(machineId), timeoutSeconds = 60)

    suspend fun readAntigravitySession(
        machineId: String,
        sessionId: String,
        beforeSeq: Long = 0,
        afterSeq: Long = 0,
        limit: Int = 200,
    ): ReadAntigravitySessionResponse =
        call(
            "ReadAntigravitySession",
            ReadAntigravitySessionRequest(machineId = machineId, sessionId = sessionId, afterSeq = afterSeq, beforeSeq = beforeSeq, limit = limit),
            timeoutSeconds = 60,
        )

    suspend fun searchAntigravitySessions(
        query: String,
        machineId: String = "",
        scope: String = "all",
        limit: Int = 50,
    ): SearchAntigravitySessionsResponse =
        call("SearchAntigravitySessions", SearchAntigravitySessionsRequest(machineId = machineId, query = query, scope = scope, limit = limit), timeoutSeconds = 60)

    suspend fun getProjectIgnore(machineId: String, projectId: String): GetProjectIgnoreResponse =
        call("GetProjectIgnore", GetProjectIgnoreRequest(machineId, projectId))

    suspend fun setProjectIgnore(machineId: String, projectId: String, content: String): SetProjectIgnoreResponse =
        call("SetProjectIgnore", SetProjectIgnoreRequest(machineId, projectId, content))

    suspend fun deleteSession(sessionId: String) {
        call<SessionIdRequest, JsonElement>("DeleteSession", SessionIdRequest(sessionId))
    }

    /** Signs a coding agent in on a machine, in a browser that opens there (工单 #51), or stops it. */
    suspend fun startAgentLogin(machineId: String, agent: String, cancel: Boolean, code: String = "", relogin: Boolean = false): AgentLogin? =
        call<StartAgentLoginRequest, StartAgentLoginResponse>("StartMachineAgentLogin", StartAgentLoginRequest(machineId, agent, cancel, code, relogin), timeoutSeconds = 60).login

    suspend fun checkAgents(
        machineId: String = "",
        rescanHidden: Boolean = false,
        onPurpose: Boolean = true,
        agent: String = "",
    ) {
        call<CheckAgentsRequest, JsonElement>(
            "CheckAgents",
            CheckAgentsRequest(machineId = machineId, rescanHidden = rescanHidden, onPurpose = onPurpose, agent = agent),
            timeoutSeconds = 60,
        )
    }

    suspend fun openDirectRoom(clientId: String): OpenDirectRoomResponse = call("OpenDirectRoom", OpenDirectRoomRequest(clientId))
    suspend fun listRoomMessages(machineId: String, roomId: String): ListRoomMessagesResponse = call("ListRoomMessages", ListRoomMessagesRequest(machineId, roomId))
    suspend fun postRoomMessage(machineId: String, roomId: String, text: String, key: String, mentions: List<String> = emptyList(), lightChat: Boolean = false): RoomMessage = call("PostRoomMessage", PostRoomMessageRequest(machineId, roomId, text, key, mentions, lightChat))
    suspend fun createRoom(req: CreateRoomRequest): Room = call("CreateRoom", req)
    /** Each member's machine checks it again (its coding agents are run): longer than a call's usual wait. */
    suspend fun checkRoomMembers(members: List<CreateRoomMember>): CheckRoomMembersResponse = call("CheckRoomMembers", CheckRoomMembersRequest(members), timeoutSeconds = 60)
    suspend fun updateRoom(machineId: String, patch: RoomPatch): Room = call("UpdateRoom", UpdateRoomRequest(machineId, patch))
    suspend fun stopRoom(machineId: String, roomId: String): Room = call("StopRoom", RoomRef(machineId, roomId))
    suspend fun markRoomSeen(machineId: String, roomId: String): Room = call("MarkRoomSeen", RoomRef(machineId, roomId))
    /** What waits at the post office for a room's away host, by room (工单 #74): personal agents' replies too. */
    suspend fun listRoomWaiting(machineId: String): ListRoomWaitingResponse = call("ListRoomWaiting", ListRoomWaitingRequest(machineId))
    suspend fun deleteRoom(machineId: String, roomId: String) {
        call<RoomRef, JsonElement>("DeleteRoom", RoomRef(machineId, roomId))
    }
    /** The owner's message sent again in its place (工单 #233): the same message back, delivered or failed anew. */
    suspend fun resendRoomMessage(machineId: String, roomId: String, m: RoomMessage, key: String): RoomMessage =
        call("PostRoomMessage", PostRoomMessageRequest(machineId, roomId, m.text, key, m.mentions, m.lightChat, resendOf = m.messageId))
    /** The owner's message that reached nobody, taken back (工单 #233). */
    suspend fun deleteRoomMessage(machineId: String, roomId: String, messageId: String) {
        call<RoomMessageRef, JsonElement>("DeleteRoomMessage", RoomMessageRef(machineId, roomId, messageId))
    }

    /** Hands installing the DSH bridge plugin to DSH on the machine (工单 #59). */
    suspend fun installDSHBridge(machineId: String): InstallDSHBridgeResponse =
        call("InstallDSHBridge", MachineIdRequest(machineId), timeoutSeconds = 60)

    /** Runs a built-in agent's CLI updater on machineId (工单 #178): up to ten minutes, then its re-check. */
    suspend fun updateAgent(machineId: String, name: String): UpdateAgentResponse =
        call("UpdateMachineAgent", UpdateMachineAgentRequest(machineId, name), timeoutSeconds = 700)

    /** Updates Aide on machineId to the latest release (工单 #250): its download and check, up to ten minutes. */
    suspend fun updateMachine(machineId: String, now: Boolean): UpdateMachineResponse =
        call("UpdateMachine", UpdateMachineRequest(machineId, now), timeoutSeconds = 700)

    suspend fun setAgentCategory(machineId: String, agent: String, category: String) {
        call<SetAgentCategoryRequest, JsonElement>("SetAgentCategory", SetAgentCategoryRequest(machineId, agent, category))
    }

    suspend fun setAgentHidden(machineId: String, agent: String, hidden: Boolean) {
        call<SetAgentHiddenRequest, JsonElement>("SetAgentHidden", SetAgentHiddenRequest(machineId, agent, hidden))
    }

    suspend fun setAgentPaused(machineId: String, agent: String, paused: Boolean, resumeAt: String? = null) {
        call<SetAgentPausedRequest, JsonElement>("SetAgentPaused", SetAgentPausedRequest(machineId, agent, paused, resumeAt))
    }

    /** Revokes an agent's grant: it is disconnected, and the server forgets it (工单 #82). The machines hear of it too. */
    suspend fun revokeClient(grantId: String) {
        call<RevokeClientRequest, JsonElement>("RevokeClient", RevokeClientRequest(grantId), timeoutSeconds = 60)
    }

    /** Session diff and checkpoints for read-only step-by-file review (#255). */
    suspend fun getDiff(sessionId: String, turn: Int = 0, offset: Long = 0): GetDiffResponse =
        call("GetDiff", GetDiffRequest(sessionId, turn, offset), timeoutSeconds = 60)

    suspend fun listSessionCheckpoints(sessionId: String): ListSessionCheckpointsResponse =
        call("ListSessionCheckpoints", SessionIdRequest(sessionId), timeoutSeconds = 30)

    /** Room discussion controls (#256): pause/resume roundtable and reveal blind review. */
    suspend fun pauseRoom(machineId: String, roomId: String): Room = call("PauseRoom", RoomRef(machineId, roomId))
    suspend fun resumeRoom(machineId: String, roomId: String): Room = call("ResumeRoom", RoomRef(machineId, roomId))
    suspend fun revealIndependentRound(machineId: String, roomId: String): Room = call("RevealIndependentRound", RoomRef(machineId, roomId))

    /** In-place engine process restart preserving history and draft (#258). */
    suspend fun restartSession(sessionId: String): RestartSessionResponse =
        call("RestartSession", SessionIdRequest(sessionId), timeoutSeconds = 60)

    /** Cross-machine session message + attachment forwarding over relay (#263). */
    suspend fun forwardSessionMessage(req: ForwardSessionMessageRequest): ForwardSessionMessageResponse =
        call("ForwardSessionMessage", req, timeoutSeconds = 60)
}
