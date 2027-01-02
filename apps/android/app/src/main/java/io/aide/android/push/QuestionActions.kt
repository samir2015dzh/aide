package io.aide.android.push

import android.app.KeyguardManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import io.aide.android.AideApp
import io.aide.android.api.Answer
import io.aide.android.api.ConnectClient
import io.aide.android.api.Notice
import io.aide.android.api.Question
import io.aide.android.api.QuestionItem
import io.aide.android.ui.t
import kotlinx.coroutines.launch

// An agent's question answered from its notification: its options as buttons and 「回复」 for a typed answer, sent
// without opening the app, its process started for it when it was not running (AnswerReceiver).

/** Android shows three buttons at most. */
private const val MOST_ACTIONS = 3

/** What a question's notification offers: options by name, and whether it takes a typed answer; more: it has options no button shows. */
data class NoticeChoices(val item: QuestionItem, val options: List<String>, val typed: Boolean, val more: Boolean)

/**
 * A question of one item, a single choice or words; null for any other (several items, several choices, a secret): it is
 * answered on its page, where all of it shows.
 */
fun noticeChoices(q: Question): NoticeChoices? {
    val item = q.items.singleOrNull() ?: return null
    if (item.multiSelect || item.secret) return null
    val typed = item.allowOther || item.options.isEmpty()
    val labels = item.options.map { it.label }
    val all = labels.size + (if (typed) 1 else 0) <= MOST_ACTIONS
    return NoticeChoices(item, if (all) labels else labels.take(MOST_ACTIONS - 1), typed, more = !all)
}

/** Where a question's notification stands. */
sealed interface AnswerState {
    data object Asking : AnswerState
    /** answer: the option or the words on their way. */
    data class Sending(val answer: String) : AnswerState
    /** Answered elsewhere, timed out, or its turn ended. */
    data object Gone : AnswerState
    data class Failed(val why: String) : AnswerState
}

/** What the notification says of it, over the question while it can still be answered. */
fun answerWords(s: AnswerState, question: String): String = when (s) {
    AnswerState.Asking -> question
    is AnswerState.Sending -> t("Sending “${s.answer}”…", "正在发送「${s.answer}」…")
    AnswerState.Gone -> t("This question was already taken care of", "这个问题已经处理过了")
    is AnswerState.Failed -> t("Not sent: ${s.why}", "没发出去：${s.why}") + "\n" + question
}

/** The buttons of n's question; none for one answered on its page. */
internal fun answerActions(context: Context, n: Notice, open: PendingIntent): List<NotificationCompat.Action> {
    val c = n.question?.let(::noticeChoices) ?: return emptyList()
    fun send(at: Int, label: String) = PendingIntent.getBroadcast(
        context, notificationId(n.sessionId),
        Intent(context, AnswerReceiver::class.java)
            // Extras do not tell two intents apart: the question and the button do.
            .setData(Uri.Builder().scheme("aide-answer").authority(n.question.questionId).appendPath("$at").build())
            .putExtra(EXTRA_NOTICE, ConnectClient.json.encodeToString(Notice.serializer(), n))
            .putExtra(EXTRA_LABEL, label),
        // The system writes the typed words into it.
        PendingIntent.FLAG_UPDATE_CURRENT or if (label.isNotEmpty()) PendingIntent.FLAG_IMMUTABLE else if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0,
    )
    return buildList {
        // Android 12 and later ask a locked phone to be unlocked first; before, the receiver refuses.
        c.options.forEachIndexed { i, label -> add(NotificationCompat.Action.Builder(0, label, send(i, label)).setAuthenticationRequired(true).build()) }
        if (c.typed) add(
            NotificationCompat.Action.Builder(0, t("Reply", "回复"), send(MOST_ACTIONS, ""))
                .addRemoteInput(RemoteInput.Builder(TYPED).setLabel(t("Your answer", "你的回答")).build())
                .setAllowGeneratedReplies(false).setAuthenticationRequired(true).build(),
        ) else if (c.more) add(NotificationCompat.Action.Builder(0, t("More options", "更多选项"), open).setAuthenticationRequired(true).build())
    }
}

private const val EXTRA_NOTICE = "io.aide.notice"
private const val EXTRA_LABEL = "io.aide.label"
private const val TYPED = "io.aide.typed"

/** A button pressed on a question's notification: its question and the answer, or null with nothing typed. */
internal fun pressed(intent: Intent): Pair<Notice, Answer?>? {
    val n = intent.getStringExtra(EXTRA_NOTICE)?.let { runCatching { parseNotice(it) }.getOrNull() } ?: return null
    val item = n.question?.items?.singleOrNull() ?: return null
    val label = intent.getStringExtra(EXTRA_LABEL).orEmpty()
    val typed = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(TYPED)?.toString()?.trim().orEmpty()
    return n to when {
        label.isNotEmpty() -> Answer(item.id, selected = listOf(label))
        typed.isNotEmpty() -> Answer(item.id, text = typed)
        else -> null
    }
}

/** Sends the answer of a button pressed: the app's process, started for it if need be, connects and stays until it went. */
class AnswerReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val (n, answer) = pressed(intent) ?: return
        val locked = context.getSystemService(KeyguardManager::class.java)?.isDeviceLocked == true
        if (answer == null || locked) {
            Push.ask(context, n, if (locked) AnswerState.Failed(t("unlock the phone first", "先解锁手机")) else AnswerState.Asking, quiet = true)
            return
        }
        val model = (context.applicationContext as AideApp).model
        val pending = goAsync()
        model.scope.launch { try { model.answerNotice(n, answer) } finally { pending.finish() } }
    }
}
