package io.aide.android.model

// What a deliverable's preview is given (工单 #295, the Kotlin copy of the desktop's session/previewDoc.ts): the page
// as the machine read it, with a policy of its own first in its head, so it loads nothing from anywhere: only its own
// styles and what it carries inline as data. The WebView runs none of its scripts besides (ui/PagePreview.kt lockDown).

const val PREVIEW_POLICY = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; form-action 'none'; base-uri 'none'"

/** The page with the policy put first in its head: after its doctype when it has one, so it renders as it would. */
fun previewDocument(html: String): String {
    val meta = "<meta http-equiv=\"Content-Security-Policy\" content=\"$PREVIEW_POLICY\">"
    val doctype = Regex("""^\s*<!doctype[^>]*>""", RegexOption.IGNORE_CASE).find(html)
    return if (doctype != null) doctype.value + meta + html.substring(doctype.value.length) else meta + html
}
