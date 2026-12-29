package love.talos.sessions

import love.talos.sdk.Outcome
import love.talos.sdk.Snapshot
import love.talos.storage.Draft

/** Keep local send feedback separate from server-owned history. */
internal data class TeamSubmission(val draft: Draft, val previousTurns: Set<String>) {
    fun published(snapshot: Snapshot): Boolean {
        val turn = draft.acceptedTurn
        if (turn != null && turn in snapshot.completedTurnIds) return true
        // Text-only sendAgent returns a session ID. Match only a new primary
        // prompt, never an older identical question, queue item or steering event.
        return snapshot.messages.any { message ->
            message.isUser && message.steering == null && message.turnId !in previousTurns &&
                if (turn != null) message.turnId == turn && (message.text.isNotBlank() || message.attachments.isNotEmpty())
                else message.text.trim() == draft.text.trim() && message.attachments.map { it.id } == draft.files.map { it.id }
        }
    }
}

internal fun Snapshot.awaitingReply(): Boolean {
    val turn = activeTurnId ?: return false
    if (waitingForInput || pendingAction != null || cancelling || compacting ||
        teamReceipts.any { it.turnId == turn }) return false
    return messages.none { message ->
        message.turnId == turn && !message.isUser && !message.isNotice && !message.isSubagentReport &&
            (message.text.isNotBlank() || message.attachments.isNotEmpty() ||
                message.activity?.let { it.items.isNotEmpty() || it.outcome != Outcome.RUNNING } == true)
    }
}
