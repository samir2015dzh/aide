package io.aide.android.model

import android.graphics.BitmapFactory
import android.util.Base64
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import io.aide.android.api.ReadAttachmentResponse
import io.aide.android.api.Session
import io.aide.android.api.SessionStatus
import io.aide.android.ui.t
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext

// What goes with a message (工单 #91), as the desktop's (packages/core attachments.ts): images, audio and any other
// file. The machine takes at most 20 files and 32 MiB per message, saves each beside the session and lists its path in
// the message; PNG, JPEG, GIF and WebP up to 3.5 MiB are also shown to the agent as images. What does not fit is said,
// by kind and name, before anything is sent.

const val MAX_ATTACHMENTS = 20
const val MAX_ATTACHMENT_BYTES = 32L shl 20
const val MAX_INLINE_IMAGE = 3584L shl 10
private val inlineImages = setOf("image/png", "image/jpeg", "image/gif", "image/webp")
private val audioExt = Regex("""\.(mp3|wav|m4a|aac|ogg|oga|opus|flac|amr|wma|aiff?|caf|3gp)$""", RegexOption.IGNORE_CASE)
private val imageExt = Regex("""\.(png|jpe?g|gif|webp|heic|heif|bmp|tiff?|svg|avif)$""", RegexOption.IGNORE_CASE)

enum class AttachKind { IMAGE, AUDIO, FILE }

/** A file about to go with a message: what the phone knows of it before reading it. */
data class PendingFile(val name: String, val type: String, val size: Long)

fun attachKind(f: PendingFile): AttachKind = when {
    f.type.startsWith("image/") || (f.type.isEmpty() && imageExt.containsMatchIn(f.name)) -> AttachKind.IMAGE
    f.type.startsWith("audio/") || (f.type.isEmpty() && audioExt.containsMatchIn(f.name)) -> AttachKind.AUDIO
    else -> AttachKind.FILE
}

fun kindWord(k: AttachKind) = when (k) {
    AttachKind.IMAGE -> t("Image", "图片")
    AttachKind.AUDIO -> t("Audio", "音频")
    AttachKind.FILE -> t("File", "文件")
}

/** A size as people read it: 820 B, 12 KB, 3.4 MB. */
fun sizeText(n: Long): String = when {
    n >= 1L shl 20 -> String.format(java.util.Locale.ROOT, "%.1f", n / (1 shl 20).toDouble()).removeSuffix(".0") + " MB"
    n >= 1L shl 10 -> "${Math.round(n / 1024.0)} KB"
    else -> "$n B"
}

/**
 * How the agent gets it, when that is not what the owner might think (an image it is not shown as one). images: whether
 * the agent takes images (AgentCapabilities.images; unknown counts as yes): one that does not gets each as a file, said
 * before it is sent (工单 #240, as the desktop's).
 */
fun attachmentNote(f: PendingFile, images: Boolean = true): String = when {
    attachKind(f) != AttachKind.IMAGE || (images && f.type in inlineImages && f.size <= MAX_INLINE_IMAGE) -> ""
    !images -> t("This agent can’t look at pictures: it gets each as a file (read by its path), not the picture", "这个 Agent 不能直接看图片：图片会作为文件交给它（按路径读取），看不到画面")
    f.type in inlineImages -> t("Over 3.5 MB: it gets the file, not the picture to look at", "超过 3.5 MB：它会收到这个文件，但不会直接当图片看")
    else -> t("In this format it gets the file, not the picture to look at", "这种格式的图片：它会收到这个文件，但不会直接当图片看")
}

/** The notes of the files about to go, each once: shown under the box before sending (工单 #240). */
fun attachmentNotes(files: List<PendingFile>, images: Boolean = true): List<String> =
    files.map { attachmentNote(it, images) }.filter { it.isNotEmpty() }.distinct()

/** Which of the new files fit with those already there; why each other does not, in words naming its kind. */
fun <T> admitAttachments(have: List<T>, add: List<T>, of: (T) -> PendingFile): Pair<List<T>, List<String>> {
    val take = mutableListOf<T>()
    val refused = mutableListOf<String>()
    var count = have.size
    var bytes = have.sumOf { of(it).size }
    for (x in add) {
        val f = of(x)
        val kind = kindWord(attachKind(f))
        when {
            count >= MAX_ATTACHMENTS -> refused += t("$kind “${f.name}” was not added: a message takes at most $MAX_ATTACHMENTS attachments", "$kind「${f.name}」没加上：一条消息最多带 $MAX_ATTACHMENTS 个附件")
            bytes + f.size > MAX_ATTACHMENT_BYTES -> refused += t("$kind “${f.name}” was not added: a message’s attachments add up to 32 MB at most", "$kind「${f.name}」没加上：一条消息的附件合计最多 32 MB")
            else -> { take += x; count++; bytes += f.size }
        }
    }
    return take to refused
}

/**
 * A long paste goes as a text file (工单 #182, as the desktop's longPaste in packages/core attachments.ts): words of
 * more than 5000 characters pasted at once into a box that takes files become pasted-text.txt; up to 20000 they can be
 * put back as words. A box that does not take files keeps every paste as words.
 */
