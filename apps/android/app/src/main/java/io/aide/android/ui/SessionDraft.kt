package io.aide.android.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import io.aide.android.api.Session
import io.aide.android.model.AppModel
import io.aide.android.model.DRAFT_SYNC_DELAY_MS
import io.aide.android.model.DraftCopy
import io.aide.android.model.draftCopy
import io.aide.android.model.draftToWrite
import io.aide.android.model.followDraft
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * The words in a session's box, followed across the owner's devices (工单 #296, as the desktop's followDraft.ts): kept
 * here as before (rememberSaveable by session), and on the session's machine a moment after the typing stops; a later
 * copy another device wrote comes into the box (show) unless this one has words of its own not yet written
 * (model/Drafts.kt followDraft). A machine that keeps no drafts leaves them on the phone, as before.
 */
@Composable
internal fun FollowSessionDraft(model: AppModel, s: Session, text: String, show: (String) -> Unit) {
    // The machine's copy this phone last wrote or took, kept with the box's words.
    var baseText by rememberSaveable(s.sessionId) { mutableStateOf<String?>(null) }
    var baseAt by rememberSaveable(s.sessionId) { mutableLongStateOf(0L) }
    fun base() = baseText?.let { DraftCopy(it, baseAt) }
    val now by rememberUpdatedState(text)
    val remote = draftCopy(s.draft)
    LaunchedEffect(s.sessionId, remote) {
        val f = followDraft(now, base(), remote)
        f.base?.let { baseText = it.text; baseAt = it.at }
        f.show?.let(show)
    }
    LaunchedEffect(s.sessionId, text) {
        if (!draftToWrite(text, base())) return@LaunchedEffect
        delay(DRAFT_SYNC_DELAY_MS)
        val kept = draftCopy(model.setSessionDraft(s.sessionId, text)?.draft) ?: return@LaunchedEffect
        baseText = text
        baseAt = if (kept.text == text) kept.at else 0L
    }
    // Leaving the page with words not yet written: they go now, on the app's own scope.
    val sid = s.sessionId
    DisposableEffect(sid) {
        onDispose {
            val left = now
            if (draftToWrite(left, base())) model.scope.launch { model.setSessionDraft(sid, left) }
        }
    }
}
