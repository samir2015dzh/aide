package io.aide.android

import io.aide.android.model.withQuote
import org.junit.Assert.assertEquals
import org.junit.Test

/** 「引用」: a part of a reply as a Markdown quote in the message box (model/Quote.kt). */
class QuoteTest {
    @Test fun eachLineAfterWhatIsThere() {
        assertEquals("> 先跑测试\n\n", withQuote("", "先跑测试\n"))
        assertEquals("> 一\n>\n> - 二\n\n", withQuote(" ", "一\n\n- 二  "))
        assertEquals("这里不对：\n\n> 一\n\n", withQuote("这里不对：\n", "一"))
        assertEquals("这里", withQuote("这里", " \n"))
    }
}
