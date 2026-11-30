package io.aide.android.model

import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.security.GeneralSecurityException
import java.security.KeyFactory
import java.security.MessageDigest
import java.security.PublicKey
import java.security.Signature
import java.security.spec.X509EncodedKeySpec
import java.util.Base64

// The app's updates (工单 #192, docs/android-app.md §6.2): the latest release's feed for Android, signed with the
// release key as the Windows app's is, names the APK, its size and its SHA-256. Pure logic, no Android: the app
// (update/Updater.kt) fetches, downloads and installs with it.

/** The feed of the latest (promoted) release; its signature is beside it, with ".sig". */
const val ANDROID_FEED_URL = "https://github.com/samir2015dzh/aide/releases/latest/download/RELEASES-android.json"

/** A version as releases are tagged ("1.2.3", "1.2.3-rc1"), without the tag's "v". */
private val VERSION = Regex("""^(\d{1,9})\.(\d{1,9})\.(\d{1,9})(?:-[0-9A-Za-z.-]+)?$""")

/**
 * The versionCode Android compares before installing an APK over the app: major*1_000_000 + minor*1_000 + patch
 * of "X.Y.Z", a pre-release ("1.2.3-rc1") taking its base version's; a development build ("0.0.0-dev") or anything
 * else is 1. A version whose minor or patch is 1000 or more, or whose code is past Android's 2_100_000_000, can't
 * be numbered this way and is refused rather than numbered wrongly.
 *
 * app/build.gradle.kts computes the versionCode itself and must match this function: a unit test checks the
 * build's BuildConfig.VERSION_CODE against it, on the release's own build too.
 */
fun versionCodeOf(version: String): Int {
    val m = VERSION.matchEntire(version) ?: return 1
    val (major, minor, patch) = m.groupValues.drop(1).map { it.toLong() }
    require(minor < 1000 && patch < 1000 && major <= 2100) { "version $version can't be a versionCode: minor and patch must be below 1000" }
    val code = major * 1_000_000 + minor * 1_000 + patch
    require(code <= 2_100_000_000) { "version $version can't be a versionCode: past 2100000000" }
    return code.toInt().coerceAtLeast(1)
}

/**
 * Whether a build of this version checks for updates: only a released version does. A development build
 * ("0.0.0-dev", the default of a build on one's own computer) never checks, so it is never offered a release in
 * place of what is being worked on.
 */
fun checksForUpdates(version: String): Boolean {
    val m = VERSION.matchEntire(version) ?: return false
    return m.groupValues.drop(1).take(3).any { it.trimStart('0').isNotEmpty() }
}

/**
 * Is version a newer than b? As the desktop's (apps/desktop/src/shared/update.ts newer): dot-separated parts
 * compare as numbers ("0.10.0" > "0.9.1"), other parts ("1.0.0-beta.2") as text, and a release is newer than
 * its own pre-releases.
 */
fun newerVersion(a: String, b: String): Boolean {
    val coreA = a.substringBefore('-')
    val coreB = b.substringBefore('-')
    val c = compareParts(coreA.split('.'), coreB.split('.'), "0")
    if (c != 0) return c > 0
    val preA = if ('-' in a) a.substringAfter('-') else null
    val preB = if ('-' in b) b.substringAfter('-') else null
    if (preA == null || preB == null) return preA == null && preB != null
    return compareParts(preA.split('.'), preB.split('.'), "") > 0
}

private fun compareParts(a: List<String>, b: List<String>, missing: String): Int {
    for (i in 0 until maxOf(a.size, b.size)) {
        val x = a.getOrElse(i) { missing }
        val y = b.getOrElse(i) { missing }
        if (x == y) continue
        val nx = x.toLongOrNull()
        val ny = y.toLongOrNull()
        if (nx != null && ny != null) return nx.compareTo(ny)
        return if (x > y) 1 else -1
    }
    return 0
}

