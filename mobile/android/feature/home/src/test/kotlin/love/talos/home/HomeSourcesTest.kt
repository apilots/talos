package love.talos.home

import love.talos.sdk.SessionProject
import love.talos.sdk.SessionSummary
import org.junit.Assert.assertEquals
import org.junit.Test

class HomeSourcesTest {
    @Test fun filtersSeparateRunningFromWaitingAndSearchProjectAndComputerContext() {
        val task = SessionSummary("s", "Plan", 10, true, "kernel", "p")
        val waiting = task.copy(id = "w", projectId = null, waitingForInput = true)
        val rows = listOf(task, waiting)
        val state = ProjectState(listOf(SessionProject("p", "Reports", "/source", 1, true)))
        val source = HomeSource("mac", "Laptop", rows, state, false, false, false, {}, {}, {})
        assertEquals(listOf(task), source.matches("", HomeFilter.ACTIVE))
        assertEquals(listOf(waiting), source.matches("", HomeFilter.WAITING))
        assertEquals(listOf(waiting), source.matches(" mac ", HomeFilter.ORDINARY))
        assertEquals(listOf(task), source.matches("reports", HomeFilter.PROJECTS))
        assertEquals(listOf(task), source.matches("/SOURCE", HomeFilter.RECENT))
        assertEquals(rows, source.matches("lap", HomeFilter.RECENT))
    }
}
