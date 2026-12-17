package io.aide.android.ui

import android.annotation.SuppressLint
import android.util.Base64
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import io.aide.android.model.previewDocument

// A web page a reply handed over, shown rendered on the phone (工单 #295, as the desktop's session/PagePreview.tsx):
// read from the session's machine (ReadAttachment, as it is now) and drawn in a WebView that may do nothing but show
// it: no JavaScript, no files or content of the phone's, nothing from the network, no navigating away, no windows.

/**
 * Locks a WebView down to showing a page and nothing else: no scripts, no file or content access (nor from a file's
 * page), no network loads, no storage, no forms remembered, no windows, no geolocation; every navigation refused and
 * every request but the page itself answered with nothing.
 */
@SuppressLint("SetJavaScriptEnabled")
fun lockDown(w: WebView) {
    w.settings.apply {
        javaScriptEnabled = false
        javaScriptCanOpenWindowsAutomatically = false
        setSupportMultipleWindows(false)
        allowFileAccess = false
        allowContentAccess = false
        @Suppress("DEPRECATION")
        allowFileAccessFromFileURLs = false
        @Suppress("DEPRECATION")
        allowUniversalAccessFromFileURLs = false
        blockNetworkLoads = true
        blockNetworkImage = true
        domStorageEnabled = false
        databaseEnabled = false
        setGeolocationEnabled(false)
        @Suppress("DEPRECATION")
        saveFormData = false
        mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
        cacheMode = WebSettings.LOAD_NO_CACHE
    }
    w.webViewClient = object : WebViewClient() {
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean = true
        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? =
            if (request.url.scheme == "data") null else WebResourceResponse("text/plain", "utf-8", null)
    }
}

/** The preview's button beside a page's tag (none outside a session: nothing to read it from). */
@Composable
internal fun PagePreviewButton(path: String, name: String) {
    val src = LocalPictureSource.current ?: return
    var open by remember { mutableStateOf(false) }
    val what = t("Preview $name", "预览 $name")
    Box(
        Modifier.size(32.dp).semantics { contentDescription = what }.dimPress { open = true },
        contentAlignment = Alignment.Center,
    ) { Icon(AideIcons.Eye, null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.primary) }
    if (open) PagePreview(src, path, name) { open = false }
}

/** The page full screen: its name, that it is a read-only preview, Read Again and Close over it. */
@Composable
internal fun PagePreview(src: PictureSource, path: String, name: String, close: () -> Unit) {
    var got by remember { mutableStateOf<String?>(null) }
    var failed by remember { mutableStateOf(false) }
    var ask by remember { mutableIntStateOf(0) }
    LaunchedEffect(ask) {
        failed = false
        val res = src.read(src.sessionId, "", path)
        val html = res?.let { runCatching { String(Base64.decode(it.data, Base64.DEFAULT), Charsets.UTF_8) }.getOrNull() }
        if (html == null) failed = true else got = html
    }
    Dialog(close, DialogProperties(usePlatformDefaultWidth = false)) {
        Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background).statusBarsPadding().navigationBarsPadding()) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                BarButton(close) { Icon(AideIcons.Close, t("Close", "关闭")) }
                Column(Modifier.weight(1f)) {
                    Text(name, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleSmall.copy(fontFamily = FontFamily.Monospace))
                    Text(
                        t("Read-only preview: the page's scripts don't run and nothing is loaded from the network", "只读预览：页面里的脚本不运行，也不读取网络上的内容"),
                        maxLines = 2, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                PlainButton({ ask++ }) { Text(t("Read again", "重新读取")) }
            }
            Box(Modifier.weight(1f).fillMaxWidth().background(Color.White)) {
                val html = got
                when {
                    failed && html == null -> Text(
                        t("Couldn't read this page: it may have moved, be over 10 MB, or be outside this task's folders.", "读不到这个页面：它可能已被移走、超过 10 MB，或不在这个任务的目录里。"),
                        Modifier.padding(24.dp), color = Color.Black,
                    )
                    html == null -> Text(t("Reading…", "正在读取…"), Modifier.padding(24.dp), color = Color.Gray)
                    else -> AndroidView(
                        factory = { WebView(it).also(::lockDown) },
                        update = { it.loadDataWithBaseURL(null, previewDocument(html), "text/html", "utf-8", null) },
                        modifier = Modifier.fillMaxSize().testTag("page-preview"),
                    )
                }
            }
        }
    }
}