const val PASTE_FILE_OVER = 5000
const val PASTE_TEXT_MAX = 20000
const val PASTED_NAME = "pasted-text.txt"
const val PASTED_TYPE = "text/plain"

/** Whether words pasted at once go as a file. */
fun longPaste(text: String): Boolean = text.length > PASTE_FILE_OVER

/** Whether a pasted file can still be put back as words (not too long for the box). */
fun pastedAsText(text: String): Boolean = text.length <= PASTE_TEXT_MAX

/** The box's words with the pasted words put back at their end, on a line of their own. */
fun withPasted(value: String, text: String): String =
    if (value.isEmpty() || value.endsWith("\n")) value + text else "$value\n$text"

/**
 * The name for words pasted as a file, given the files there (name, and the words of those that were pastes):
 * pasted-text.txt, then pasted-text-2.txt and on for other words; null when the same words are already there.
 */
fun pastedFileName(have: List<Pair<String, String?>>, text: String): String? {
    if (have.any { it.second == text }) return null
    val names = have.map { it.first }.toSet()
    var n = 1
    while (true) {
        val name = if (n == 1) PASTED_NAME else PASTED_NAME.removeSuffix(".txt") + "-$n.txt"
        if (name !in names) return name
        n++
    }
}

/** A long paste found in an edit of the box: the words that stay in it, and the words pasted. */
data class LongPaste(val rest: String, val text: String)

/**
 * Whether going from old to new words pasted more than 5000 characters at once (the field gives only its new words):
 * what was put in is what lies between the words both share at their start and at their end. Typing and deleting put
 * in a character or none, so never count; a paste over a selection replaces it, and the selection is gone from rest.
 */
fun longPasteIn(old: String, new: String): LongPaste? {
    if (new.length <= PASTE_FILE_OVER) return null
    val most = minOf(old.length, new.length)
    var start = 0
    while (start < most && old[start] == new[start]) start++
    var end = 0
    while (end < most - start && old[old.length - 1 - end] == new[new.length - 1 - end]) end++
    val put = new.substring(start, new.length - end)
    if (!longPaste(put)) return null
    return LongPaste(new.substring(0, start) + new.substring(new.length - end), put)
}

/** A project's sessions, as the session page's switcher shows them (工单 #90). */
data class ProjectSessions(val projectId: String, val sessions: List<Session>)

/**
 * The sessions beside an open one (工单 #90, as the desktop's sessionsByProject): the same coding agent's on the same
 * machine, by project — the project with the latest activity first, each newest first — archived ones left out but the
 * open one.
 */
fun sessionsByProject(open: Session, sessions: Collection<Session>): List<ProjectSessions> {
    val by = linkedMapOf<String, MutableList<Session>>()
    for (s in sessions) {
        if (s.machineId != open.machineId || s.agent != open.agent) continue
        if (s.status == SessionStatus.ARCHIVED && s.sessionId != open.sessionId) continue
        by.getOrPut(s.projectId) { mutableListOf() } += s
    }
    if (open.projectId !in by) by[open.projectId] = mutableListOf(open)
    return by.map { (p, list) -> ProjectSessions(p, list.sortedByDescending { instant(it.updatedAt) }) }
        .sortedWith(compareByDescending<ProjectSessions> { instant(it.sessions.first().updatedAt) }.thenBy { it.projectId })
}

/**
 * Pictures of a session, by their SHA-256 (工单 #143, #156, #158): one this phone sent is here at once; any other
 * (sent from another device or before the app started, or shown by one of the agent's replies) the machine gives back
 * (ReadAttachment) when it is first drawn, and it stays while the app runs. A picture is kept at most [MAX_SIDE] pixels
 * a side, enough for its thumbnail and for it full screen.
 */
object SentPictures {
    private const val MOST = 60
    private const val MAX_SIDE = 1600
    /** The side of what a conversation draws in its rows (a 96dp thumbnail, a reply's picture at most 260dp wide). */
    private const val SMALL_SIDE = 640
    // Pictures are kept by the memory they take, not only by how many (工单 #288): a few large ones never push the app
    // out of memory on a small phone. The full ones get an eighth of what the app may use, at most 64MB; the small ones
    // a third of that.
    private val budget: Long = (Runtime.getRuntime().maxMemory() / 8).coerceIn(8L shl 20, 64L shl 20)
    private val kept = LinkedHashMap<String, ImageBitmap>()
    private val small = LinkedHashMap<String, ImageBitmap>()
    private val thumbs = LinkedHashMap<String, ImageBitmap>()
    private val sizes = HashMap<String, Long>()
    private var keptBytes = 0L
    private var smallBytes = 0L
    /** At most this many are asked for at once, so that large ones never hold up a session's events on a slow link. */
    private val asking = Semaphore(3)
    @Volatile private var generation = 0

    private fun bytesOf(pic: ImageBitmap): Long = runCatching { pic.asAndroidBitmap().allocationByteCount.toLong() }.getOrDefault(pic.width.toLong() * pic.height * 4)

