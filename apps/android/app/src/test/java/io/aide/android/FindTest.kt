package io.aide.android

import io.aide.android.api.Question
import io.aide.android.api.QuestionItem
import io.aide.android.model.FindHit
import io.aide.android.model.Item
import io.aide.android.model.findHits
import io.aide.android.model.findPlaces
import io.aide.android.model.findWords
import io.aide.android.model.parseMarkdownBlocks
import io.aide.android.model.shownWords
import io.aide.android.model.startingHit
import io.aide.android.model.stepHit
import io.aide.android.model.textCount
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** 「在会话里查找」's logic (model/Find.kt). */
class FindTest {
    private fun at(text: String, typed: String) = findPlaces(text, findWords(typed)).map { text.substring(it) }

    @Test fun whateverTheCaseAndTheQuotes() {
        assertEquals(listOf("Retry", "retry"), at("Retry, then retry", " RETRY "))
        assertEquals(listOf("don’t"), at("I don’t know", "don't"))
        assertEquals(listOf("aa", "aa"), at("aaaaa", "aa"))
        assertEquals(emptyList<String>(), at("anything", "  "))
        // Across inline code, which is drawn with thin spaces around it.
        assertEquals(listOf("run \u2009go test"), at("run \u2009go test\u2009 now", "run go test"))
    }

    @Test fun whatMarkdownShowsNotHowItIsWritten() {
        val text = "## 重试**逻辑**\n\n看 [文档](https://x.test/重试) 和 `retry()`。\n\n> 引用\n\n- 一\n- 二\n\n| 列 | 值 |\n|---|---|\n| 重试 | 3 |\n\n```go\nretry()\n```\n"
        assertEquals(
            listOf("重试逻辑", "看 文档 和 \u2009retry()\u2009。", "引用", "一", "二", "列", "值", "重试", "3", "retry()"),
            shownWords(text).map { it.trim('\n') },
        )
        assertEquals(shownWords(text).size, parseMarkdownBlocks(text).sumOf { it.textCount() })
    }

    private val items = listOf(
        Item.User("e1", "把重试抽出来"),
        Item.Tools("e2", emptyList()),
        Item.Agent("e3", "重试在这里。\n\n再说一遍**重试**，重试。"),
        Item.Asked("e6", Question("q", listOf(QuestionItem(id = "a", text = "几次？"), QuestionItem(id = "b", header = "重试几次"))), null),
        Item.Message("e7", "Muse", "重试好了吗", sent = false),
    )

    @Test fun everyPlaceInTheConversationsOrder() {
        val hits = findHits(items, "重试")
        assertEquals(
            listOf(FindHit("e1", 0, 0), FindHit("e3", 0, 0), FindHit("e3", 1, 0), FindHit("e3", 1, 1), FindHit("e6", 1, 0), FindHit("e7", 0, 0)),
            hits,
        )
        val rows = items.withIndex().associate { (i, it) -> it.key to i }
        assertEquals(hits[1], startingHit(hits, rows, 1))
        assertEquals(hits[5], startingHit(hits, rows, null))
        assertEquals(hits[5], startingHit(hits, rows, 9))
        assertNull(startingHit(emptyList(), rows, 0))
        assertEquals(hits[0], stepHit(hits, hits[5], 1))
        assertEquals(hits[5], stepHit(hits, hits[0], -1))
        assertNull(stepHit(emptyList(), null, 1))
    }
}
