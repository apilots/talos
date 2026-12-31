package love.talos.sessions

import kotlinx.coroutines.runBlocking
import love.talos.sdk.SessionSummary
import love.talos.sdk.TalosException
import org.junit.Assert.*
import org.junit.Test

class SessionActionsTest {
    @Test
    fun forkRetryReusesRequestUntilSuccessfullyOpened() = runBlocking {
        val requests = mutableListOf<String>()
        val forks = SessionForks { turn, request ->
            assertEquals("turn", turn)
            requests += request
            if (requests.size == 1) throw TalosException(TalosException.Reason.NETWORK)
            SessionSummary("child", "Branch", 1, false, "kernel", "project")
        }
        assertTrue(runCatching { forks.create("turn") }.isFailure)
        assertEquals("child", forks.create("turn").id)
        assertEquals(requests.first(), requests[1])
        forks.create("turn")
        assertNotEquals(requests[1], requests[2])
    }
}
