package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*

data class TeamReceipt(
    val id: String, val turnId: String, val requestId: String, val kind: String,
    val agentIds: List<String>, val fileIds: List<String>, val text: String?, val occurredAt: Double?,
    val failureReason: TurnFailureReason? = null,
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

internal fun Identity.receipts(notices: List<JsonObject>?) = notices.orEmpty().mapNotNull { record ->
    val data = record.obj("event").primaryNotice() ?: return@mapNotNull null
    if (data.obj("identity").read<Identity>().checked(sessionId) != turnId) fail()
    val outcome = data.obj("notice").obj("content").obj("data").read<PrimaryOutcome>()
    TeamReceipt(record.required("eventId"), turnId, outcome.requestId.orEmpty(), outcome.kind,
        outcome.agentIds.orEmpty(), outcome.fileIds.orEmpty(), outcome.text.takeIf { outcome.kind == "reply" },
        (data["occurredAt"] as? JsonPrimitive)?.doubleOrNull?.takeIf { it.isFinite() },
        failureReason = outcome.error?.reason.takeIf { outcome.kind == "failed" })
}