/** The release a signed feed names (apps/android/scripts/feed.mjs writes it). */
data class AndroidRelease(
    val version: String,
    /** Where the APK is downloaded from. */
    val url: String,
    /** The APK's SHA-256, lowercase hex. */
    val sha256: String,
    /** The APK's size in bytes. */
    val size: Long,
    /** The release's page, with its notes. */
    val notesUrl: String,
)

/** Why an update failed, said to the owner in their language (ui/Updates.kt). */
enum class UpdateFailure {
    /** The feed or the APK could not be fetched: offline, or the server failed. */
    Network,
    /** The latest release has no feed for Android. */
    NoFeed,
    /** The feed is not signed by the release key: nothing it says is used. */
    Unsigned,
    /** The feed is signed but not one the app can read. */
    BadFeed,
    /** The download is not the APK the feed names (its size or SHA-256 differ). */
    Mismatch,
    /** Android's installer failed or could not be started. */
    Install,
}

/** A failure of a check, a download or an install, with the detail (a server's or the system's own message). */
class UpdateException(val reason: UpdateFailure, message: String) : Exception(message)

/** The largest APK a feed may name: the app is about 100 MB with its core for two ABIs. */
const val MAX_APK_BYTES = 512L shl 20

/**
 * The release key's public half from a PEM file (scripts/release-pubkey.pem) or its base64 body alone (as the build
 * puts it in BuildConfig.RELEASE_PUBLIC_KEY): an X.509 SubjectPublicKeyInfo of an EC (P-256) key.
 */
fun releasePublicKey(pem: String): PublicKey {
    val body = pem.lineSequence().filterNot { it.startsWith("-----") }.joinToString("").filterNot { it.isWhitespace() }
    return KeyFactory.getInstance("EC").generatePublic(X509EncodedKeySpec(Base64.getDecoder().decode(body)))
}

/**
 * Whether signature is the release key's over feed: ECDSA P-256 with SHA-256, DER-encoded, as node's crypto.sign
 * and openssl dgst -sign write it (apps/android/scripts/feed.mjs). A malformed signature is no signature.
 */
fun signedBy(key: PublicKey, feed: ByteArray, signature: ByteArray): Boolean = try {
    Signature.getInstance("SHA256withECDSA").run {
        initVerify(key)
        update(feed)
        verify(signature)
    }
} catch (e: GeneralSecurityException) {
    false
}

/**
 * The release a feed names, once its signature is the release key's: an unsigned or wrongly signed feed is never
 * read. Throws UpdateException (Unsigned, or BadFeed for a signed feed the app can't use).
 */
fun verifiedRelease(feed: ByteArray, signature: ByteArray, key: PublicKey): AndroidRelease {
    if (!signedBy(key, feed, signature)) throw UpdateException(UpdateFailure.Unsigned, "RELEASES-android.json is not signed by the release key")
    return parseAndroidFeed(feed.decodeToString())
}

/**
 * {version, url, sha256, size, notesUrl}, each checked: a version as releases are tagged, HTTPS addresses (that
 * parse as one: an address OkHttp refuses would throw out of the download, 工单 #192), 64 hex digits, and a size up
 * to MAX_APK_BYTES. Throws UpdateException(BadFeed).
 */
