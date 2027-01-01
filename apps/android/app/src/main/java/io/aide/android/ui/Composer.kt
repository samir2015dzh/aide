package io.aide.android.ui

import kotlinx.coroutines.withTimeoutOrNull
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.SnackbarDuration
import io.aide.android.model.Notice
import android.content.ActivityNotFoundException
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.speech.RecognizerIntent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.withStyle
import androidx.core.content.FileProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import io.aide.android.api.AgentStatus
import io.aide.android.api.AttachmentIn
import io.aide.android.api.Session
import io.aide.android.api.UsageWindow
import io.aide.android.model.AppModel
import io.aide.android.model.AttachKind
import io.aide.android.model.FeedTelemetry
import io.aide.android.model.MAX_ATTACHMENT_BYTES
import io.aide.android.model.PASTED_TYPE
import io.aide.android.model.PendingFile
import io.aide.android.model.SentPictures
import io.aide.android.model.admitAttachments
import io.aide.android.model.attachKind
import io.aide.android.model.attachmentNote
import io.aide.android.model.attachmentNotes
import io.aide.android.model.kindWord
import io.aide.android.model.longPasteIn
import io.aide.android.model.pastedAsText
import io.aide.android.model.pastedFileName
import io.aide.android.model.sizeText
import io.aide.android.model.withPasted
import io.aide.android.model.QuotaRings
import io.aide.android.model.QuotaTone
import io.aide.android.model.quotaRings
import io.aide.android.model.quotaTone
import io.aide.android.model.remainingPct
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.util.UUID

// The box to write in (工单 #92, as the desktop's, after Claude's input box; one for a session's page, a bot's page,
// a personal agent's conversation and a room): a rounded box with the line to write in, + at its foot on the left for
// what goes with the message — a photo taken now, pictures, files, audio, a recording (工单 #91) — and the page's own
// items, the microphone and the send button on the right; under it, on the right, the choices the message goes with,
// and on the left what became of the last message (工单 #61). Typing / lists the page's commands when it has some.

sealed interface ComposerState {
    data object Idle : ComposerState
    data object Sending : ComposerState
    data class Done(val text: String) : ComposerState
    data class Failed(val text: String, val retry: (() -> Unit)? = null) : ComposerState
}

data class PlusItem(val label: String, val enabled: Boolean = true, val run: () -> Unit)

/** A command typed after /: its name and what it does. */
data class SlashCommand(val name: String, val label: String, val run: () -> Unit)

/** A line over the box: why it can't send, or what the next message does. */
data class ComposerWhy(val text: String, val warn: Boolean = false, val action: Pair<String, () -> Unit>? = null)

/** A file about to go with the message, read when it was added; pasted: the words it was made of, for a long paste (工单 #182). */
class Draft(val name: String, val type: String, val bytes: ByteArray, val thumb: ImageBitmap? = null, val pasted: String? = null, val id: String = UUID.randomUUID().toString()) {
    val pending get() = PendingFile(name, type, bytes.size.toLong())
    val kind get() = attachKind(pending)
}

/** The files about to go with a message: the page sends them (wire) and clears them once sent. */
class Attachments {
    val files = mutableStateListOf<Draft>()
    /** Why some were not added, in words naming their kind (shown in the box until the next change). */
    var refused by mutableStateOf<List<String>>(emptyList())

    /** Why none can go with a message here now (工单 #315), "" when they can: said when one is picked, and none is taken. */
    var blocked by mutableStateOf("")

    fun add(more: List<Draft>) {
        if (blocked.isNotEmpty()) return refuse(blocked)
        val (take, refused) = admitAttachments(files, more) { it.pending }
        files += take
        this.refused = refused
    }
    /** Words pasted at once that go as a text file (工单 #182), each paste its own name; the same words pasted again go once. */
    fun addText(text: String) {
        val name = pastedFileName(files.map { it.name to it.pasted }, text) ?: return
        add(listOf(Draft(name, PASTED_TYPE, text.toByteArray(Charsets.UTF_8), pasted = text)))
    }
    fun refuse(why: String) { refused = listOf(why) }
    fun remove(d: Draft) { files.remove(d); refused = emptyList() }
    fun clear() { files.clear(); refused = emptyList() }
    suspend fun wire(): List<AttachmentIn> {
        val snap = files.toList()
        return withContext(Dispatchers.Default) {
            snap.map {
                it.thumb?.let { th -> SentPictures.keep(it.bytes, th) } // its bubble shows it (工单 #143)
                AttachmentIn(it.name, it.type, java.util.Base64.getEncoder().encodeToString(it.bytes))
            }
        }
    }
}

/**
 * The files picked in a box, kept outside the composition by an id the box saves (工单 #297 #41): a rotation or a switch
 * to dark makes the page again, which finds them; the box gone for good (its page left, another conversation) drops
 * them. Their bytes are never in the saved state: they are kept in memory, and a copy in the app's own files, so a page
 * Android makes again after it ended Aide in the background (to free memory) has them too.
 */
