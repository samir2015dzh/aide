package io.aide.android

import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import io.aide.android.model.ANDROID_FEED_URL
import io.aide.android.model.AppUpdate
import io.aide.android.model.releasePublicKey
import io.aide.android.ui.AideTheme
import io.aide.android.ui.VersionRows
import io.aide.android.update.ReleaseSource
import io.aide.android.update.Updater
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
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
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.io.File
import java.util.Locale

/**
 * 工单 #192 on Settings › This phone: Check for Updates reads the latest release's signed feed (a server playing
 * GitHub, the release feed.mjs wrote and signed with a throwaway key) and says what came of it: a newer version with
 * its release notes and Download and Install, which first asks for Android's leave to install apps, then downloads
 * the APK, checks it against the feed and hands it to Android's installer (Robolectric's, which stands in for the
 * owner's confirmation); a download that isn't the feed's APK, deleted; a feed not signed by the key, refused; and
 * a development build, which never checks.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "zh-rCN-w392dp-h850dp-port-xxhdpi")
class UpdatesPageTest {
    @get:Rule val rule = createComposeRule()
    private val server = MockWebServer()
    private val files = mutableMapOf<String, MockResponse>()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val feedPath = "/samir2015dzh/aide/releases/latest/download/RELEASES-android.json"

    private fun resource(name: String): ByteArray = javaClass.getResourceAsStream("/update/$name")!!.use { it.readBytes() }
    private fun bytes(b: ByteArray) = MockResponse().setBody(Buffer().write(b))
    private fun count(text: String) = rule.onAllNodesWithText(text).fetchSemanticsNodes().size

    @Before fun setUp() {
        Locale.setDefault(Locale.SIMPLIFIED_CHINESE)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse = synchronized(files) { files[request.path.orEmpty()] } ?: MockResponse().setResponseCode(404)
        }
        server.start()
        synchronized(files) {
            files[feedPath] = bytes(resource("RELEASES-android.json"))
            files["$feedPath.sig"] = bytes(resource("RELEASES-android.json.sig"))
        }
    }

    @After fun tearDown() {
        scope.cancel()
        server.shutdown()
    }

    // The app's own Updater, its requests to github.com sent to the server instead (path kept).
    private fun updater(current: String) = Updater(ApplicationProvider.getApplicationContext(), scope, current) {
        val http = OkHttpClient.Builder().addInterceptor { chain ->
            val url = chain.request().url.newBuilder().scheme("http").host(server.hostName).port(server.port).build()
            chain.proceed(chain.request().newBuilder().url(url).build())
        }.build()
        ReleaseSource(releasePublicKey(resource("fixture-pubkey.pem").decodeToString()), ANDROID_FEED_URL, http)
    }

    @Test fun aNewerReleaseIsOfferedDownloadedCheckedAndHandedToAndroidsInstaller() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val u = updater("1.0.0")
        rule.setContent { AideTheme { Column { VersionRows(u) } } }
        rule.onNodeWithText("1.0.0").assertExists()
        rule.onNodeWithText("检查更新").performClick()
        rule.waitUntil(10_000) { count("新版本 1.2.3 已发布（0.0 MB）。") > 0 }
        rule.onNodeWithText("更新说明").assertExists()
        // Robolectric's Android, as a phone before the owner allows it, doesn't let Aide install apps: nothing is
        // downloaded until they do, and the app says where.
        rule.onNodeWithText("下载并安装").performClick()
        rule.waitUntil(5_000) { count("允许 Aide 安装更新") > 0 }
        rule.onNodeWithText("去设置").assertExists()
        assertTrue(u.state.value is AppUpdate.Available)
        assertEquals(2, server.requestCount)
        rule.onNodeWithText("取消").performClick()
        rule.waitUntil(5_000) { count("允许 Aide 安装更新") == 0 }

        // Allowed: the APK is downloaded into the cache, checked against the signed feed, and given to Android's
        // installer in a session of the app's own, which then asks the owner to confirm.
        shadowOf(context.packageManager).setCanRequestPackageInstalls(true)
        synchronized(files) { files["/samir2015dzh/aide/releases/download/v1.2.3/Aide-1.2.3.apk"] = bytes(resource("apk-fixture.bin")) }
        rule.onNodeWithText("下载并安装").performClick()
        rule.waitUntil(10_000) { count("请在 Android 的安装界面确认：它会把当前版本替换为 1.2.3。") > 0 }
        val installing = u.state.value as AppUpdate.Installing
        assertArrayEquals(resource("apk-fixture.bin"), File(installing.apk).readBytes())
        assertEquals(File(context.cacheDir, "update/Aide-1.2.3.apk").path, installing.apk)
        // The app shows Installing before its session is made on another thread (so that the installer's answer,
        // which may come at once, finds it), so the session is waited for, not assumed.
        val installer = context.packageManager.packageInstaller
        rule.waitUntil(5_000) { runCatching { installer.allSessions.isNotEmpty() }.getOrDefault(false) }
        rule.waitForIdle()
        assertEquals(listOf(context.packageName), installer.allSessions.map { it.appPackageName })
        assertTrue(u.state.value is AppUpdate.Installing)
        // The owner cancels Android's confirmation: the checked APK waits under Install.
        rule.runOnIdle { u.installStatus(Intent().putExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE_ABORTED)) }
        rule.waitUntil(5_000) { count("安装") > 0 }
        assertTrue(u.state.value is AppUpdate.Ready)
    }

    @Test fun aDownloadThatIsNotTheFeedsApkIsDeletedAndNotInstalled() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        shadowOf(context.packageManager).setCanRequestPackageInstalls(true)
        synchronized(files) { files["/samir2015dzh/aide/releases/download/v1.2.3/Aide-1.2.3.apk"] = bytes("something else, not the release's APK".encodeToByteArray()) }
        val u = updater("1.0.0")
        rule.setContent { AideTheme { Column { VersionRows(u) } } }
        rule.onNodeWithText("检查更新").performClick()
        rule.waitUntil(10_000) { count("下载并安装") > 0 }
        rule.onNodeWithText("下载并安装").performClick()
        rule.waitUntil(10_000) { count("下载的文件与发布的 APK 不符（大小或 SHA-256 不同），已删除。") > 0 }
        rule.onNodeWithText("重试").assertExists()
        assertFalse(File(context.cacheDir, "update/Aide-1.2.3.apk").exists())
        assertEquals(emptyList<Any>(), context.packageManager.packageInstaller.allSessions)
    }

    @Test fun theSameVersionIsUpToDate() {
        val u = updater("1.2.3")
        rule.setContent { AideTheme { Column { VersionRows(u) } } }
        rule.onNodeWithText("检查更新").performClick()
        rule.waitUntil(10_000) { count("已是最新版本。") > 0 }
    }

    @Test fun aFeedNotSignedByTheReleaseKeyIsRefused() {
        synchronized(files) { files[feedPath] = bytes(resource("RELEASES-android.json").decodeToString().replace("1.2.3", "9.9.9").encodeToByteArray()) }
        val u = updater("1.0.0")
        rule.setContent { AideTheme { Column { VersionRows(u) } } }
        rule.onNodeWithText("检查更新").performClick()
        rule.waitUntil(10_000) { count("更新信息没有 Aide 发布密钥的签名，已忽略。") > 0 }
        assertEquals(0, count("下载并安装"))
    }

    @Test fun aDevelopmentBuildNeverChecks() {
        val u = updater("0.0.0-dev")
        rule.setContent { AideTheme { Column { VersionRows(u) } } }
        rule.onNodeWithText("开发版：不检查更新。").assertExists()
        assertEquals(0, count("检查更新"))
        u.check()
        u.checkQuietly { }
        assertEquals(AppUpdate.Off, u.state.value)
        assertEquals(0, server.requestCount)
    }
}
