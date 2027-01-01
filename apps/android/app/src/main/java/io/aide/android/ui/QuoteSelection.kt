package io.aide.android.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.text.contextmenu.builder.item
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuItem
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuKeys
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuSession
import androidx.compose.foundation.text.contextmenu.modifier.appendTextContextMenuComponents
import androidx.compose.foundation.text.contextmenu.modifier.filterTextContextMenuComponents
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.Clipboard
import androidx.compose.ui.platform.LocalClipboard

/**
 * 「引用」 in the menu of text selected in content, beside Copy. A SelectionContainer tells its words to no one, so they
 * are asked for as Copy does and taken on their way to the clipboard, which stays as it was.
 */
@Composable
fun QuoteSelection(onQuote: (String) -> Unit, content: @Composable () -> Unit) {
    val clipboard = LocalClipboard.current
    val words = remember(clipboard) { SelectedWords(clipboard) }
    val label = t("Quote", "引用")
    Box(
        Modifier
            .filterTextContextMenuComponents { if (it.key == TextContextMenuKeys.CopyKey) words.copy = it as? TextContextMenuItem; true }
            .appendTextContextMenuComponents { item(QuoteKey, label) { words.take()?.let(onQuote); close() } },
    ) { CompositionLocalProvider(LocalClipboard provides words, content = content) }
}

/** The menu item's. */
internal object QuoteKey

private class SelectedWords(private val clipboard: Clipboard) : Clipboard by clipboard {
    var copy: TextContextMenuItem? = null
    private var taking = false
    private var taken: String? = null

    fun take(): String? {
        taken = null
        taking = true
        try {
            copy?.onClick?.invoke(object : TextContextMenuSession { override fun close() = Unit })
        } finally {
            taking = false
        }
        // The thin spaces inline code is drawn with are not its words.
        return taken?.replace("\u2009", "")?.takeIf { it.isNotBlank() }
    }

    override suspend fun setClipEntry(clipEntry: ClipEntry?) {
        if (taking) taken = clipEntry?.clipData?.getItemAt(0)?.text?.toString() else clipboard.setClipEntry(clipEntry)
    }
}
