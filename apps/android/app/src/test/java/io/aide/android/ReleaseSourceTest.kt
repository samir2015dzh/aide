package io.aide.android

import io.aide.android.model.ANDROID_FEED_URL
import io.aide.android.model.UpdateException
import io.aide.android.model.UpdateFailure
import io.aide.android.model.releasePublicKey
import io.aide.android.update.ReleaseSource
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okio.Buffer
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import java.io.File
import java.security.KeyPairGenerator
import java.security.spec.ECGenParameterSpec

/**
 * 工单 #192 end to end short of Android's installer: the app's ReleaseSource reads the latest release from a server
 * playing GitHub (the real addresses, sent there), as the app reads it: the signed feed, then the APK it names,
 * through GitHub's redirect to its storage. The release is the fixture feed.mjs wrote and signed (resources/update).
 */
class ReleaseSourceTest {
    private val server = MockWebServer()
    /** What the server answers, by path; anything else is 404. */
    private val files = mutableMapOf<String, MockResponse>()
    private lateinit var apkFile: File

    private fun resource(name: String): ByteArray = javaClass.getResourceAsStream("/update/$name")!!.use { it.readBytes() }
    private fun bytes(b: ByteArray) = MockResponse().setBody(Buffer().write(b))
    private val key = releasePublicKey(resource("fixture-pubkey.pem").decodeToString())
    private val feedPath = "/samir2015dzh/aide/releases/latest/download/RELEASES-android.json"
    private val apkPath = "/samir2015dzh/aide/releases/download/v1.2.3/Aide-1.2.3.apk"

    // Every request the app makes goes to github.com over HTTPS; here it goes to the server instead, path kept.
    private val http by lazy {
        OkHttpClient.Builder().addInterceptor { chain ->
            val url = chain.request().url.newBuilder().scheme("http").host(server.hostName).port(server.port).build()
            chain.proceed(chain.request().newBuilder().url(url).build())
        }.build()
    }

    @Before fun setUp() {
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse = files[request.path.orEmpty()] ?: MockResponse().setResponseCode(404)
        }
        server.start()
        apkFile = File.createTempFile("aide-update", ".apk")
        files[feedPath] = bytes(resource("RELEASES-android.json"))
        files["$feedPath.sig"] = bytes(resource("RELEASES-android.json.sig"))
        // GitHub sends a release's file to its storage.
        files[apkPath] = MockResponse().setResponseCode(302).setHeader("Location", "/storage/Aide-1.2.3.apk")
        files["/storage/Aide-1.2.3.apk"] = bytes(resource("apk-fixture.bin"))
    }

    @After fun tearDown() {
        server.shutdown()
        apkFile.delete()
    }

    private fun source() = ReleaseSource(key, ANDROID_FEED_URL, http)

    private fun failure(block: () -> Unit): UpdateFailure {
        try {
            block()
        } catch (e: UpdateException) {
            return e.reason
        }
        fail("no UpdateException")
        throw AssertionError()
    }

    @Test fun theLatestReleaseIsReadFromItsSignedFeedAndItsApkDownloaded() {
        val r = source().latest()
        assertEquals("1.2.3", r.version)
        assertEquals("https://github.com$apkPath", r.url)
        val seen = mutableListOf<Long>()
        source().download(r, apkFile) { seen += it }
        assertArrayEquals(resource("apk-fixture.bin"), apkFile.readBytes())
        assertEquals(51L, seen.last())
        // The feed, its signature, the APK and where GitHub sent it.
        assertEquals(listOf(feedPath, "$feedPath.sig", apkPath, "/storage/Aide-1.2.3.apk"), List(server.requestCount) { server.takeRequest().path })
    }

    @Test fun aFeedWithoutTheReleaseKeysSignatureIsRefused() {
        files.remove("$feedPath.sig")
        assertEquals(UpdateFailure.Unsigned, failure { source().latest() })
        // Signed, but by another key.
        val other = KeyPairGenerator.getInstance("EC").run {
            initialize(ECGenParameterSpec("secp256r1"))
            generateKeyPair()
        }
        files["$feedPath.sig"] = bytes(resource("RELEASES-android.json.sig"))
        assertEquals(UpdateFailure.Unsigned, failure { ReleaseSource(other.public, ANDROID_FEED_URL, http).latest() })
        // The feed changed after it was signed: a newer version, its own APK.
        files[feedPath] = bytes(resource("RELEASES-android.json").decodeToString().replace("1.2.3", "9.9.9").encodeToByteArray())
        assertEquals(UpdateFailure.Unsigned, failure { source().latest() })
    }

    @Test fun whatTheServerGetsWrongIsSaidApart() {
        files[feedPath] = MockResponse().setResponseCode(500)
        assertEquals(UpdateFailure.Network, failure { source().latest() })
        files.remove(feedPath)
        assertEquals(UpdateFailure.NoFeed, failure { source().latest() })
        files[feedPath] = bytes(ByteArray(100_000) { ' '.code.toByte() })
        assertEquals(UpdateFailure.BadFeed, failure { source().latest() })
        server.shutdown()
        assertEquals(UpdateFailure.Network, failure { source().latest() })
    }

    @Test fun aDownloadThatIsNotTheFeedsApkLeavesNothing() {
        val r = source().latest()
        files["/storage/Aide-1.2.3.apk"] = bytes("not really an APK: something else of #192 here\n".encodeToByteArray())
        assertEquals(UpdateFailure.Mismatch, failure { source().download(r, apkFile) {} })
        assertFalse(apkFile.exists())
        files["/storage/Aide-1.2.3.apk"] = MockResponse().setResponseCode(503)
        assertEquals(UpdateFailure.Network, failure { source().download(r, apkFile) {} })
        assertFalse(apkFile.exists())
        // An address OkHttp can't parse is a failure, not its IllegalArgumentException (工单 #192).
        assertEquals(UpdateFailure.BadFeed, failure { source().download(r.copy(url = "https://"), apkFile) {} })
    }
}
