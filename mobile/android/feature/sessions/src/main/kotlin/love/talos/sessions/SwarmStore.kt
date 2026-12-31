package love.talos.sessions

import androidx.compose.runtime.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import love.talos.sdk.*
import java.util.UUID

class SwarmStore(internal val gateway: WorkerGateway, internal val sessionId: String) {
    var tasks by mutableStateOf(emptyList<SessionSwarm>())
        private set
    var loaded by mutableStateOf(false)
        private set
    var stale by mutableStateOf(false)
        private set
    var refresh by mutableIntStateOf(0)
        private set
    internal var submitting by mutableStateOf(false)
        private set
    internal var failure by mutableStateOf<String?>(null)
        private set

    private data class Attempt(val id: String, val revision: SessionSwarm.Revision, val action: SwarmAction)
    private var attempt: Attempt? = null
    private var requestId = UUID.randomUUID()
    private var generation = 0

    internal fun selected(id: String?) = tasks.find { it.taskId == id }
        ?: tasks.find { it.status == SessionSwarm.Status.PENDING }
        ?: tasks.find { it.status.isLive } ?: tasks.firstOrNull()

    suspend fun load() {
        if (submitting) return
        val version = ++generation
        try {
            val current = gateway.swarms(sessionId)
            currentCoroutineContext().ensureActive()
            if (version != generation) return
            loaded = true
            tasks = current
            stale = false
            if (current.none { it.taskId == attempt?.id && it.status.isLive && it.revision == attempt?.revision }) {
                attempt = null
                failure = null
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            currentCoroutineContext().ensureActive()
            if (version != generation) return
            if (error is TalosException && error.reason in setOf(
                    TalosException.Reason.FORBIDDEN, TalosException.Reason.UNAUTHORIZED,
                )) tasks = emptyList()
            stale = true
        }
    }

    internal suspend fun decide(task: SessionSwarm, action: SwarmAction) {
        if (submitting || stale) return
        // Progress and posts can change independently of the plan the owner reviewed.
        val current = tasks.find {
            it.taskId == task.taskId && it.status == task.status && it.revision == task.revision
        } ?: return
        val key = Attempt(task.taskId, task.revision, action)
        if (key != attempt) {
            attempt = key
            requestId = UUID.randomUUID()
        }
        generation++
        submitting = true
        failure = null
        try {
            val receipt = gateway.decideSwarm(sessionId, current, action, requestId)
            currentCoroutineContext().ensureActive()
            tasks = tasks.map { if (it.taskId == task.taskId) receipt else it }
            attempt = null
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            failure = task.taskId
        } finally {
            // Even a lost response can follow a committed decision. Reconcile before allowing retries.
            stale = attempt != null
            submitting = false
            refresh++
        }
    }
}
