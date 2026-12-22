package io.aide.android.model

import io.aide.android.api.Machine
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus

// Rolling a session back to before a message (工单 #310), offered and worded as the desktop does (Chat.tsx,
// packages/core transcript.ts checkpoints).

/**
 * A rollback the owner may ask for: to before the message of event [seq], its durable id (the machine refuses once its
 * turn is no longer there); [to], the turn that is kept (0: the session's base), and [last], its last turn, word the
 * sheet; [prompt], that message's words, go back in the message box after.
 */
data class RollbackAsk(val seq: Long, val to: Int, val last: Int, val prompt: String)

/** Between turns, with a snapshot of each (not in place), by an agent that can go back; one the machine says nothing of may. */
fun canRollBack(s: Session, m: Machine?): Boolean =
    (s.status == SessionStatus.IDLE || s.status == SessionStatus.CRASHED) && s.workspace != "WORKSPACE_IN_PLACE" &&
        m?.status?.agents?.firstOrNull { it.name == s.agent }?.capabilities?.rollback ?: true

/** The messages the session can be rolled back to before, by their key: each turn's first, of the turns still there. */
fun rollbackAsks(items: List<Item>, last: Int): Map<String, RollbackAsk> {
    val out = LinkedHashMap<String, RollbackAsk>()
    var turn = 0
    for (it in items) when (it) {
        is Item.User -> if (it.turn > 0 && it.turn != turn) {
            turn = it.turn
            it.key.drop(1).toLongOrNull()?.let { seq -> out[it.key] = RollbackAsk(seq, turn - 1, last, it.text) }
        }
        is Item.Rollback -> {
            turn = it.turn
            out.values.removeAll { ask -> ask.to >= it.turn }
        }
        else -> {}
    }
    out.values.removeAll { it.to >= last }
    return out
}

/** A path as it is, a line break or another control character in it shown as its escape. */
fun visiblePath(path: String): String = buildString {
    for (c in path) when {
        c == '\n' -> append("\\n")
        c == '\r' -> append("\\r")
        c == '\t' -> append("\\t")
        c.isISOControl() -> append("\\u%04x".format(c.code))
        else -> append(c)
    }
}
