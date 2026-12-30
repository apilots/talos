package love.talos.sessions

import love.talos.sdk.Message
import love.talos.sdk.Outcome
import love.talos.sdk.Snapshot
import love.talos.storage.Draft

/** Keep local send feedback separate from server-owned history. */
internal data class TeamSubmission(val draft: Draft, val previousTurns: Set<String>, val messageId: String? = null) {
    fun published(snapshot: Snapshot): Boolean {
        val turn = draft.acceptedTurn
        if (turn != null && turn in snapshot.completedTurnIds) return true
        val expected = if (turn != null && messageId != null) Message.projectedId(turn, messageId) else null
        // Before admission, only a new matching prompt can replace the echo.
        return snapshot.messages.any { message ->
            message.isUser && message.steering == null && message.turnId !in previousTurns &&
                if (turn != null) message.turnId == turn && (expected == null || expected == message.id) &&
                    (message.text.isNotBlank() || message.attachments.isNotEmpty())
                else message.text.trim() == draft.text.trim() && message.attachments.map { it.id } == draft.files.map { it.id }
        }
    }
}

internal fun Snapshot.awaitingReply(): Boolean {
    val turn = activeTurnId ?: return false
    if (awaitingAction || cancelling || compacting ||
        teamReceipts.any { it.turnId == turn }) return false
    return messages.none { message ->
        message.turnId == turn && !message.isUser && !message.isNotice && !message.isSubagentReport &&
            (message.text.isNotBlank() || message.attachments.isNotEmpty() ||
                message.activity?.let { it.items.isNotEmpty() || it.outcome != Outcome.RUNNING } == true)
    }
}