fun parseAndroidFeed(text: String): AndroidRelease {
    fun bad(why: String): Nothing = throw UpdateException(UpdateFailure.BadFeed, "RELEASES-android.json: $why")
    val o = try {
        Json.parseToJsonElement(text) as? JsonObject
    } catch (e: SerializationException) {
        null
    } ?: bad("not a JSON object")
    fun text(k: String): String = (o[k] as? JsonPrimitive)?.takeIf { it.isString }?.content ?: bad("no $k")
    fun https(k: String): String = text(k).takeIf {
        it.startsWith("https://") && it.none(Char::isWhitespace) && it.toHttpUrlOrNull()?.isHttps == true
    } ?: bad("$k is not an https address")
    val version = text("version").takeIf { VERSION.matches(it) } ?: bad("version is not a release's")
    val sha256 = text("sha256").takeIf { Regex("^[0-9a-f]{64}$").matches(it) } ?: bad("sha256 is not 64 hex digits")
    val size = (o["size"] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull?.takeIf { it in 1..MAX_APK_BYTES } ?: bad("size is not a size")
    return AndroidRelease(version, https("url"), sha256, size, https("notesUrl"))
}

/**
 * Copies a download of release's APK from input to out, hashing it on the way, and checks it is the APK the signed
 * feed names: the size first (it stops as soon as there is more than that), then the SHA-256. progress gets the
 * bytes so far. Throws UpdateException(Mismatch); the caller removes what was written.
 */
fun copyVerified(input: InputStream, out: OutputStream, release: AndroidRelease, progress: (Long) -> Unit = {}) {
    val digest = MessageDigest.getInstance("SHA-256")
    val buf = ByteArray(64 * 1024)
    var done = 0L
    while (true) {
        val n = input.read(buf)
        if (n < 0) break
        done += n
        if (done > release.size) throw UpdateException(UpdateFailure.Mismatch, "${release.url}: larger than the ${release.size} bytes the feed names")
        digest.update(buf, 0, n)
        out.write(buf, 0, n)
        progress(done)
    }
    if (done != release.size) throw UpdateException(UpdateFailure.Mismatch, "${release.url}: $done bytes, not the ${release.size} the feed names")
    val hex = digest.digest().joinToString("") { "%02x".format(it) }
    if (hex != release.sha256) throw UpdateException(UpdateFailure.Mismatch, "${release.url}: SHA-256 $hex, not the feed's ${release.sha256}")
}

/**
 * Whether file is still release's APK, its size and SHA-256 the feed's (copyVerified): a download kept in the cache is
 * installed again, or used for a retry, only then (工单 #192).
 */
fun isVerifiedApk(file: File, release: AndroidRelease): Boolean {
    if (!file.isFile || file.length() != release.size) return false
    val nowhere = object : OutputStream() {
        override fun write(b: Int) = Unit
        override fun write(b: ByteArray, off: Int, len: Int) = Unit
    }
    return try {
        file.inputStream().use { copyVerified(it, nowhere, release) }
        true
    } catch (e: Exception) {
        false
    }
}

/** The APK a download of version is kept as, in the app's cache (update/Updater.kt). */
fun updateApkName(version: String): String = "Aide-$version.apk"

/**
 * Whether a file of the update cache is worth keeping at the app's start: only the APK of a version newer than the
 * running one, which a later Download and Install uses without downloading it again. Anything else (the version now
 * installed, an older one, a partial name) is removed (工单 #192).
 */
fun keepsUpdateFile(name: String, current: String): Boolean {
    val version = name.removePrefix("Aide-").removeSuffix(".apk")
    if (updateApkName(version) != name || !VERSION.matches(version)) return false
    return newerVersion(version, current)
}

/** The quiet check at the app's start runs at most once a day (and again if the clock went back). */
const val QUIET_CHECK_EVERY_MS = 24L * 60 * 60 * 1000

fun quietCheckDue(lastCheckMs: Long, nowMs: Long): Boolean = lastCheckMs <= 0 || nowMs < lastCheckMs || nowMs - lastCheckMs >= QUIET_CHECK_EVERY_MS

/** Where the app is with its next version, as Settings › This phone shows it (ui/Updates.kt). */
sealed interface AppUpdate {
    /** A development build: it never checks (checksForUpdates). */
    data object Off : AppUpdate
    data object Idle : AppUpdate
    data object Checking : AppUpdate
    data object Current : AppUpdate
    data class Available(val release: AndroidRelease) : AppUpdate
    data class Downloading(val release: AndroidRelease, val done: Long) : AppUpdate
    /** Downloaded and verified (apk, in the app's cache), not yet installed: the owner declined, or may not yet. */
    data class Ready(val release: AndroidRelease, val apk: String) : AppUpdate
    /** Handed to Android's installer, which asks the owner to confirm. */
    data class Installing(val release: AndroidRelease, val apk: String) : AppUpdate
    /** release: the version found before the download or the install failed, to try again. */
    data class Failed(val reason: UpdateFailure, val message: String, val release: AndroidRelease? = null) : AppUpdate
}
