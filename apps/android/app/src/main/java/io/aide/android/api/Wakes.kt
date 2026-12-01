package io.aide.android.api

import kotlinx.serialization.Serializable

// Doorbells (docs/agent-names.md §7; 工单 #228, #229): the webhooks Aide's relay rings when messages wait for an
// agent, the ones its agents asked for and the owner hasn't approved yet, and how a ring went. LocalService's
// ListWakeRequests, ListWakes, OpenWakeLink and SetWake, as the desktop calls them.

@Serializable data class WakeProblem(val field: String = "", val code: String = "", val message: String = "")

@Serializable data class WakeRequest(
    val requestId: String = "",
    val clientId: String = "",
    val name: String = "",
    val url: String = "",
    val authorizationHint: String = "",
    val problems: List<WakeProblem> = emptyList(),
    val requestedAt: String = "",
    val expiresAt: String = "",
    val signingSecretHint: String = "",
)

@Serializable data class WakeRing(val at: String = "", val check: Boolean = false, val `as`: String = "", val status: Int = 0)

@Serializable data class Wake(
    val clientId: String = "",
    val name: String = "",
    val url: String = "",
    /** "on", "broken" or "failing". */
    val state: String = "",
    val reason: String = "",
    val lastRingAt: String = "",
    val lastStatus: Int = 0,
    val waiting: Int = 0,
    val recent: List<WakeRing> = emptyList(),
    val step: String = "",
    val failures: Int = 0,
)

@Serializable data class WakeCheck(val ok: Boolean = false, val status: Int = 0, val reason: String = "", val step: String = "", val target: String = "")

@Serializable data class ListWakeRequestsResponse(val requests: List<WakeRequest> = emptyList())
@Serializable data class ListWakesRequest(val clientId: String = "")
@Serializable data class ListWakesResponse(val wakes: List<Wake> = emptyList())
@Serializable data class OpenWakeLinkRequest(val code: String = "", val requestId: String = "")
@Serializable data class OpenWakeLinkResponse(
    val clientId: String = "",
    val name: String = "",
    val expiresAt: String = "",
    val url: String = "",
    val authorizationHint: String = "",
    val problems: List<WakeProblem> = emptyList(),
    val requestId: String = "",
    val signingSecretHint: String = "",
)
@Serializable data class SetWakeRequest(
    val clientId: String = "",
    val name: String = "",
    val code: String = "",
    val url: String = "",
    val authorization: String = "",
    val keep: Boolean = false,
    val requestId: String = "",
    val signingSecret: String = "",
)
@Serializable data class SetWakeResponse(val wake: Wake? = null, val check: WakeCheck? = null, val signingSecret: String = "")

suspend fun LocalApi.listWakeRequests(): ListWakeRequestsResponse = call("ListWakeRequests", Empty())

suspend fun LocalApi.listWakes(clientId: String = ""): ListWakesResponse = call("ListWakes", ListWakesRequest(clientId))

suspend fun LocalApi.openWakeLink(code: String = "", requestId: String = ""): OpenWakeLinkResponse =
    call("OpenWakeLink", OpenWakeLinkRequest(code, requestId))

/** Sets a doorbell up: the relay rings it once to check (up to its 5 s, retried), so this waits longer than most. */
suspend fun LocalApi.setWake(req: SetWakeRequest): SetWakeResponse = call("SetWake", req, timeoutSeconds = 60)

@Serializable data class CheckWakeRequest(val clientId: String = "", val name: String = "")
@Serializable data class CheckWakeResponse(val wake: Wake? = null, val check: WakeCheck? = null)

/** Rings a doorbell once more, from the relay: it says again whether it gets through. */
suspend fun LocalApi.checkWake(clientId: String, name: String): CheckWakeResponse =
    call("CheckWake", CheckWakeRequest(clientId, name), timeoutSeconds = 60)
