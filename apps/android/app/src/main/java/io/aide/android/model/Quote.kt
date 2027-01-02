package io.aide.android.model

/** text as a Markdown quote: each of its lines after "> ". */
fun quoted(text: String): String = text.trim().lines().joinToString("\n") { if (it.isBlank()) ">" else "> ${it.trimEnd()}" }

/** The message box's words with text quoted after them, and the line the answer to it goes on. */
fun withQuote(box: String, text: String): String =
    if (text.isBlank()) box else (if (box.isBlank()) "" else box.trimEnd() + "\n\n") + quoted(text) + "\n\n"
