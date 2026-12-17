package io.aide.android.update

import io.aide.android.model.ANDROID_FEED_URL
import io.aide.android.model.AndroidRelease
import io.aide.android.model.UpdateException
import io.aide.android.model.UpdateFailure
import io.aide.android.model.copyVerified
import io.aide.android.model.verifiedRelease
import okhttp3.Call
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File
import java.io.IOException
import java.security.PublicKey
import java.util.concurrent.TimeUnit

/**
 * The latest release, as the app reads it from GitHub (工单 #192): the signed feed, then the APK it names. Blocking
 * calls, for Dispatchers.IO; no Android, so the unit tests run it against a server of their own. Failures are
 * UpdateException: Network when a file can't be fetched, else what the feed or the download got wrong.
 */
class ReleaseSource(
    private val key: PublicKey,
    private val feedUrl: String = ANDROID_FEED_URL,
    private val http: OkHttpClient = defaultHttp(),
) {
    companion object {
        /** The feed is a few hundred bytes, its signature about 72: anything far larger is not them. */
        private const val MAX_FEED = 64L * 1024
        private const val MAX_SIG = 1024L

        // GitHub's download links redirect to its storage, which OkHttp follows. A stalled download fails after
        // 30 s without a byte rather than hanging.
        fun defaultHttp(): OkHttpClient = OkHttpClient.Builder()
            .connectTimeout(15, TimeUnit.SECONDS)
            .readTimeout(30, TimeUnit.SECONDS)
            .build()
    }

    /** The release the latest feed names, its signature checked first: a feed without one is never read. */
    fun latest(): AndroidRelease {
        val feed = fetch(feedUrl, MAX_FEED)
        val sig = try {
            fetch("$feedUrl.sig", MAX_SIG)
        } catch (e: UpdateException) {
            throw if (e.reason == UpdateFailure.NoFeed) UpdateException(UpdateFailure.Unsigned, "$feedUrl.sig: HTTP 404") else e
        }
        return verifiedRelease(feed, sig, key)
    }

    /**
     * Downloads release's APK to apk, checked against the feed's size and SHA-256 as it comes (copyVerified);
     * on any failure nothing is left there. An address OkHttp can't parse is BadFeed, not its IllegalArgumentException
     * (parseAndroidFeed checks it too, 工单 #192). started hears the request before it is made, for a cancel to call it off
     * (工单 #297 #19): the blocking read then ends at once.
     */
    fun download(release: AndroidRelease, apk: File, started: (Call) -> Unit = {}, progress: (Long) -> Unit) {
        val url = release.url.toHttpUrlOrNull() ?: throw UpdateException(UpdateFailure.BadFeed, "${release.url}: not an address")
        try {
            http.newCall(Request.Builder().url(url).build()).also(started).execute().use { res ->
                if (!res.isSuccessful) throw UpdateException(UpdateFailure.Network, "${release.url}: HTTP ${res.code}")
                val body = res.body ?: throw UpdateException(UpdateFailure.Network, "${release.url}: no body")
                apk.outputStream().use { out -> body.byteStream().use { copyVerified(it, out, release, progress) } }
            }
        } catch (e: Exception) {
            apk.delete()
            throw if (e is IOException) UpdateException(UpdateFailure.Network, e.message ?: e.javaClass.simpleName) else e
        }
    }

    private fun fetch(url: String, max: Long): ByteArray = try {
        http.newCall(Request.Builder().url(url).header("Cache-Control", "no-cache").build()).execute().use { res ->
            // Before any release had an Android feed (or a release without one was made the latest).
            if (res.code == 404) throw UpdateException(UpdateFailure.NoFeed, "$url: HTTP 404")
            if (!res.isSuccessful) throw UpdateException(UpdateFailure.Network, "$url: HTTP ${res.code}")
            val src = res.body?.source() ?: throw UpdateException(UpdateFailure.Network, "$url: no body")
            if (src.request(max + 1)) throw UpdateException(UpdateFailure.BadFeed, "$url: larger than $max bytes")
            src.buffer.readByteArray()
        }
    } catch (e: IOException) {
        throw UpdateException(UpdateFailure.Network, e.message ?: e.javaClass.simpleName)
    }
}
