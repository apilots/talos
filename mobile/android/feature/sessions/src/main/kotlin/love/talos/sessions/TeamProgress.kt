package love.talos.sessions

import androidx.compose.runtime.*
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import love.talos.sdk.*

internal enum class AgentStatus(val label: Int) {
    IDLE(R.string.avatar_idle), THINKING(R.string.avatar_thinking), WORKING(R.string.avatar_working),
    WAITING(R.string.avatar_waiting), COMPLETED(R.string.avatar_completed), FAILED(R.string.avatar_failed),
    RETRYING(R.string.avatar_retrying), QUEUED(R.string.avatar_queued), COLLABORATING(R.string.avatar_collaborating),
    PAUSED(R.string.avatar_paused), OFFLINE(R.string.avatar_offline),
}

private val AgentStatus.foreground get() = this != AgentStatus.IDLE && this != AgentStatus.COMPLETED &&
    this != AgentStatus.FAILED && this != AgentStatus.COLLABORATING

internal fun TeamMember.avatarStatus(
    live: AgentStatus = AgentStatus.IDLE, team: AgentStatus? = null,
): AgentStatus = when {
    !enabled -> AgentStatus.PAUSED
    !available -> AgentStatus.OFFLINE
    live.foreground -> live
    else -> team ?: live
}

// A delayed active-turn read cannot supersede newer stream activity or revive
// a completed turn. A new history generation can restart the event sequence.
internal fun Snapshot.olderThan(previous: Snapshot?): Boolean {
    if (previous == null) return false
    if (historyGeneration != previous.historyGeneration) {
        return historyGeneration != null && previous.historyGeneration != null &&
            checkNotNull(historyGeneration) < checkNotNull(previous.historyGeneration)
    }
    if (activeTurnId != null && activeTurnId in previous.completedTurnIds) return true
    return (lastEventSeq ?: Long.MAX_VALUE) < (previous.lastEventSeq ?: Long.MIN_VALUE)
}

internal fun Snapshot?.activityStatus(
    awaiting: Boolean = false, retrying: Boolean = false, stopping: Boolean = false,
): AgentStatus = when {
    this?.awaitingAction == true -> AgentStatus.WAITING
    stopping || this?.cancelling == true -> AgentStatus.PAUSED
    this?.reconnecting == true -> AgentStatus.RETRYING
    this?.activeTurnId == null || activeTurnId in completedTurnIds ->
        when {
            retrying -> AgentStatus.RETRYING
            awaiting -> AgentStatus.THINKING
            else -> AgentStatus.IDLE
        }
    messages.asReversed().any { row -> row.turnId == activeTurnId && row.activity?.items?.any {
        it is ToolStep && (it.state == ToolStep.State.RUNNING || it.state == ToolStep.State.QUEUED)
    } == true } -> AgentStatus.WORKING
    else -> AgentStatus.THINKING
}

internal fun List<TeamReceipt>.handoffs(): Map<String, String> = buildMap {
    for (receipt in this@handoffs) {
        if (receipt.requestId.isBlank()) continue
        when (receipt.kind) {
            "handoff" -> put(receipt.requestId, receipt.id)
            "reply", "failed", "stopped" -> remove(receipt.requestId)
        }
    }
}

internal fun List<TeamDelegation>.branchStatuses(): Map<String, AgentStatus> = buildMap {
    for (branch in this@branchStatuses) {
        val id = branch.agentId
        when {
            branch.waitingSessionIds.isNotEmpty() -> put(id, AgentStatus.WAITING)
            get(id) == AgentStatus.WAITING -> Unit
            !branch.queued -> put(id, AgentStatus.WORKING)
            id !in this -> put(id, AgentStatus.QUEUED)
        }
    }
}

internal fun AgentStatus.primaryStatus(outstanding: Boolean, branches: Collection<AgentStatus>) = when {
    foreground -> this
    AgentStatus.WAITING in branches -> AgentStatus.WAITING
    outstanding || branches.isNotEmpty() -> AgentStatus.COLLABORATING
    else -> this
}

private const val CELEBRATION_MS = 2600L

/** The first result is a baseline. Disappearance alone can also mean cancellation. */
internal class BranchProgress {
    var snapshot by mutableStateOf<TeamDelegations?>(null)
        private set
    var failed by mutableStateOf(false)
        private set
    var revision by mutableIntStateOf(0)
    var cancelling by mutableStateOf(false)
    var expires by mutableStateOf(emptyMap<String, Long>())
        private set