@Composable
fun rememberAttachments(key: Any? = null): Attachments {
    val id = rememberSaveable(key) { UUID.randomUUID().toString() }
    val context = LocalContext.current
    val activity = context.findActivity()
    val dir = remember(context) { KeptAttachments.dir(context) }
    val a = remember(id) { KeptAttachments.of(id) }
    LaunchedEffect(id) {
        // Back from Android's ending Aide: the copy, before anything is written over it; then each change copied.
        if (a.files.isEmpty()) {
            val back = withContext(Dispatchers.IO) { KeptAttachments.read(dir, id) }
            if (a.files.isEmpty() && back.isNotEmpty()) a.files.addAll(back)
        }
        snapshotFlow { a.files.toList() }.collect { now -> withContext(Dispatchers.IO) { KeptAttachments.write(dir, id, now) } }
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(id) {
        // Made again: for a configuration change, or the page ended with Aide in the background by Android, not by
        // the owner (destroyed, not finishing). Left otherwise: its page, or the app, closed.
        onDispose {
            val remade = activity?.isChangingConfigurations == true ||
                (lifecycle.currentState == Lifecycle.State.DESTROYED && activity?.isFinishing == false)
            KeptAttachments.left(id, remade, dir)
        }
    }
    return a
}

/** The boxes' picked files, by the id each box saves (rememberAttachments), and their copies on this phone. */
internal object KeptAttachments {
    private val kept = mutableMapOf<String, Attachments>()
    /** A copy not touched in this long is a box no page will come back to (Aide closed from the recent apps). */
    private const val STALE_MS = 24 * 60 * 60 * 1000L
    private val swept = java.util.concurrent.atomic.AtomicBoolean(false)

    fun of(id: String): Attachments = kept.getOrPut(id) { Attachments() }

    /** A box gone: its files are kept only while its page is made again (remade), and dropped when it is left. */
    fun left(id: String, remade: Boolean, dir: File? = null) {
        if (remade) return
        kept.remove(id)
        synchronized(gone) { gone += id }
        dir?.let { File(it, id).deleteRecursively() }
    }

    /** The boxes left: a copy being written as one was left is not kept (write). */
    private val gone = mutableSetOf<String>()

    /** Where the copies are, the old ones cleared away once. */
    fun dir(context: Context): File {
        val d = File(context.noBackupFilesDir, "kept-attachments")
        if (swept.compareAndSet(false, true)) sweep(d, System.currentTimeMillis())
        return d
    }

    internal fun sweep(dir: File, now: Long) {
        dir.listFiles()?.forEach { box -> if (now - box.lastModified() > STALE_MS) box.deleteRecursively() }
    }

    /** The box's files as copied: each file's bytes by its id, and their list in order. */
    fun write(dir: File, id: String, files: List<Draft>) {
        val box = File(dir, id)
        if (files.isEmpty() || synchronized(gone) { id in gone }) {
            box.deleteRecursively()
            return
        }
        runCatching {
            box.mkdirs()
            val list = org.json.JSONArray()
            for (f in files) {
                val bin = File(box, f.id + ".bin")
                if (!bin.exists() || bin.length() != f.bytes.size.toLong()) {
                    val tmp = File(box, f.id + ".tmp")
                    tmp.writeBytes(f.bytes)
                    tmp.renameTo(bin)
                }
                list.put(org.json.JSONObject().put("id", f.id).put("name", f.name).put("type", f.type).put("pasted", f.pasted != null))
            }
            val tmp = File(box, "list.tmp")
            tmp.writeText(list.toString())
            tmp.renameTo(File(box, "list.json"))
            val ids = files.map { it.id + ".bin" }.toSet() + "list.json"
            box.listFiles()?.filter { it.name !in ids }?.forEach { it.delete() }
            box.setLastModified(System.currentTimeMillis())
        }
    }

    /** The box's files as last copied (none when there is no copy, or it cannot be read whole). */
    fun read(dir: File, id: String): List<Draft> = runCatching {
        val box = File(dir, id)
        val list = File(box, "list.json").takeIf { it.isFile } ?: return emptyList()
        val a = org.json.JSONArray(list.readText())
        (0 until a.length()).map { i ->
            val o = a.getJSONObject(i)
            val fid = o.getString("id")
            val bytes = File(box, "$fid.bin").readBytes()
            val name = o.getString("name")
            val type = o.getString("type")
            val pasted = if (o.optBoolean("pasted")) String(bytes, Charsets.UTF_8) else null
            val thumb = if (attachKind(PendingFile(name, type, bytes.size.toLong())) == AttachKind.IMAGE) thumbOf(bytes) else null
            Draft(name, type, bytes, thumb, pasted, fid)
        }
    }.getOrDefault(emptyList())
}

/** The activity a composition shows in, under any wrapper of its context. */
internal tailrec fun Context.findActivity(): android.app.Activity? = when (this) {
    is android.app.Activity -> this
    is android.content.ContextWrapper -> baseContext.findActivity()
    else -> null
}

/**
 * A box's words once a send that took sent went (工单 #297 #43): what was sent taken off their start, what was written
 * meanwhile kept; words changed otherwise (a part sent deleted) left as they are.
 */
fun afterSend(now: String, sent: String): String = if (now.startsWith(sent)) now.removePrefix(sent).trimStart() else now

/**
 * The id a message or a task goes out with: the same one while it is tried again, so that what did arrive, its answer
 * lost on the way, is not taken twice (the machine tells by it). Something else written is something new: under the old
 * id it would be taken for what had arrived, and lost.
 */
class SendKey(private var key: String = "", private var written: List<String> = emptyList()) {
    fun of(vararg what: String): String {
        if (key.isEmpty() || written != what.asList()) {
            key = UUID.randomUUID().toString()
            written = what.asList()
        }
        return key
    }

    /** It was taken: the same words next time are a new message. */
    fun taken() { key = "" }

    companion object {
        val Saver = listSaver<SendKey, String>({ listOf(it.key) + it.written }, { SendKey(it.first(), it.drop(1)) })
    }
}

/** A composer's SendKey, kept as its words are. */
@Composable
fun rememberSendKey(vararg inputs: Any?): SendKey = rememberSaveable(*inputs, saver = SendKey.Saver) { SendKey() }

/** What the phone knows of a picked file before reading it. */
private fun metaOf(cr: ContentResolver, uri: Uri): PendingFile {
    var name = uri.lastPathSegment?.substringAfterLast('/') ?: "file"
    var size = -1L
    val type = runCatching { cr.getType(uri).orEmpty() }.getOrDefault("")
    runCatching {
        cr.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                c.getString(0)?.let { name = it }
                if (!c.isNull(1)) size = c.getLong(1)
            }
        }
    }
    return PendingFile(name, type, size)
}

/** Reads at most [maxBytes] from [stream]; returns null if the stream exceeds the limit. */
private fun readBounded(stream: InputStream, maxBytes: Long): ByteArray? {
    if (maxBytes < 0L) return null
    val out = ByteArrayOutputStream()
    val buf = ByteArray(16 * 1024)
    var total = 0L
    while (true) {
        val n = stream.read(buf)
        if (n < 0) break
        total += n
        if (total > maxBytes) return null
        out.write(buf, 0, n)
    }
    return out.toByteArray()
}

