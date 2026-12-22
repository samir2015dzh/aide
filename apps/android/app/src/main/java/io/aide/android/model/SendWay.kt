package io.aide.android.model

import io.aide.android.api.SendMode
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.api.SteerSupport
import kotlinx.serialization.Serializable

// Where a message sent while a turn runs goes (工单 #302), as packages/core/src/sessions.ts has it.

/** Into the running turn (插话), or the next one (排队). */
@Serializable
enum class SendWay { STEER, QUEUE }

/** The ways open now; why STEER is not among them: the agent never takes a message mid-turn, or the turn is another's. */
enum class SendWays { STEER, AGENT_CANNOT, OTHERS_TURN }

/**
 * The ways the owner's message can go while s's turn runs. Null when there is nothing to choose: no turn runs, it asks
 * (the message is the answer), or its machine does not know the choice and would not honour it.
 */
fun sendWays(s: Session): SendWays? = if (s.status != SessionStatus.RUNNING) null else when (s.steer) {
    SteerSupport.YES -> SendWays.STEER
    SteerSupport.AGENT_CANNOT -> SendWays.AGENT_CANNOT
    SteerSupport.OTHERS_TURN -> SendWays.OTHERS_TURN
    else -> null
}

/** The way as a request says it; one without a choice leaves it to the machine, as before there was one. */
fun sendMode(way: SendWay?): String = when (way) {
    SendWay.STEER -> SendMode.STEER
    SendWay.QUEUE -> SendMode.QUEUE
    null -> SendMode.UNSPECIFIED
}

/** The route of the message with this id while it waits for the next turn; "" when it does not wait. */
fun queuedRoute(s: Session, clientMessageId: String): String = s.queuedMessages.firstOrNull { clientMessageId in it.clientMessageIds }?.route.orEmpty()
