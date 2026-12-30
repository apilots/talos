package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*

data class TeamReceipt(
    val id: String, val turnId: String, val requestId: String, val kind: String,
    val agentIds: List<String>, val fileIds: List<String>, val text: String?, val occurredAt: Double?,
    val failureReason: TurnFailureReason? = null, val messageId: String? = null,
)

@Serializable
private class PrimaryOutcome(
    val kind: String, val requestId: String? = null, val agentIds: List<String>? = null,
    val fileIds: List<String>? = null, val text: String? = null, val error: Completed.Error? = null,
)

// Only server-authored primary outcomes can add links to the team transcript.
internal fun JsonObject.primaryNotice(): JsonObject? {
    if (string("type") != "systemNotice") return null
    val data = obj("data")
    val content = data.obj("notice").obj("content")
    return data.takeIf { content.string("type") == "primaryOutcome" }
}

internal fun Identity.receipts(notices: List<JsonObject>?, messages: List<WireMessage> = emptyList()) = notices.orEmpty().mapNotNull { record ->
    val data = record.obj("event").primaryNotice() ?: return@mapNotNull null
    if (data.obj("identity").read<Identity>().checked(sessionId) != turnId) fail()
    val outcome = data.obj("notice").obj("content").obj("data").read<PrimaryOutcome>()
    val prefix = "primary-outcome:$turnId:"
    val messageId = (record["eventSeq"] as? JsonPrimitive)?.longOrNull?.let { "$prefix$it" }
        ?: messages.firstOrNull { it.turnId == turnId && it.role == "agent" && it.messageId.startsWith(prefix) }?.messageId
    TeamReceipt(record.required("eventId"), turnId, outcome.requestId.orEmpty(), outcome.kind,
        outcome.agentIds.orEmpty(), outcome.fileIds.orEmpty(), outcome.text?.takeIf { outcome.kind != "failed" && it.isNotBlank() },
        (data["occurredAt"] as? JsonPrimitive)?.doubleOrNull?.takeIf { it.isFinite() },
        failureReason = outcome.error?.reason.takeIf { outcome.kind == "failed" }, messageId = messageId)
}

// A completed turn can also be a handoff, activity or stop without delivery.
internal fun Completed.primaryCompletion(receipts: List<TeamReceipt>): PrimaryCompletion? {
    if (result.status != "completed" && result.status != "failed") return null
    val receipt = receipts.lastOrNull { it.turnId == identity.turnId }
    if (result.result.failure?.error?.reason == TurnFailureReason.CANCELLED ||
        receipt?.failureReason == TurnFailureReason.CANCELLED) return null
    val time = completedAt ?: receipt?.occurredAt?.toLong() ?: return null
    val failed = result.status == "failed" || receipt?.kind == "failed"
    val delivered = receipt?.kind == "reply" && (!receipt.text.isNullOrBlank() || receipt.fileIds.isNotEmpty())
    if (!failed && !delivered) return null
    return PrimaryCompletion(identity.turnId, time, failed)
}
