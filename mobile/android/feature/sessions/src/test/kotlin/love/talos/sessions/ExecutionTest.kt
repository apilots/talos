package love.talos.sessions

import love.talos.sdk.ToolStep
import org.junit.Assert.*
import org.junit.Test

class ExecutionTest {
    @Test
    fun onlyUnstyledSingleParagraphRepliesSkipMarkdownParsing() {
        assertTrue(isPlainReply("连接正常。"))
        assertTrue(isPlainReply("The build passed."))
        for (text in listOf("", "## Title", "1. Item", "- Item", "line\nnext", "see **bold**", "a [link](url)",
            "a\n---", "    code", "a &amp; b", "a <br>", "run `test`", "x\\+")) {
            assertFalse(text, isPlainReply(text))
        }
    }

    @Test
    fun metricsFitWholeLabelsAndPreserveErrors() {
        assertEquals("32.9k", compactTokens(32928))
        assertEquals("2.0m", compactTokens(2000000))
        val labels = listOf("speed", "total", "calls", "error")
        assertEquals("speed  ·  total", fittingMetrics(labels, false) { it.length <= 15 })
        assertEquals("speed  ·  error", fittingMetrics(labels, true) { it.length <= 15 })
        assertEquals("error", fittingMetrics(labels, true) { it.length <= 5 })
        assertEquals("", fittingMetrics(labels, true) { it.length < 5 })
    }

    @Test
    fun durationsRoundAcrossBoundaries() {
        assertNull(durationLabel(0))
        assertEquals("829ms", durationLabel(829))
        assertEquals("1.3s", durationLabel(1250))
        assertEquals("10s", durationLabel(9999))
        assertEquals("1m00s", durationLabel(59500))
        assertEquals("2m09s", durationLabel(129400))
    }

    @Test
    fun onlyWebLinksCanLeaveTheTranscript() {
        assertTrue(isWebLink("https://example.org/path"))
        assertTrue(isWebLink("HTTP://example.org"))
        listOf("javascript:alert(1)", "file:///private", "intent://open", "https:///path", "bad url").forEach {
            assertFalse(isWebLink(it))
        }
    }

    @Test
    fun waitingAndInspectedToolsSplitCompletedGroups() {
        val steps = List(6) {
            ToolStep("$it", "Read", if (it == 2) ToolStep.State.WAITING else ToolStep.State.COMPLETED,
                null, null, null, null, emptyList())
        }
        assertEquals(listOf(2, 1, 3), groupedItems(steps, emptySet()).map { it.size })
        assertEquals(listOf(2, 1, 1, 1, 1), groupedItems(steps, setOf("4")).map { it.size })
    }
}
