package love.talos.sessions

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.sp
import love.talos.sdk.*
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

internal val TurnFailureReason.teamExplanation get() = when (this) {
    TurnFailureReason.CANCELLED -> R.string.team_turn_cancelled
    TurnFailureReason.MISSING_DECISION, TurnFailureReason.INVALID_DECISION,
    TurnFailureReason.DECISION_TOO_LONG -> R.string.team_turn_no_reply
    TurnFailureReason.STALE_DECISION -> R.string.team_turn_stale_decision
    TurnFailureReason.ATTACHMENT -> R.string.team_turn_attachment
    TurnFailureReason.CODEX_THREAD_ACTIVE_WRITER -> R.string.team_turn_codex_thread_active_writer
    TurnFailureReason.ACP_OPERATION -> R.string.team_turn_acp_operation
    TurnFailureReason.AUTHENTICATION -> R.string.team_turn_authentication
    TurnFailureReason.UNAVAILABLE -> R.string.team_turn_unavailable
    TurnFailureReason.MODEL_NOT_CONFIGURED -> R.string.team_turn_model_not_configured
    TurnFailureReason.PERMISSION -> R.string.team_turn_permission
    TurnFailureReason.LIMIT -> R.string.team_turn_limit
    TurnFailureReason.CONTEXT -> R.string.team_turn_context
    TurnFailureReason.TIMEOUT -> R.string.team_turn_timeout
    TurnFailureReason.INVALID_REQUEST -> R.string.team_turn_invalid_request
    TurnFailureReason.UNKNOWN -> R.string.team_turn_unknown
}

// Prefer a concrete provider error over a generic decision failure. A handoff
// can resolve in another turn, so lack of assistant text alone is insufficient.
internal fun teamFailure(activity: TurnActivity?, receipt: TeamReceipt?): TurnFailureReason? {
    val failed = receipt?.takeIf { it.kind == "failed" }
    if (activity?.outcome != Outcome.FAILED && failed == null) return null
    val reasons = listOfNotNull(activity?.failureReason, failed?.failureReason)
    return reasons.firstOrNull {
        it != TurnFailureReason.MISSING_DECISION && it != TurnFailureReason.INVALID_REQUEST && it != TurnFailureReason.UNKNOWN
    } ?: reasons.firstOrNull { it == TurnFailureReason.MISSING_DECISION }
        ?: reasons.firstOrNull { it != TurnFailureReason.UNKNOWN } ?: TurnFailureReason.UNKNOWN
}

internal fun Snapshot.teamQuestion(turn: String, writable: Boolean, draft: String, files: List<Attachment>): String? {
    if (!writable || draft.isNotEmpty() || files.isNotEmpty() || activeTurnId != null || cancelling ||
        awaitingAction || compacting || turn !in completedTurnIds) return null
    val prompt = messages.singleOrNull { it.turnId == turn && it.isUser } ?: return null
    return prompt.text.takeIf { it.isNotBlank() && prompt.isPlainTextInput && !prompt.isSubagentReport &&
        prompt.steering == null && prompt.attachments.isEmpty() }
}

@Composable
internal fun TeamTurnStatus(reason: TurnFailureReason, edit: (() -> Unit)?) {
    Column {
        Text(stringResource(reason.teamExplanation), Modifier.status(), color = TalosColors.dim,
            fontSize = 14.sp, lineHeight = 20.sp)
        if (edit != null && reason != TurnFailureReason.CANCELLED) {
            TextButton(onClick = edit) { Text(stringResource(R.string.team_turn_edit_question)) }
        }
    }
}
