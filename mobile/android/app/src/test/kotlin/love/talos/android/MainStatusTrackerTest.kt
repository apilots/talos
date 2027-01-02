package love.talos.android

import love.talos.sdk.*
import love.talos.sessions.MainChatStatus
import org.junit.Assert.*
import org.junit.Test

class MainStatusTrackerTest {
    private fun signal(active: String? = null, waiting: Boolean = false, approval: Boolean = false,
        turn: String? = null, outcome: Outcome = Outcome.COMPLETED, generation: Long = 1) =
        MainStatusSignal(active, waiting, approval, turn?.let { TerminalTurn(it, outcome) }, generation)

    @Test fun onlyNewTerminalTurnsAreShown() {
        val tracker = MainStatusTracker(signal(turn = "old"))
        assertNull(tracker.status)
        tracker.accept(signal(active = "new", turn = "old"))
        assertNull(tracker.status)
        tracker.accept(signal(turn = "old"))
        assertNull(tracker.status)
        tracker.accept(signal(turn = "new"))
        assertEquals(MainChatStatus.COMPLETED, tracker.status)
        tracker.accept(signal(active = "next", turn = "new"))
        assertNull(tracker.status)
        tracker.accept(signal(turn = "next", outcome = Outcome.FAILED))
        assertEquals(MainChatStatus.FAILED, tracker.status)
        tracker.accept(signal(active = "stop", turn = "next"))
        tracker.accept(signal(turn = "stop", outcome = Outcome.INTERRUPTED))
        assertEquals(MainChatStatus.STOPPED, tracker.status)
    }

    @Test fun pendingClearsAfterAnswerAndInitialHistoryIsNotReplayed() {
        val tracker = MainStatusTracker(signal(active = "turn", waiting = true, approval = true))
        assertEquals(MainChatStatus.APPROVAL, tracker.status)
        tracker.accept(signal(active = "turn", waiting = true))
        assertEquals(MainChatStatus.WAITING, tracker.status)
        tracker.accept(signal(active = "turn"))
        assertNull(tracker.status)
        tracker.accept(signal(turn = "turn"))
        assertEquals(MainChatStatus.COMPLETED, tracker.status)
        tracker.accept(signal(turn = "history", generation = 2))
        assertNull(tracker.status)
        val reopened = MainStatusTracker(signal(turn = "turn"))
        assertNull(reopened.status)
        reopened.accept(signal(turn = "turn"))
        assertNull(reopened.status)
    }
}