    fun reset() {
        failed = false
        expires = emptyMap()
        snapshot = null
    }

    fun accept(next: TeamDelegations, now: Long) {
        val busy = next.items.mapTo(mutableSetOf()) { it.agentId }
        val completed = next.completedIds.toSet()
        val finished = snapshot?.items.orEmpty().filter { it.id in completed && it.agentId !in busy }
        expires = expires.filter { it.value > now && it.key !in busy } + finished.associate { it.agentId to now + CELEBRATION_MS }
        snapshot = next
        failed = false
    }

    // A fast cancellation can finish before Compose restarts the polling effect.
    suspend fun poll(
        keepPolling: Boolean, now: () -> Long = { android.os.SystemClock.elapsedRealtime() },
        read: suspend () -> TeamDelegations,
    ): Long? {
        val started = revision
        val next = try {
            read()
        } catch (error: TalosException) {
            currentCoroutineContext().ensureActive()
            if (cancelling || revision != started) return null
            val transient = error.transientReadFailure
            if (!transient) reset()
            failed = true
            return if (transient) 5000L else null
        }
        currentCoroutineContext().ensureActive()
        if (cancelling || revision != started) return null
        accept(next, now())
        return when {
            next.items.isNotEmpty() -> 2000L
            keepPolling -> 5000L
            else -> null
        }
    }

    fun expire(now: Long) {
        expires = expires.filterValues { it > now }
    }
}

internal fun PrimaryCompletion.liveStatus(previous: PrimaryCompletion?, now: Long): AgentStatus? {
    if (turnId == previous?.turnId || occurredAt !in (now - 10)..(now + 10)) return null
    return if (failed) AgentStatus.FAILED else AgentStatus.COMPLETED
}

internal data class TeamProgress(
    val status: AgentStatus, val members: Map<String, AgentStatus>, val branches: BranchProgress,
)

@Composable
internal fun rememberTeamProgress(
    gateway: Gateway, member: TeamMember, state: Snapshot?, awaiting: Boolean, retrying: Boolean,
    stopping: Boolean, sheet: Boolean, revision: Int,
): TeamProgress {
    val session = member.conversationSessionId
    val owner = LocalLifecycleOwner.current
    val branches = remember(gateway, session, state != null, state?.historyGeneration) { BranchProgress() }
    val work = remember(state?.teamReceipts) { state?.teamReceipts.orEmpty().handoffs() }
    val completion = rememberUpdatedState(state?.primaryCompletion)
    var outcome by remember(branches) { mutableStateOf<AgentStatus?>(null) }
    val busy = rememberUpdatedState(state?.activeTurnId != null || awaiting || stopping)
    LaunchedEffect(branches, state != null, owner, state?.reconnecting, retrying) {
        if (state == null || state.reconnecting || retrying) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            var last = completion.value
            var timer: Job? = null
            try {
                snapshotFlow { completion.value to busy.value }.collect { (next, inProgress) ->
                    timer?.cancel()
                    val status = if (inProgress) null else next?.liveStatus(last, System.currentTimeMillis() / 1000)
                    last = next
                    outcome = status
                    if (status != null) timer = launch {
                        delay(if (status == AgentStatus.FAILED) 6000 else CELEBRATION_MS)
                        outcome = null
                    }
                }
            } finally {
                outcome = null
            }
        }
    }
    DisposableEffect(owner, branches) {
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP) branches.reset()
        }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
    LaunchedEffect(branches, owner, state != null, work, revision, branches.revision, branches.cancelling, sheet) {
        if (session == null || state == null || branches.cancelling) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (isActive) {
                val interval = branches.poll(work.isNotEmpty() || sheet) {
                    gateway.delegationSnapshot(session)
                } ?: break
                delay(interval)
            }
        }
    }
    LaunchedEffect(branches, branches.expires) {
        val end = branches.expires.values.minOrNull() ?: return@LaunchedEffect
        delay(end - android.os.SystemClock.elapsedRealtime())
        branches.expire(android.os.SystemClock.elapsedRealtime())
    }
    val active = remember(branches.snapshot) { branches.snapshot?.items.orEmpty().branchStatuses() }
    val live = when (val status = state.activityStatus(awaiting, retrying, stopping)) {
        AgentStatus.IDLE -> outcome ?: status
        else -> status
    }
    val members = branches.expires.keys.associateWith { AgentStatus.COMPLETED } + active
    return TeamProgress(member.avatarStatus(live.primaryStatus(work.isNotEmpty(), active.values)), members - member.id, branches)
}
