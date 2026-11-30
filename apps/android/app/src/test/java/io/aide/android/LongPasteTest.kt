package io.aide.android

import io.aide.android.model.LongPaste
import io.aide.android.model.longPaste
import io.aide.android.model.longPasteIn
import io.aide.android.model.pastedAsText
import io.aide.android.model.pastedFileName
import io.aide.android.model.withPasted
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** 工单 #182: words of more than 5000 characters pasted at once go as a text file, as the desktop's (attachments.ts). */
class LongPasteTest {
    private val long = "x".repeat(6000)

    @Test fun moreThan5000CharactersGoAsAFile() {
        assertFalse(longPaste("a".repeat(5000)))
        assertTrue(longPaste("a".repeat(5001)))
        assertTrue(pastedAsText("a".repeat(20000)))
        assertFalse(pastedAsText("a".repeat(20001)))
    }

    @Test fun aPasteAtTheEndInTheMiddleOrOverASelection() {
        assertEquals(LongPaste("see ", long), longPasteIn("see ", "see $long"))
        assertEquals(LongPaste("ab", long), longPasteIn("ab", "a${long}b"))
        assertEquals(LongPaste("abef", long), longPasteIn("abcdef", "ab${long}ef"))
        assertEquals(LongPaste("", long), longPasteIn("", long))
        assertNull(longPasteIn("", "a".repeat(5000)))
    }

    @Test fun typingOrDeletingIsNoPaste() {
        assertNull(longPasteIn(long, long + "y"))
        assertNull(longPasteIn(long, "y$long"))
        assertNull(longPasteIn(long + "abc", long + "ab"))
        assertNull(longPasteIn(long, ""))
    }

    @Test fun putBackAtTheEndOnALineOfItsOwn() {
        assertEquals("long", withPasted("", "long"))
        assertEquals("see this\nlong", withPasted("see this", "long"))
        assertEquals("see this\nlong", withPasted("see this\n", "long"))
    }

    @Test fun eachPasteItsOwnNameTheSameWordsOnce() {
        val b = "b".repeat(6000)
        assertEquals("pasted-text.txt", pastedFileName(emptyList(), long))
        val have = listOf("pasted-text.txt" to long)
        assertNull(pastedFileName(have, long))
        assertEquals("pasted-text-2.txt", pastedFileName(have, b))
        assertEquals("pasted-text-3.txt", pastedFileName(have + ("pasted-text-2.txt" to b), "c".repeat(6000)))
        assertEquals("pasted-text-2.txt", pastedFileName(listOf("pasted-text.txt" to null), long))
    }
}
