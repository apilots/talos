package love.talos.sessions

import kotlinx.coroutines.runBlocking
import love.talos.sdk.*
import org.junit.Assert.*
import org.junit.Test
import java.util.UUID

class SwarmStoreTest {
    @Test fun retryRequiresReconciliationAndKeepsTheRequestIdentity() = runBlocking {
        val ids = mutableListOf<UUID>()
        val source = SessionSwarm("task", SessionSwarm.Revision(1, 2), "Check", SessionSwarm.Status.PENDING,
            SessionSwarm.Plan(emptyList(), emptyList(), ""), emptyList(), 0)
        val store = SwarmStore(object : WorkerGateway {
            override suspend fun swarms(sessionId: String) = listOf(source.copy(latestSeq = 4))
            override suspend fun decideSwarm(
                sessionId: String, task: SessionSwarm, action: SwarmAction, requestId: UUID,
            ): SessionSwarm {
                ids += requestId
                if (ids.size == 1) throw TalosException(TalosException.Reason.NETWORK)
                return task.copy(status = SessionSwarm.Status.ACTIVE)
            }
        }, "session")
        store.load()
        store.decide(source.copy(revision = SessionSwarm.Revision(1, 1)), SwarmAction.Confirm)
        assertTrue(ids.isEmpty())
        store.decide(source, SwarmAction.Confirm)
        store.decide(source, SwarmAction.Confirm)
        assertEquals(1, ids.size)
        store.load()
        store.decide(source, SwarmAction.Confirm)
        assertEquals(ids.first(), ids[1])
        assertEquals(SessionSwarm.Status.ACTIVE, store.tasks.single().status)
    }
}
