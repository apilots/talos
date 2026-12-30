package love.talos.sdk

import kotlinx.serialization.json.*

enum class Outcome { RUNNING, PAUSED, COMPLETED, FAILED, INTERRUPTED, STOPPED }

data class TurnActivity(
    val items: List<ActivityItem>,
    val outcome: Outcome,
    val startedAtMs: Long? = null,
    val durationMs: Long? = null,
    /** Stable when the first answer delta replaces a standalone activity row. */
    val anchor: String? = null,
    val failureCode: String? = null,
    /** Public terminal ApiError only. Tool diagnostics and private Work never populate this field. */
    val failureMessage: String? = null,
    val failureReason: TurnFailureReason? = null,
)

sealed interface ActivityItem {
    data class Reasoning(val text: String?, val thinking: Boolean) : ActivityItem
    data class Commentary(val text: String) : ActivityItem
    data class Summary(val text: String) : ActivityItem
}

data class ReplyInfo(
    val completedAtMs: Long?,
    val totalTokens: Long?,
    val tokensPerSecond: Double?,
    val rounds: Long?,
    val calls: Long?,
    val errors: Long?,
)

internal fun JsonObject?.number(key: String) = (this?.get(key) as? JsonPrimitive)?.longOrNull
private fun Long?.milliseconds() = this?.takeIf { it in 1..Long.MAX_VALUE / 1000 }?.times(1000)

private fun JsonObject?.replyInfo(completedAt: Long?): ReplyInfo {
    val usage = this?.get("usage") as? JsonObject
    val duration = number("durationMs")?.takeIf { it > 0 }
    val speed = duration?.let { usage.number("output_tokens")?.times(1000.0)?.div(it) }
    return ReplyInfo(completedAt.milliseconds(), usage.number("total_tokens"), speed,
        number("modelRounds"), number("toolCalls"), number("toolErrors"))
}

// The runtime reserves this wire ID prefix. The report body is untrusted.
private val WireMessage.isSubagentReport get() = messageId.startsWith("msg_subagent_report_")