private fun thumbOf(bytes: ByteArray): ImageBitmap? = runCatching {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    var sample = 1
    while (maxOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= 160) sample *= 2
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, BitmapFactory.Options().apply { inSampleSize = sample })?.asImageBitmap()
}.getOrNull()

/** Reads what fits of the picked files (their sizes checked first, and bounded while reading) into a's list. */
private suspend fun addUris(context: Context, a: Attachments, uris: List<Uri>) {
    val cr = context.contentResolver
    val metas = withContext(Dispatchers.IO) { uris.map { it to metaOf(cr, it) } }
    val (take, initialRefused) = admitAttachments(a.files.map { null to it.pending }, metas.map { it.first to it.second }) { it.second }
    val existingBytes = a.files.sumOf { it.bytes.size.toLong() }
    val (drafts, readRefused) = withContext(Dispatchers.IO) {
        val kept = mutableListOf<Draft>()
        val extraRefused = mutableListOf<String>()
        var remaining = (MAX_ATTACHMENT_BYTES - existingBytes).coerceAtLeast(0L)
        for ((uri, f) in take) {
            val kind = kindWord(attachKind(f))
            val stream = runCatching { cr.openInputStream(uri!!) }.getOrNull()
            if (stream == null) {
                extraRefused += t("$kind “${f.name}” could not be read", "$kind「${f.name}」无法读取")
                continue
            }
            val read = runCatching { stream.use { readBounded(it, remaining) } }
            if (read.isFailure) {
                extraRefused += t("$kind “${f.name}” could not be read", "$kind「${f.name}」无法读取")
                continue
            }
            val bytes = read.getOrNull()
            if (bytes == null) {
                extraRefused += t("$kind “${f.name}” was not added: a message’s attachments add up to 32 MB at most", "$kind「${f.name}」没加上：一条消息的附件合计最多 32 MB")
                continue
            }
            remaining = (remaining - bytes.size.toLong()).coerceAtLeast(0L)
            kept += Draft(f.name, f.type, bytes, if (attachKind(f) == AttachKind.IMAGE) thumbOf(bytes) else null)
        }
        kept to extraRefused
    }
    a.add(drafts)
    val allRefused = initialRefused + readRefused
    if (allRefused.isNotEmpty()) a.refused = allRefused + a.refused
}

