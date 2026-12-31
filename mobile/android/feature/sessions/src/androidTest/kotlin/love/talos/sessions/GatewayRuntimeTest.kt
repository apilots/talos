package love.talos.sessions

import kotlinx.coroutines.runBlocking
import love.talos.sdk.Credential
import love.talos.sdk.SessionSummary
import love.talos.sdk.TalosClient
import love.talos.sdk.TalosException
import love.talos.sdk.forkSessionSummary
import love.talos.sdk.generated.SessionActiveTurnRequest
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Test
import java.net.InetAddress

class GatewayRuntimeTest {
    @Test
    fun generatedSessionRouteRunsOnAndroid() = runBlocking {
        MockWebServer().use { server ->
            server.start(InetAddress.getByName("127.0.0.1"), 0)
            server.enqueue(MockResponse().setBody(
                """{"status":"success","data":{"lastCompletedEventSeq":42,"activeTurn":null}}"""))
            val client = TalosClient.forOrigin("http://127.0.0.1:${server.port}")
            val gateway = client.forComputer(Credential("actor", "Alex", "test"), "mac")
            val turn = gateway.typed.sessionActiveTurn(SessionActiveTurnRequest("review 1"))
            assertEquals(42L, turn.lastCompletedEventSeq)
            val request = server.takeRequest()
            assertEquals("/v1/sessions/review%201/active-turn", request.path)
            assertEquals("mac", request.getHeader("x-talos-computer"))
        }
    }

    @Test
    fun foreignForkReadbackKeepsRequestForRetry() = runBlocking {
        val requests = mutableListOf<String>()
        val gateway = object : WorkspaceTestGateway() {
            override suspend fun forkSession(
                sessionId: String, projectId: String?, turnId: String, requestId: String,
            ): String {
                assertEquals("turn", turnId)
                requests += requestId
                return "child"
            }

            override suspend fun workspaceSession(id: String) =
                SessionSummary(id, "Branch", 1, false, "kernel", if (requests.size == 1) "foreign" else "project")
        }
        val forks = SessionForks { turn, request -> gateway.forkSessionSummary("source", "project", turn, request) }
        val failure = runCatching { forks.create("turn") }.exceptionOrNull()
        assertEquals(TalosException.Reason.FORBIDDEN, (failure as? TalosException)?.reason)
        assertEquals("child", forks.create("turn").id)
        assertEquals(requests.first(), requests[1])
    }
}
