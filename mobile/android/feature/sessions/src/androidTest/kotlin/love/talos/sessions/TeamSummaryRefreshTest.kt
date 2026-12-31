package love.talos.sessions

import kotlinx.coroutines.runBlocking
import love.talos.sdk.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TeamSummaryRefreshTest {
    @Test fun idleDetailDetectsRemoteWorkAndReloadsHistoryOnlyAfterCompletion() = runBlocking {
        val member = TeamMember(TeamRef("mac", "a"), "A", "ops", "leader", true, true, false, "kernel", 1,
            "primary", description = "Lead")
        val gateway = object : WorkspaceTestGateway() {
            var turn = TurnPreview.IDLE
            var failure: TalosException.Reason? = null
            var reads = 0
            var activity = 10L
            override suspend fun primaryLastActivity(member: TeamMember, sessionId: String): Long {
                failure?.let { throw TalosException(it) }
                return activity
            }
            override suspend fun turnPreview(sessionId: String) = turn
            override suspend fun snapshot(sessionId: String): Snapshot {
                reads++
                return Snapshot(listOf(Message("m", "t", false, "Reply $reads")), null, false, false, false)
            }
        }
        val first = gateway.memberPreview(member, true, null)
        assertEquals(first, gateway.memberPreview(member, true, first))
        gateway.turn = TurnPreview.WAITING
        val waiting = gateway.memberPreview(member, true, first)
        assertEquals(AgentStatus.WAITING, waiting.status)
        assertEquals("Reply 1", waiting.reply)
        gateway.failure = TalosException.Reason.NETWORK
        assertEquals(waiting, gateway.memberPreview(member, true, waiting))
        gateway.failure = null
        gateway.turn = TurnPreview.IDLE
        val done = gateway.memberPreview(member, true, waiting)
        assertEquals("Reply 2", done.reply)
        gateway.activity++
        val shortTurn = gateway.memberPreview(member, true, done)
        assertEquals("Reply 3", shortTurn.reply)
        assertEquals(shortTurn, gateway.memberPreview(member, true, shortTurn))
        gateway.failure = TalosException.Reason.FORBIDDEN
        assertNull(gateway.memberPreview(member, true, done).reply)
    }
}
