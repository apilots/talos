package love.talos.sessions

import kotlinx.coroutines.runBlocking
import love.talos.sdk.SessionManagement
import love.talos.sdk.SessionSummary
import love.talos.sdk.TalosException
import org.junit.Assert.*
import org.junit.Test

class SessionActionsTest {
    @Test
    fun forkReadbackRequiresTheSourceProjectAndRetriesTheSameRequest() = runBlocking {
        val requests = mutableListOf<String>()
        val gateway = object : SessionManagement {
            override suspend fun forkSession(sessionId: String, projectId: String?, turnId: String, requestId: String): String {
                assertEquals("source", sessionId)
                assertEquals("turn", turnId)
                requests += requestId
                return "child"
            }
        }
        val forks = SessionForks(gateway, "source", "project") {
            SessionSummary(it, "Branch", 1, false, "kernel", if (requests.size == 1) "another" else "project")
        }
        val error = runCatching { forks.create("turn") }.exceptionOrNull()
        assertEquals(TalosException.Reason.FORBIDDEN, (error as TalosException).reason)
        assertEquals("child", forks.create("turn").id)
        assertEquals(requests.first(), requests[1])
        forks.create("turn")
        assertNotEquals(requests[1], requests[2])
    }
}
