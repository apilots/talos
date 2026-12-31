package love.talos.sdk

import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import kotlin.test.*

class HistoryPagesTest {
    private fun snapshot(vararg turns: String, cursor: String? = null, active: String? = null) = Snapshot(
        messages = (turns.toList() + listOfNotNull(active)).map { Message(it, it, false, "row $it") },
        activeTurnId = active, waitingForInput = active != null, cancelling = false, lastTurnFailed = false,
        completedTurnIds = turns.toSet(), olderCursor = cursor, historyGeneration = 1,
    )

    @Test fun prependPreservesLiveUpdatesAndLaterSnapshotsRetainOnlyContiguousHistory() {
        val latest = snapshot("b", "c", cursor = "before-b", active = "d")
        val page = snapshot("a", cursor = "before-a")
        val merged = assertNotNull(latest.prependingHistory(page, "before-b"))
        assertEquals(snapshot("a", "b", "c", cursor = "before-a", active = "d"), merged)
        val completed = snapshot("c", "d", cursor = "before-c", active = "e")
        assertEquals(snapshot("a", "b", "c", "d", cursor = "before-a", active = "e"),
            completed.preservingHistory(merged))
        val gap = snapshot("b", "d", cursor = "before-b")
        assertEquals(gap, gap.preservingHistory(merged))
        val reset = completed.copy(historyGeneration = 2)
        assertEquals(reset, reset.preservingHistory(merged))
        assertNull(merged.prependingHistory(page, "before-b"))
        assertNull(latest.prependingHistory(page.copy(historyGeneration = 2), "before-b"))
        assertNull(latest.prependingHistory(snapshot("d"), "before-b"))
        assertNull(latest.prependingHistory(snapshot("b"), "before-b"))
    }

    @Test fun earlierPageUsesOnlyHistoryEndpointAndRetainsInvisibleTurns() = runBlocking {
        MockWebServer().use { server ->
            val gateway = Connections(server.url("/")).gateway(Credential("user", "Alex", "token"), "mac")
            val turn = """{"identity":{"sessionId":"s","turnId":"old"},"completedEventSeq":2,
                "result":{"status":"completed","result":{"messages":[]}}}"""
            fun page(cursor: String) {
                server.enqueue(MockResponse().setBody("""{"status":"success","data":{
                    "historyGeneration":3,"nextCursor":"$cursor","data":[$turn]}}"""))
            }
            page("next")
            val result = gateway.olderHistory("s", "a+")
            assertEquals("/v1/sessions/s/history?sort=desc&limit=20&cursor=a%2B", server.takeRequest().path)
            assertEquals(1, server.requestCount)
            assertEquals("next", result.olderCursor)
            assertEquals(3L, result.historyGeneration)
            assertEquals(setOf("old"), result.completedTurnIds)
            assertNull(result.activeTurnId)
            page("next")
            assertEquals(TalosException.Reason.INVALID_RESPONSE, assertFailsWith<TalosException> {
                gateway.olderHistory("s", "next")
            }.reason)
        }
    }
}