/** A photo just taken, subsampled before decoding and scaled to at most 2048 px on its long side as JPEG. */
private fun photoOf(file: File): Draft? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.path, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) {
        file.delete()
        return null
    }
    var sample = 1
    while (maxOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= 2048) sample *= 2
    val full = BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample })
    file.delete()
    if (full == null) return null
    val scale = minOf(1f, 2048f / maxOf(full.width, full.height))
    val bmp = if (scale < 1f) Bitmap.createScaledBitmap(full, (full.width * scale).toInt().coerceAtLeast(1), (full.height * scale).toInt().coerceAtLeast(1), true) else full
    val out = ByteArrayOutputStream()
    bmp.compress(Bitmap.CompressFormat.JPEG, 85, out)
    if (bmp !== full) bmp.recycle()
    full.recycle()
    val bytes = out.toByteArray()
    return Draft("photo-${System.currentTimeMillis() / 1000}.jpg", "image/jpeg", bytes, thumbOf(bytes))
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun Composer(
    value: String,
    onChange: (String) -> Unit,
    onSend: () -> Unit,
    placeholder: String,
    state: ComposerState,
    enabled: Boolean = true,
    canSend: Boolean = true,
    why: ComposerWhy? = null,
    plus: List<PlusItem> = emptyList(),
    chips: (@Composable () -> Unit)? = null,
    telemetry: (@Composable () -> Unit)? = null,
    attach: Attachments? = null,
    /** Whether the agent takes images (AgentCapabilities.images): one that does not gets each as a file, said under the box before it is sent (工单 #240). */
    images: Boolean = true,
    commands: List<SlashCommand> = emptyList(),
    /** Whom to name in a room: in the buttons' row, within the width there is. */
    mentions: (@Composable () -> Unit)? = null,
    /** While a turn runs: into it, or the next one (SendWay.kt, 工单 #302), on the send button; agent: who gets it, in the menu's words. */
    way: SendWayChoice? = null,
    agent: String = "",
    /** A turn runs: a light along the box's top. interrupt: what stops it, a red square by the send button. */
    running: Boolean = false,
    interrupt: (() -> Unit)? = null,
    canInterrupt: Boolean = true,
    /** Each new one: words were put into the box to go on from, so it takes the keyboard, the cursor after them. */
    goOn: Any? = null,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var hint by remember { mutableStateOf("") }
    val focus = remember { FocusRequester() }
    // The words are the caller's; the cursor is kept here.
    var field by remember { mutableStateOf(TextFieldValue(value)) }
    LaunchedEffect(goOn) {
        if (goOn == null) return@LaunchedEffect
        field = TextFieldValue(value, TextRange(value.length))
        focus.requestFocus()
    }
    val sending = state is ComposerState.Sending
    val files = attach?.files.orEmpty()
    val can = enabled && canSend && !sending && (value.isNotBlank() || files.isNotEmpty())
    val slash = Regex("""^/(\S*)$""").find(value)?.groupValues?.get(1)?.lowercase()
    val shown = if (slash == null) emptyList() else commands.filter { it.name.startsWith(slash) || it.label.lowercase().contains(slash) }
    // What + offers (工单 #91, #91 扩充二): a photo taken now, pictures, files, audio, a recording; each read into the box.
    val pickMedia = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(MAX_PICK)) { uris -> if (attach != null && uris.isNotEmpty()) scope.launch { addUris(context, attach, uris) } }
    val pickFiles = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris -> if (attach != null && uris.isNotEmpty()) scope.launch { addUris(context, attach, uris) } }
    var shotPath by rememberSaveable { mutableStateOf<String?>(null) }
    val takePhoto = rememberLauncherForActivityResult(ActivityResultContracts.TakePicture()) { ok ->
        val f = shotPath?.let(::File)
        shotPath = null
        if (ok && f != null && attach != null) scope.launch { withContext(Dispatchers.IO) { photoOf(f) }?.let { attach.add(listOf(it)) } }
        else f?.delete()
    }
    val record = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { r -> r.data?.data?.let { uri -> if (attach != null) scope.launch { addUris(context, attach, listOf(uri)) } } }
    val listen = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
        r.data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull()?.let { said -> onChange(if (value.isBlank()) said else "$value $said") }
    }
    fun tryLaunch(none: String, go: () -> Unit) = try { go(); hint = "" } catch (_: ActivityNotFoundException) { hint = none }
    val items = (if (attach == null) emptyList() else listOf(
        PlusItem(t("Take a photo", "拍照")) {
            tryLaunch(t("This phone has no camera app to call", "这台手机没有可调用的相机")) {
                val f = File(File(context.cacheDir, "camera").apply { mkdirs() }, "shot-${System.currentTimeMillis()}.jpg")
                shotPath = f.absolutePath
                takePhoto.launch(FileProvider.getUriForFile(context, context.packageName + ".attach", f))
            }
        },
        PlusItem(t("Photos", "相册")) { tryLaunch(t("This phone has no photo picker", "这台手机没有可调用的相册")) { pickMedia.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo)) } },
        PlusItem(t("File", "文件")) { tryLaunch(t("This phone has no file picker", "这台手机没有可调用的文件选择器")) { pickFiles.launch(arrayOf("*/*")) } },
        PlusItem(t("Audio", "音频")) { tryLaunch(t("This phone has no file picker", "这台手机没有可调用的文件选择器")) { pickFiles.launch(arrayOf("audio/*")) } },
        PlusItem(t("Record", "录音")) {
            tryLaunch(t("No recorder on this phone answers Aide: pick a recording under Audio instead", "这台手机的录音程序不接受调用：可以先录好，再从「音频」里选")) { record.launch(Intent(MediaStore.Audio.Media.RECORD_SOUND_ACTION)) }
        },
    ).map { p -> if (attach.blocked.isEmpty()) p else PlusItem(p.label) { attach.refuse(attach.blocked) } }) + plus
    // The system's speech input (RecognizerIntent): what was said goes into the line.
    val dictate = {
        tryLaunch(t("This phone has no speech input to call: the keyboard's own voice key works too", "这台手机没有可调用的语音输入：也可以用输入法自带的语音键")) {
            listen.launch(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM))
        }
    }
    val written = value.isNotBlank() || files.isNotEmpty()
    // Once something is written the line is the send button's: the microphone waits under +, where there is one.
    val micUnderPlus = written && items.isNotEmpty()
    Column(Modifier.fillMaxWidth().imePadding().padding(start = 10.dp, end = 10.dp, top = 6.dp, bottom = 8.dp)) {
        RevealOf(why) { w ->
            Row(Modifier.padding(start = 12.dp, end = 12.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(w.text, style = MaterialTheme.typography.labelMedium, color = if (w.warn) Warning else MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f, fill = false))
                w.action?.let { (label, run) ->
                    HSpace(8)
                    Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.SemiBold, modifier = Modifier.pressableArea(Modifier, onClick = run))
                }
            }
        }
        // The commands what is typed names, over the box.
        RevealOf(shown.ifEmpty { null }) { shown ->
            Column(Modifier.padding(bottom = 4.dp).fillMaxWidth().clip(RoundedCornerShape(Radius.Xl)).background(aide.menu).border(1.dp, aide.cardEdge, RoundedCornerShape(Radius.Xl))) {
                shown.forEach { c ->
                    Row(Modifier.fillMaxWidth().rowPress { onChange(""); c.run() }.padding(horizontal = 16.dp, vertical = 11.dp)) {
                        Text("/" + c.name, fontWeight = FontWeight.SemiBold, modifier = Modifier.widthIn(min = 90.dp))
                        Text(c.label, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }
        val fieldInteraction = remember { MutableInteractionSource() }
        val focused by fieldInteraction.collectIsFocusedAsState()
        val boxShape = RoundedCornerShape(Radius.Bubble)
        val borderColor by animateColorAsState(
            targetValue = if (focused && enabled) aide.accent else aide.cardEdge,
            animationSpec = tween(Motion.Short, easing = Motion.EaseOut),
            label = "composerBorder",
        )
        Column(
            Modifier.fillMaxWidth().clip(boxShape).background(aide.card)
                .border(if (focused && enabled) 1.5.dp else 1.dp, borderColor, boxShape)
                .sweepBar(aide.run, running, top = true)
                .padding(start = 8.dp, end = 8.dp, top = 8.dp, bottom = 7.dp),
        ) {
            RevealOf(if (attach == null) null else files.ifEmpty { null }) { shownFiles ->
                LazyRow(Modifier.fillMaxWidth().padding(bottom = 4.dp), contentPadding = PaddingValues(horizontal = 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(shownFiles, key = { System.identityHashCode(it) }) { d ->
                        // A long paste put back as words, at the end of what is written (工单 #182).
                        val asText = d.pasted?.takeIf { pastedAsText(it) }?.let { words ->
                            // Once: it is still there for a moment as it leaves.
                            { if (attach != null && d in attach.files) { attach.remove(d); onChange(withPasted(value, words)); runCatching { focus.requestFocus() } } }
                        }
                        Box(Modifier.itemMotion(this)) { FileChip(d, asText, images) { attach?.remove(d) } }
                    }
                }
            }
            Box(Modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = 4.dp)) {
                if (value.isEmpty()) Text(if (commands.isNotEmpty()) t("Type / for commands", "输入 / 以使用命令") else placeholder, style = MaterialTheme.typography.bodyLarge, color = aide.faint, maxLines = 1, overflow = TextOverflow.Ellipsis)
                // Words of more than 5000 characters pasted at once go as a text file, when the box takes files (工单 #182).
                BasicTextField(
                    if (field.text == value) field else field.copy(text = value),
                    change@{ now ->
                        field = now
                        val new = now.text
                        if (new == value) return@change
                        val long = if (attach != null && attach.blocked.isEmpty()) longPasteIn(value, new) else null
                        if (long != null) {
                            onChange(long.rest)
                            attach?.addText(long.text)
                        } else onChange(new)
                        hint = ""
                    },
                    Modifier.fillMaxWidth().heightIn(max = 140.dp).focusRequester(focus).semantics { contentDescription = placeholder }, enabled = enabled,
                    interactionSource = fieldInteraction,
                    textStyle = MaterialTheme.typography.bodyLarge.copy(color = MaterialTheme.colorScheme.onSurface),
                    cursorBrush = SolidColor(MaterialTheme.colorScheme.primary), maxLines = 6,
                )
            }
            // The arrow keeps the row's end; the microphone and the square come and go before it, making room as they do.
            Row(Modifier.fillMaxWidth().padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                if (items.isNotEmpty()) {
                    var open by remember { mutableStateOf(false) }
                    Box {
                        RoundButton(enabled = enabled, onClick = { open = true }) { Icon(AideIcons.Plus, t("More", "更多"), Modifier.size(20.dp)) }
                        IosMenu(open, { open = false }, (if (micUnderPlus) items + PlusItem(t("Dictate", "语音输入"), run = dictate) else items).map { p -> MenuEntry(p.label, p.enabled) { open = false; p.run() } })
                    }
                }
                Box(Modifier.weight(1f).padding(start = if (items.isNotEmpty()) 4.dp else 0.dp)) {
                    mentions?.invoke()
                    chips?.let {
                        Row(
                            Modifier.horizontalScroll(rememberScrollState()),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) { it() }
                    }
                }
                AppearInLine(!micUnderPlus) {
                    Box(Modifier.padding(start = 4.dp)) { RoundButton(enabled = enabled && !micUnderPlus, onClick = dictate) { Icon(MicIcon, t("Dictate", "语音输入"), Modifier.size(19.dp)) } }
                }
                val stop = lastOf(interrupt)
                AppearInLine(interrupt != null) {
                    Box(Modifier.padding(start = 4.dp)) { stop?.let { InterruptButton(canInterrupt && interrupt != null, emptied = !written, it) } }
                }
                // Nothing written while a turn runs: only the way to stop it, in the send button's place.
                AppearInLine(interrupt == null || written || sending) {
                    Box(Modifier.padding(start = 4.dp)) { SendButton(agent, way, can, sending, onSend) }
                }
            }
        }
        // Under the box: what became of the last message on the left, live usage telemetry on the right.
        val refused = attach?.refused.orEmpty()
        // How the agent will get what is attached, when that is not what the owner might think (工单 #240).
        val notes = if (state is ComposerState.Idle) attachmentNotes(files.map { it.pending }, images) else emptyList()
        val status = when {
            refused.isNotEmpty() -> BoxStatus(refused.joinToString("\n"), Warning)
            hint.isNotEmpty() -> BoxStatus(hint, aide.faint)
            notes.isNotEmpty() -> BoxStatus(notes.joinToString("\n"), aide.faint)
            state == ComposerState.Sending -> BoxStatus(t("Sending…", "正在发送…"), aide.faint)
            state is ComposerState.Done -> BoxStatus(state.text, Positive)
            state is ComposerState.Failed -> BoxStatus(state.text, Warning, state.retry)
            else -> null
        }
        val lastStatus = lastOf(status)
        Reveal(status != null || telemetry != null) {
            Row(Modifier.fillMaxWidth().padding(start = 4.dp, end = 4.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                // Folding away, it still says the last.
                Swap(status ?: lastStatus.takeIf { telemetry == null }, Modifier.weight(1f), key = { it?.text }) { it?.let { s -> StatusRow(s) } }
                telemetry?.invoke()
            }
        }
    }
}

/** What became of the last message, or of what was picked for the next; retry: the way to send it again. */
private data class BoxStatus(val text: String, val color: Color, val retry: (() -> Unit)? = null)

@Composable
private fun StatusRow(s: BoxStatus) = Row(Modifier.padding(horizontal = if (s.retry == null) 12.dp else 8.dp), verticalAlignment = Alignment.CenterVertically) {
    Text(s.text, style = MaterialTheme.typography.labelMedium, color = s.color, modifier = Modifier.weight(1f, fill = false))
    s.retry?.let { HSpace(8); Text(t("Retry", "重试"), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary, modifier = Modifier.pressableArea(Modifier, onClick = it)) }
}

private const val MAX_PICK = 20

/** Material's microphone (the icons this app ships lack it). */
private val MicIcon: ImageVector = ImageVector.Builder("Mic", 24.dp, 24.dp, 24f, 24f).addPath(
    addPathNodes("M12,14c1.66,0 2.99,-1.34 2.99,-3L15,5c0,-1.66 -1.34,-3 -3,-3S9,3.34 9,5v6c0,1.66 1.34,3 3,3zM17.3,11c0,3 -2.54,5.1 -5.3,5.1S6.7,14 6.7,11L5,11c0,3.41 2.72,6.23 6,6.72L11,21h2v-3.28c3.28,-0.48 6,-3.3 6,-6.72h-1.7z"),
    fill = SolidColor(Color.Black),
).build()

/**
 * One file in the box: a picture's thumbnail, else its name, kind and size (a long paste: how many characters, and
 * "Insert as text" when asText is given); × takes it off.
 */
@Composable
private fun FileChip(d: Draft, asText: (() -> Unit)?, images: Boolean, remove: () -> Unit) {
    // At least 52dp, taller with a large system font so its second line isn't cut (工单 #288).
    Box(Modifier.heightIn(min = 52.dp).clip(RoundedCornerShape(Radius.Tile)).background(aide.fill2)) {
        if (d.thumb != null) Image(d.thumb, d.name, Modifier.size(52.dp), contentScale = ContentScale.Crop)
        else Column(Modifier.widthIn(max = 200.dp).padding(start = 10.dp, end = 28.dp, top = 8.dp, bottom = 8.dp)) {
            Text(d.name, style = IosType.Caption, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val pasted = d.pasted
            if (pasted != null) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    val n = pasted.length
                    Text(t("$n characters", "$n 个字符"), style = IosType.Micro, color = aide.faint, maxLines = 1)
                    if (asText != null) {
                        Text(" · ", style = IosType.Micro, color = aide.faint, maxLines = 1)
                        Text(t("Insert as text", "转为文本"), style = IosType.Micro, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.SemiBold, maxLines = 1, modifier = Modifier.pressable(asText))
                    }
                }
            } else {
                Text("${kindWord(d.kind)} · ${sizeText(d.bytes.size.toLong())}", style = IosType.Micro, color = aide.faint, maxLines = 1)
            }
        }
        attachmentNote(d.pending, images).takeIf { it.isNotEmpty() }?.let { Box(Modifier.align(Alignment.BottomStart).size(6.dp).clip(CircleShape).background(Warning)) }
        // The 18dp dot as drawn, pressed anywhere in the corner's 36dp (工单 #288): the tile under it opens the file.
        Box(Modifier.align(Alignment.TopEnd).size(36.dp).pressable(remove), contentAlignment = Alignment.TopEnd) {
            Box(Modifier.padding(3.dp).size(18.dp).clip(CircleShape).background(Color(0x8C000000)), contentAlignment = Alignment.Center) {
                Icon(AideIcons.Close, t("Remove ${d.name}", "移除 ${d.name}"), Modifier.size(12.dp), tint = Color.White)
            }
        }
    }
}

@Composable
private fun RoundButton(enabled: Boolean, onClick: () -> Unit, content: @Composable () -> Unit) {
    // Drawn at 32dp; taps land within 48dp of it (工单 #288 #18).
    Box(Modifier.pressableArea(Modifier.size(32.dp).clip(RoundedCornerShape(Radius.Md)), enabled, onClick), contentAlignment = Alignment.Center) {
        androidx.compose.runtime.CompositionLocalProvider(androidx.compose.material3.LocalContentColor provides if (enabled) MaterialTheme.colorScheme.onSurfaceVariant else aide.disabled) { content() }
    }
}

/**
 * Stops the turn that runs. It takes the send button's place as the box empties (emptied), so a second tap meant for
 * sending is let pass for a moment.
 */
@Composable
private fun InterruptButton(enabled: Boolean, emptied: Boolean, interrupt: () -> Unit) {
    val since = remember(emptied) { if (emptied) System.nanoTime() else 0L }
    Box(
        Modifier.pressableArea(Modifier.size(32.dp).clip(CircleShape).background(if (enabled) aide.redSubtle else aide.fill), enabled) {
            if (since == 0L || System.nanoTime() - since > SECOND_TAP_NS) interrupt()
        },
        contentAlignment = Alignment.Center,
    ) { Icon(AideIcons.Stop, t("Interrupt", "打断"), Modifier.size(18.dp), tint = if (enabled) aide.redText else aide.disabled) }
}

private const val SECOND_TAP_NS = 700_000_000L

/**
 * Borderless ghost micro-button selector in the composer bar (Scheme 1).
 */
@Composable
fun <T> ChipPicker(label: String, value: T, options: List<Pair<T, String>>, notes: List<String> = emptyList(), chip: ((T) -> String?)? = null, onChange: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(Radius.Inner)
    val bg = if (open) aide.accentSubtle else Color.Transparent
    val fg = if (open) aide.onAccentSubtle else MaterialTheme.colorScheme.onSurfaceVariant
    Box {
        Row(
            Modifier.pressableArea(Modifier.heightIn(min = 28.dp).clip(shape).background(bg)) { open = true }.padding(start = 8.dp, end = 5.dp, top = 3.dp, bottom = 3.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(chip?.invoke(value) ?: options.firstOrNull { it.first == value }?.second ?: label, style = IosType.Caption, fontWeight = FontWeight.Medium, color = fg, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Icon(AideIcons.ChevronDown, label, Modifier.size(14.dp), tint = fg)
        }
        IosMenu(open, { open = false }, options.map { (v, l) -> MenuEntry(l, checked = v == value) { open = false; onChange(v) } } + notes.map { MenuEntry(it, enabled = false) {} })
    }
}

internal fun formatCompactTokens(tokens: Long): String {
    if (tokens <= 0L) return "0"
    if (tokens >= 1_000_000L) {
        val m = tokens / 1_000_000.0
        val s = String.format(java.util.Locale.US, if (m >= 10.0) "%.1f" else "%.2f", m).trimEnd('0').trimEnd('.')
        return "${s}M"
    }
    if (tokens >= 1_000L) {
        val k = tokens / 1_000.0
        if (k >= 100.0) return "${Math.round(k)}K"
        val s = String.format(java.util.Locale.US, "%.1f", k).trimEnd('0').trimEnd('.')
        return "${s}K"
    }
    return tokens.toString()
}

internal fun formatTokPerSec(rate: Double): String {
    if (!rate.isFinite() || rate <= 0.0) return ""
    return if (rate >= 100.0) Math.round(rate).toString() else String.format(java.util.Locale.US, "%.1f", rate)
}

internal fun shortUsageGroup(label: String): String =
    label.replace(Regex("\\s+models?$", RegexOption.IGNORE_CASE), "")
        .replace(Regex("\\s+and\\s+", RegexOption.IGNORE_CASE), "/")
        .trim()

internal fun usageClock(ts: String, zone: java.time.ZoneId = java.time.ZoneId.systemDefault()): String {
    val inst = io.aide.android.model.instantOrNull(ts) ?: return ""
    return java.time.format.DateTimeFormatter.ofPattern("HH:mm").withZone(zone).format(inst)
}

/**
 * Clean, zero-middle-dot telemetry strip under the composer: context window, tok/s, remaining quota,
 * and clickable usage refresh with timestamp & failure reason (工单 #217).
 */
@Composable
fun ComposerTelemetryBar(
    agent: AgentStatus?,
    modelId: String = "",
    session: Session? = null,
    feedTelemetry: FeedTelemetry? = null,
    model: AppModel? = null,
    machineId: String = session?.machineId.orEmpty(),
) {
    val scope = rememberCoroutineScope()
    val targetId = modelId.ifEmpty { session?.model.orEmpty() }.ifEmpty { agent?.defaults?.model.orEmpty() }.ifEmpty { agent?.own?.model.orEmpty() }
    // How large the context is: the agent's own word first (工单 #287: DSH running the owner's own model, set to 1M,
    // which no catalog knows), while the model it is for is the one shown; then the catalog's; else unknown, no guess.
    val sessionModel = session?.model.orEmpty()
    val sameModel = modelId.isEmpty() || sessionModel.isEmpty() || modelId == sessionModel ||
        agent?.models.orEmpty().any { it.id == modelId && it.resolved == sessionModel }
    val reported = if (!sameModel) 0L else (feedTelemetry?.window ?: 0L).takeIf { it > 0L } ?: (session?.progress?.usage?.contextWindow ?: 0L)
    val catalogMax = remember(agent, targetId) {
        val fromModel = if (targetId.isNotEmpty()) {
            agent?.models?.firstOrNull { it.id == targetId || it.resolved == targetId }?.contextWindow ?: 0
        } else {
            agent?.models?.firstOrNull()?.contextWindow ?: 0
        }
        when {
            fromModel > 0 -> fromModel.toLong()
            targetId.endsWith("[1m]", ignoreCase = true) -> 1_000_000L
            else -> 0L
        }
    }
    val contextMax = if (reported > 0L) reported else catalogMax
    // How full the context is, as the agent says (the session's summed tokens never are); 0: unknown.
    val contextUsed = when {
        (feedTelemetry?.usedTokens ?: 0L) > 0L -> feedTelemetry!!.usedTokens
        else -> session?.progress?.usage?.contextTokens ?: 0L
    }
    val tokPerSec = feedTelemetry?.tokPerSec ?: 0.0
    val rateStr = formatTokPerSec(tokPerSec)
    val usage = agent?.usage
    val windows = usage?.windows.orEmpty()
    val fetchedHm = remember(usage?.fetchedAt) { usageClock(usage?.fetchedAt.orEmpty()) }
    val hasUsageBlock = windows.isNotEmpty() ||
        fetchedHm.isNotEmpty() ||
        usage?.unavailable?.isNotEmpty() == true ||
        usage?.detail?.isNotEmpty() == true ||
        (agent?.capabilities?.usage == true && model != null)

    var refreshing by remember(machineId, agent?.name) { mutableStateOf(false) }
    var refreshOutcome by remember(machineId, agent?.name) { mutableStateOf<Pair<Boolean, String>?>(null) }

    if (contextUsed <= 0L && contextMax <= 0L && rateStr.isEmpty() && !hasUsageBlock) return

    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val sepColor = aide.cardEdge
    Row(
        Modifier.horizontalScroll(rememberScrollState()),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        var count = 0
        @Composable
        fun Sep() {
            if (count > 0) Box(Modifier.width(1.dp).height(10.dp).background(sepColor))
            count++
        }

        if (contextUsed > 0L || contextMax > 0L) {
            Sep()
            val ratio = if (contextMax > 0L && contextUsed > 0L) (contextUsed.toFloat() / contextMax.toFloat()).coerceIn(0f, 1f) else 0f
            val ringColor = when {
                ratio >= 0.9f -> aide.redText
                ratio >= 0.75f -> Warning
                else -> aide.accent
            }
            val trackColor = aide.fill2
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Canvas(Modifier.size(11.dp)) {
                    val sw = 1.7.dp.toPx()
                    drawCircle(color = trackColor, style = Stroke(width = sw))
                    if (ratio > 0f) {
                        drawArc(color = ringColor, startAngle = -90f, sweepAngle = 360f * ratio, useCenter = false, style = Stroke(width = sw, cap = StrokeCap.Round))
                    }
                }
                val label = when {
                    // The window as the desktop writes it (1048576: "1M"), as the model menu does.
                    contextUsed > 0L && contextMax > 0L -> "${formatCompactTokens(contextUsed)} / ${io.aide.android.model.formatContextWindow(contextMax.toInt())}"
                    contextUsed > 0L -> "${formatCompactTokens(contextUsed)} tok"
                    else -> t("Context ${io.aide.android.model.formatContextWindow(contextMax.toInt())}", "上下文 ${io.aide.android.model.formatContextWindow(contextMax.toInt())}")
                }
                Text(label, style = IosType.Micro, color = if (ratio >= 0.75f) ringColor else muted, maxLines = 1)
            }
        }

        if (rateStr.isNotEmpty()) {
            Sep()
            Text("$rateStr tok/s", style = IosType.Micro, color = muted, maxLines = 1)
        }

        if (hasUsageBlock) {
            Sep()
            val canTap = model != null && agent != null && !refreshing
            val tapMod = if (canTap) {
                Modifier
                    .clip(RoundedCornerShape(Radius.Sm))
                    .semantics { contentDescription = t("Refresh plan usage", "刷新套餐用量") }
                    .pressable {
                        refreshing = true
                        refreshOutcome = null
                        scope.launch {
                            val err = model!!.refreshAgentUsage(machineId, agent!!.name)
                            refreshing = false
                            if (err != null) {
                                refreshOutcome = false to t("Refresh failed: $err", "刷新失败：$err")
                            } else {
                                val latest = model.world.value.machines
                                    .firstOrNull { machineId.isEmpty() || it.machineId == machineId }
                                    ?.status?.agents?.firstOrNull { it.name == agent.name }?.usage
                                val failed = latest != null && (latest.stale || (latest.windows.isEmpty() && (latest.unavailable.isNotEmpty() || latest.detail.isNotEmpty())))
                                if (failed) {
                                    val detail = latest!!.detail.ifEmpty { latest.unavailable }
                                    refreshOutcome = false to if (detail.isNotEmpty()) t("Refresh failed: $detail", "刷新失败：$detail") else t("Refresh failed", "刷新失败")
                                } else {
                                    refreshOutcome = true to t("Updated", "已更新")
                                }
                            }
                        }
                    }
                    .padding(horizontal = 2.dp, vertical = 1.dp)
            } else Modifier

            Row(
                modifier = tapMod,
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                // Two rings (工单 #304): outer the five hours, inner the week, each what is left, as on the desktop.
                val rings = quotaRings(windows)
                if (rings.outer != null || rings.inner != null) QuotaRingsLabel(rings, muted)

                if (windows.isEmpty() && !refreshing && refreshOutcome == null) {
                    val unavailText = if (usage?.detail?.isNotEmpty() == true) {
                        t("Refresh failed: ${usage.detail}", "刷新失败：${usage.detail}")
                    } else if (usage?.unavailable?.isNotEmpty() == true) {
                        t("Quota unavailable", "额度读不到")
                    } else {
                        t("Refresh quota", "刷新额度")
                    }
                    Text(unavailText, style = IosType.Micro, color = if (usage?.detail?.isNotEmpty() == true) Warning else muted, maxLines = 1)
                }

                if (fetchedHm.isNotEmpty()) {
                    Text(t("Updated $fetchedHm", "更新于 $fetchedHm"), style = IosType.Micro, color = muted, maxLines = 1)
                }

                when {
                    refreshing -> Text(t("Refreshing…", "刷新中…"), style = IosType.Micro, color = MaterialTheme.colorScheme.primary, maxLines = 1)
                    refreshOutcome != null -> Text(
                        refreshOutcome!!.second,
                        style = IosType.Micro,
                        color = if (refreshOutcome!!.first) Positive else Warning,
                        maxLines = 1,
                    )
                    usage?.stale == true && usage.detail.isNotEmpty() -> Text(
                        t("Refresh failed: ${usage.detail}", "刷新失败：${usage.detail}"),
                        style = IosType.Micro,
                        color = Warning,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

/** A window's short name in the composer's row: "5h", "周", with its group of models ("Gemini 周", 工单 #185). */
private fun usageWindowShort(w: UsageWindow): String {
    val name = when (w.key) {
        "five_hour" -> "5h"
        "seven_day" -> t("7d", "周")
        "window_1440m" -> t("24h", "日")
        else -> w.key.replace("seven_day_", "7d ")
    }
    return listOf(shortUsageGroup(w.label), name).filter { it.isNotEmpty() }.joinToString(" ")
}

/**
 * The plan usage as two rings and two numbers (工单 #304，所有者 2026-12-19「安卓那边的额度显示也改成两个圈」): outer the
 * five hours, inner the week, each arc and number what is left, green while fine, orange when it runs out before it
 * resets (or less than 15% left), red when used up; read out as "5h 剩余 80%，周 剩余 36%".
 */
@Composable
private fun QuotaRingsLabel(rings: QuotaRings, muted: Color) {
    val ok = Positive
    val warn = Warning
    val full = aide.redText
    fun color(w: UsageWindow) = when (quotaTone(w)) {
        QuotaTone.Ok -> ok
        QuotaTone.Warn -> warn
        QuotaTone.Full -> full
    }
    val shown = listOfNotNull(rings.outer, rings.inner)
    val described = shown.joinToString(t(" · ", "，")) { w ->
        val left = remainingPct(w.utilization)
        t("${usageWindowShort(w)} $left% left", "${usageWindowShort(w)} 剩余 $left%")
    }
    Row(
        Modifier.semantics { contentDescription = described },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Canvas(Modifier.size(13.dp)) {
            // As the desktop's 16-unit drawing: outer ring radius 7, inner 3.5, both 2 wide; the arc from the top, clockwise.
            val unit = size.minDimension / 16f
            val sw = 2f * unit
            val c = Offset(size.width / 2f, size.height / 2f)
            fun ring(w: UsageWindow, r: Float) {
                val col = color(w)
                drawCircle(col.copy(alpha = 0.22f), radius = r, center = c, style = Stroke(width = sw))
                val left = remainingPct(w.utilization)
                if (left > 0) {
                    drawArc(col, startAngle = -90f, sweepAngle = 360f * left / 100f, useCenter = false,
                        topLeft = Offset(c.x - r, c.y - r), size = Size(2f * r, 2f * r), style = Stroke(width = sw))
                }
            }
            rings.outer?.let { ring(it, 7f * unit) }
            rings.inner?.let { ring(it, 3.5f * unit) }
        }
        Text(
            buildAnnotatedString {
                shown.forEachIndexed { i, w ->
                    if (i > 0) withStyle(SpanStyle(color = muted, fontWeight = FontWeight.Normal)) { append(" / ") }
                    withStyle(SpanStyle(color = color(w))) { append("${remainingPct(w.utilization)}%") }
                }
            },
            style = IosType.Micro,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}

/** A chip that is on or off (a room's @): Fluent subtle accent fill when on. */
@Composable
fun ToggleChip(label: String, on: Boolean, onClick: () -> Unit) {
    val fg = if (on) aide.onAccentSubtle else MaterialTheme.colorScheme.onSurfaceVariant
    // The check is the line icon, not a typed ✓ (工单 #288 #39); read as selected, not only seen.
    Row(
        Modifier.pressableArea(Modifier.clip(CircleShape).background(if (on) aide.accentSubtle else aide.fill), onClick = onClick)
            .semantics { selected = on }.padding(horizontal = 11.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (on) { Icon(AideIcons.Check, null, Modifier.size(13.dp), tint = fg); Spacer(Modifier.width(3.dp)) }
        Text(label, style = IosType.Footnote, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal, color = fg)
    }
}

/** Shows what is said; one with an action (Undo, 工单 #165) for 5.2 seconds, as the desktop's toast, and runs it when tapped. */
suspend fun SnackbarHostState.showNotice(n: Notice) {
    if (n.action == null || n.run == null) {
        showSnackbar(n.text)
        return
    }
    val r = withTimeoutOrNull(5_200) { showSnackbar(n.text, actionLabel = n.action, duration = SnackbarDuration.Indefinite) }
    if (r == SnackbarResult.ActionPerformed) n.run.invoke()
}

/**
 * A page's own place to say things (工单 #61): what an action on this page says shows here, at the foot of this page,
 * while it is open — not on the tabs underneath once it is closed. Put in its Scaffold's snackbarHost.
 */
@Composable
fun PageFeedback(model: AppModel) {
    val host = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    DisposableEffect(model) {
        val sink: (Notice) -> Unit = { n -> scope.launch { host.showNotice(n) } }
        model.pushSink(sink)
        onDispose { model.popSink(sink) }
    }
    IosSnackbarHost(host)
}
