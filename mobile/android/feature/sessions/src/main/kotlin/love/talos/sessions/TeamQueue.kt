package love.talos.sessions

import androidx.compose.runtime.*
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import love.talos.sdk.*

internal fun Snapshot?.teamRoute(policy: FollowUpPolicy?): FollowUpRoute? {
    if (policy == null || this?.activeTurnId == null || cancelling || compacting) return null
    return if (!policy.supportsSteering || awaitingAction) FollowUpRoute.QUEUE else policy.route
}

// Reuse the session queue panel without subscribing a primary chat to unrelated workspace panels.
@Composable
internal fun rememberTeamQueue(
    gateway: Gateway, member: TeamMember, turn: String?, version: Int,
): SessionActivity {
    val id = checkNotNull(member.conversationSessionId)
    val owner = LocalLifecycleOwner.current
    val activity = remember(gateway, member) {
        val checked = object : Gateway by gateway {
            override suspend fun changeQueuedInput(sessionId: String, input: QueuedInput, action: QueueAction) {
                if (sessionId != id || !gateway.verifyPrimary(member, id)) {
                    throw TalosException(TalosException.Reason.FORBIDDEN)
                }
                gateway.changeQueuedInput(id, input, action)
            }
        }
        SessionActivity(checked, id)
    }
    LaunchedEffect(activity, owner, turn, version, activity.revision, activity.busy) {
        if (activity.busy) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (isActive) {
                activity.refreshQueue(turn != null)
                activity.policy = if (turn == null || Panel.QUEUE in activity.failures) null else try {
                    gateway.followUpPolicy(member.providerKind)
                } catch (_: TalosException) {
                    null
                }
                activity.policyFailureTurn = turn?.takeIf { activity.policy == null }
                delay(when {
                    turn != null -> 4500L
                    !activity.queue.isNullOrEmpty() -> 2000L
                    else -> 20000L
                })
            }
        }
    }
    return activity
}
