package love.talos.sdk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TerminalOutcomeTest {
    @Test fun terminalStatusDoesNotRequireVisibleText() {
        assertEquals(Outcome.COMPLETED, terminalOutcome("completed", false))
        assertEquals(Outcome.STOPPED, terminalOutcome("stopped", false))
        assertEquals(Outcome.INTERRUPTED, terminalOutcome("failed", true))
        assertEquals(Outcome.FAILED, terminalOutcome("failed", false))
        assertNull(terminalOutcome("unknown", false))
        assertNull(terminalOutcome("completed", false, "outputLimit"))
        assertNull(terminalOutcome("completed", false, "transferUnresolved"))
    }
}
