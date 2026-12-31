package love.talos.sessions

import love.talos.sdk.*

// A Primary outcome closes its own turn even when an older active-turn read
// still points at it. Work may continue independently of this foreground.
internal fun Snapshot.primaryState(): Snapshot {
    val turn = activeTurnId ?: return this
    if (turn.isNotBlank() && turn !in completedTurnIds && teamReceipts.none { it.turnId == turn }) return this
    return copy(activeTurnId = null, waitingForInput = false, pendingAction = null, pendingUserAction = false,
        cancelling = false, reconnecting = false, compacting = false,
        completedTurnIds = if (turn.isBlank()) completedTurnIds else completedTurnIds + turn)
}

internal val Snapshot.awaitingAction get() = pendingUserAction || pendingAction != null || waitingForInput

internal fun Snapshot.stopTarget(submission: TeamSubmission?): String? =
    activeTurnId?.takeIf { it.isNotBlank() && it !in completedTurnIds && !awaitingAction &&
        !reconnecting && !cancelling && !compacting && (submission == null || submission.draft.acceptedTurn == it) }

// A later Work return can advance history before the current user turn
// appears in the refreshed active-turn endpoint. Preserve the live rows.
internal fun Snapshot.primaryHistory(previous: Snapshot?): Snapshot {
    var fresh = primaryState().preservingHistory(previous)
    if (previous == null || fresh.historyGeneration != previous.historyGeneration) return fresh
    // An in-place activity update may omit the acknowledgement it replaced.
    if (fresh.teamReceipts.any { it.kind == "activity" || it.kind == "stopped" }) {
        val prior = previous.teamReceipts.associateBy { it.id }
        fresh = fresh.copy(teamReceipts = fresh.teamReceipts.map { row ->
            val old = prior[row.id]
            if (old != null && old.turnId == row.turnId && old.requestId == row.requestId &&
                row.kind in setOf("activity", "stopped") && row.text.isNullOrBlank() && !old.text.isNullOrBlank()) {
                row.copy(text = old.text, messageId = row.messageId ?: old.messageId)
            } else row
        })
    }
    val turn = previous.activeTurnId ?: return fresh
    if (fresh.activeTurnId != null ||
        turn in fresh.completedTurnIds || fresh.teamReceipts.none { it !in previous.teamReceipts && it.turnId != turn }) {
        return fresh
    }
    return previous.copy(messages = fresh.messages + previous.messages.filter { it.turnId == turn },
        completedTurnIds = fresh.completedTurnIds, olderCursor = fresh.olderCursor, teamReceipts = fresh.teamReceipts,
        lastEventSeq = fresh.lastEventSeq, primaryCompletion = fresh.primaryCompletion)
}

// A cancellation can rewrite a notice on a page older than the refreshed tail.
internal suspend fun Gateway.refreshHandoff(session: String, tail: Snapshot, turn: String): Snapshot {
    var result = tail
    val visited = mutableSetOf<String>()
    while (turn !in result.completedTurnIds) {
        val cursor = result.olderCursor ?: break
        if (!visited.add(cursor)) break
        val page = olderHistory(session, cursor)
        result = result.prependingHistory(page, cursor) ?: break
    }
    return result
}

// Prefer what the user typed to an opaque routing ID. The ID remains the only stop target.
internal fun Snapshot.requestTitles(): Map<String, String> {
    val questions = messages.filter { it.isUser && it.steering == null && it.text.isNotBlank() }
        .associateBy { it.turnId }
    return buildMap {
        for (row in teamReceipts) {
            if (row.kind != "handoff" || row.requestId.isBlank()) continue
            val title = questions[row.turnId]?.text ?: row.text ?: continue
            if (title.isNotBlank()) put(row.requestId, title.trim().take(120))
        }
    }
}

internal fun List<TeamDelegation>.requestGroups(open: Set<String>): Map<String, List<TeamDelegation>> {
    val groups = filter { it.requestId.isNotBlank() }.groupBy { it.requestId }.toMutableMap()
    for (request in open) groups.putIfAbsent(request, emptyList())
    return groups
}

internal val TalosException.transientReadFailure get() =
    reason == TalosException.Reason.NETWORK || reason == TalosException.Reason.UNAVAILABLE

internal fun String.disambiguated(id: String, multiple: Boolean): String =
    if (multiple) "$this · ${id.takeLast(6).trimStart('_').ifEmpty { id }}" else this

internal fun TeamDelegation.label(name: String, siblings: List<TeamDelegation>): String =
    name.disambiguated(id, siblings.any { it.agentId == agentId && it.id != id })