// Process items precede their answer. A steer or a notice breaks the group, and only
// the last group owns the turn clock. Tool-only turns keep a row of their own.
internal fun projectTurn(
    turn: String, messages: Collection<WireMessage>, outcome: Outcome, metrics: JsonObject?,
    failure: Completed.Error? = null, pendingSteering: Collection<WireMessage> = emptyList(),
): List<Message> {
    val rows = mutableListOf<Message>()
    val items = mutableListOf<ActivityItem>()
    val live = outcome == Outcome.RUNNING || outcome == Outcome.PAUSED
    val tools = ToolIndex(messages, live)
    var started: Long? = null
    var finished: Long? = null
    var finalIndex = -1
    val pendingIds = pendingSteering.mapTo(mutableSetOf()) {
        if (it.role != "user" || it.isSubagentReport) fail()
        it.messageId
    }
    if (pendingIds.size != pendingSteering.size) fail()
    var completedAt: Long? = null

    fun takeActivity(): TurnActivity? {
        if (items.isEmpty()) return null
        val anchor = "activity:${turn.length}:$turn:${rows.size}"
        val activity = TurnActivity(items.toList(), Outcome.COMPLETED, anchor = anchor)
        items.clear()
        return activity
    }

    fun flush() {
        val activity = takeActivity() ?: return
        rows += Message(checkNotNull(activity.anchor), turn, false, "", activity = activity)
    }

    // An incomplete live message may overlap the admitted input until messageCompleted.
    val ordered = if (pendingIds.isEmpty()) messages else messages.filterNot { it.messageId in pendingIds } + pendingSteering
    for (message in ordered) {
        if (message.turnId != turn || message.messageId.isBlank()) fail()
        val id = Message.projectedId(turn, message.messageId)
        if (message.role == "user") {
            val text = message.blocks.mapNotNull {
                if (it.type == "userContent" && it.data?.string("type") == "text") it.data?.string("text") else null
            }.joinToString("\n")
            val attachments = message.blocks.attachments()
            if (text.isNotEmpty() || attachments.isNotEmpty()) {
                flush()
                val steering = if (message.messageId in pendingIds) Steering(message.messageId, ended = !live) else null
                rows += Message(id, turn, !message.isSubagentReport, text, attachments,
                    steering = steering, isSubagentReport = message.isSubagentReport,
                    isPlainTextInput = !message.isSubagentReport && steering == null &&
                        message.blocks.size == 1 && text.isNotBlank())
            }
            continue
        }
        var first = true
        for (block in message.blocks) {
            val data = block.data
            val agent = message.role == "agent"
            val phase = data?.string("phase")
            val answer = block.type == "assistantText" && phase == "finalAnswer"
            if (!answer && block.type in timedTypes) {
                if (block.type != "toolResult") block.startedAt.milliseconds()?.let { started = minOf(it, started ?: it) }
                block.completedAt.milliseconds()?.let { finished = maxOf(it, finished ?: it) }
            }
            when (block.type) {
                "assistantText" -> if (agent) {
                    val text = block.text?.takeIf { it.isNotEmpty() } ?: continue
                    if (phase == "commentary" || (phase == "pending" && block.status != "cancelled")) {
                        items += ActivityItem.Commentary(text)
                        continue
                    }
                    if (answer) {
                        finalIndex = rows.size
                        completedAt = block.completedAt
                    }
                    val key = if (first) id else "block:${id.length}:$id:${block.blockId}"
                    first = false
                    rows += Message(key, turn, false, text, activity = takeActivity())
                }
                "reasoning" -> if (agent) items += ActivityItem.Reasoning(
                    preview(block.text), outcome == Outcome.RUNNING && block.status == "running",
                )
                "executionSummary" -> if (agent) preview(block.text)?.let { items += ActivityItem.Summary(it) }
                "toolCall", "toolResult" -> if (agent || message.role == "tool") {
                    tools.take(block)?.let { items += it }
                }
                "contextCompaction", "systemNotice" -> if (agent || message.role == "system") {
                    val body = data?.get("content") as? JsonObject
                    val notice = if (block.type == "contextCompaction") block.text
                        else body?.takeIf { it.string("type") == "text" }?.string("data")
                    val text = preview(notice) ?: continue
                    flush()
                    rows += Message("notice:${id.length}:$id:${block.blockId}", turn, false, text, isNotice = true)
                }
            }
        }
    }
    flush()
    if (finalIndex >= 0 && outcome == Outcome.COMPLETED && rows[finalIndex].text.isNotBlank()) {
        rows[finalIndex] = rows[finalIndex].copy(reply = metrics.replyInfo(completedAt))
    }
    val reason = failure?.reason
    val failureMessage = if (outcome == Outcome.FAILED) preview(failure?.message?.trim()) else null
    val last = rows.indexOfLast { it.activity != null }
    if (last >= 0) {
        val elapsed = metrics.number("durationMs") ?: started?.let { finished?.minus(it) }
        val row = rows[last]
        rows[last] = row.copy(activity = row.activity?.copy(
            outcome = outcome, failureCode = failure?.code, failureMessage = failureMessage, failureReason = reason,
            startedAtMs = started, durationMs = elapsed?.takeIf { it > 0 },
        ))
    } else if (outcome == Outcome.FAILED || outcome == Outcome.INTERRUPTED) {
        rows += Message("status:$turn", turn, false, "", activity = TurnActivity(
            emptyList(), outcome, failureCode = failure?.code, failureMessage = failureMessage, failureReason = reason,
        ))
    }
    return rows
}

private val timedTypes = setOf("assistantText", "executionSummary", "reasoning", "toolCall", "toolResult",
    "systemNotice", "contextCompaction")