    fun sha256(bytes: ByteArray): String =
        java.security.MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    /** Keeps a 160px composer thumbnail without overwriting or blocking the full-size image cache. */
    @Synchronized fun keep(bytes: ByteArray, thumb: ImageBitmap) {
        val k = sha256(bytes)
        thumbs.remove(k)
        thumbs[k] = thumb
        if (k !in sizes) sizes[k] = bytes.size.toLong()
        while (thumbs.size > MOST) thumbs.keys.first().let { old ->
            thumbs.remove(old)
            if (old !in kept) sizes.remove(old)
        }
    }

    @Synchronized private fun keepFull(key: String, pic: ImageBitmap, size: Long) {
        kept.remove(key)?.let { keptBytes -= bytesOf(it) }
        kept[key] = pic
        keptBytes += bytesOf(pic)
        sizes[key] = size
        while (kept.size > 1 && (kept.size > MOST || keptBytes > budget)) kept.keys.first().let { old ->
            kept.remove(old)?.let { keptBytes -= bytesOf(it) }
            if (old !in thumbs) sizes.remove(old)
        }
    }

    /**
     * What a conversation's row draws of [full]: at most [SMALL_SIDE] pixels a side, made once (off the main thread,
     * by the caller) and kept by its memory; the full picture is drawn only full screen.
     */
    fun smallOf(key: String, full: ImageBitmap): ImageBitmap {
        synchronized(this) { small[key]?.let { small.remove(key); small[key] = it; return it } }
        val side = maxOf(full.width, full.height)
        val pic = if (side <= SMALL_SIDE) full else runCatching {
            val f = SMALL_SIDE.toFloat() / side
            android.graphics.Bitmap.createScaledBitmap(full.asAndroidBitmap(), (full.width * f).toInt().coerceAtLeast(1), (full.height * f).toInt().coerceAtLeast(1), true).asImageBitmap()
        }.getOrDefault(full)
        synchronized(this) {
            small.remove(key)?.let { smallBytes -= bytesOf(it) }
            small[key] = pic
            smallBytes += bytesOf(pic)
            while (small.size > 1 && smallBytes > budget / 3) small.keys.first().let { old -> small.remove(old)?.let { smallBytes -= bytesOf(it) } }
        }
        return pic
    }

    @Synchronized fun of(sha: String): ImageBitmap? = kept[sha] ?: thumbs[sha]

    @Synchronized fun ofFull(key: String): ImageBitmap? = kept[key]

    /** Forgets all cached images and thumbnails (signing out, switching accounts). */
    @Synchronized fun clear() {
        generation++
        kept.clear()
        small.clear()
        keptBytes = 0
        smallBytes = 0
        thumbs.clear()
        sizes.clear()
    }

    /** How large the file is, when it was fetched or sent here. */
    @Synchronized fun sizeOf(key: String): Long = sizes[key] ?: 0

    /** The key a picture is kept under: its SHA-256, else (one a reply showed that no turn kept yet) its session and path. */
    fun key(sessionId: String, sha: String, path: String) = sha.ifEmpty { "$sessionId\u0000$path" }

    /** A full-resolution picture of the session, fetched with read when not cached yet; null when the machine has none (or can't say). */
    suspend fun fetch(sessionId: String, sha: String, path: String, read: suspend (String, String, String) -> ReadAttachmentResponse?): ImageBitmap? {
        val key = key(sessionId, sha, path)
        ofFull(key)?.let { return it }
        val gen = generation
        return asking.withPermit {
            ofFull(key) ?: read(sessionId, sha, path)?.let { res ->
                withContext(Dispatchers.Default) {
                    if (generation != gen) return@withContext null
                    val bytes = runCatching { Base64.decode(res.data, Base64.DEFAULT) }.getOrNull() ?: return@withContext null
                    decode(bytes)?.also { pic ->
                        if (generation == gen) {
                            keepFull(key, pic, bytes.size.toLong())
                            if (sha.isEmpty() && res.sha256.isNotEmpty()) keepFull(res.sha256, pic, bytes.size.toLong())
                        }
                    }
                }
            }
        }
    }

    private fun decode(bytes: ByteArray): ImageBitmap? = runCatching {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        var sample = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= MAX_SIDE) sample *= 2
        val bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, BitmapFactory.Options().apply { inSampleSize = sample }) ?: return@runCatching null
        // Sampling halves only: what is still past MAX_SIDE (up to twice it) is scaled the rest of the way.
        val side = maxOf(bmp.width, bmp.height)
        if (side <= MAX_SIDE) bmp.asImageBitmap()
        else {
            val f = MAX_SIDE.toFloat() / side
            android.graphics.Bitmap.createScaledBitmap(bmp, (bmp.width * f).toInt().coerceAtLeast(1), (bmp.height * f).toInt().coerceAtLeast(1), true)
                .also { if (it !== bmp) bmp.recycle() }.asImageBitmap()
        }
    }.getOrNull()
}
