package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject

@Serializable
internal class Identity(val sessionId: String, val turnId: String) {
    fun checked(session: String): String {
        if (sessionId != session || turnId.isBlank()) fail()
        return turnId
    }
}

@Serializable
internal class History(
    val historyGeneration: Long? = null,
    val data: List<Completed>,
    val lastStableEventId: String? = null,
    val nextCursor: String? = null,
)

@Serializable
internal class Completed(val identity: Identity, val completedEventSeq: Long, val result: Result,
                         val notices: List<JsonObject>? = null, val pendingSteering: List<WireMessage>? = null,
                         val completedAt: Long? = null) {
    @Serializable
    class Result(val status: String, val result: Output)

    @Serializable
    class Output(val messages: List<WireMessage>, val failure: Failure? = null, val metrics: JsonObject? = null, val completion: JsonObject? = null)

    @Serializable
    class Failure(val error: Error? = null)

    @Serializable
    class Error(val code: String? = null, val message: String? = null, val localization: JsonObject? = null)
}

@Serializable
internal class Current(
    val historyGeneration: Long? = null,
    val lastCompletedEventSeq: Long,
    val activeTurn: Active? = null,
)

@Serializable
internal class Active(
    val identity: Identity,
    val state: String,
    val cancellationRequested: Boolean = false,
    val messages: List<WireMessage>,
    val lastEventId: String,
    val lastEventSeq: Long,
    val pendingInput: JsonObject? = null,
    var metrics: JsonObject? = null,
    val lastSequence: Long? = null,
    val notices: List<JsonObject>? = null,
    val pendingSteering: List<WireMessage>? = null,
)

@Serializable
internal class WireMessage(
    val turnId: String,
    val messageId: String,
    val role: String,
    val blocks: MutableList<Block>,
)

@Serializable
internal class Block(
    val blockId: String,
    val content: JsonObject,
    val status: String? = null,
    val startedAt: Long? = null,
    val completedAt: Long? = null,
) {
    val type: String get() = content.required("type")
    val data get() = content["data"] as? JsonObject

    @kotlinx.serialization.Transient
    var text: String? = when (type) {
        "assistantText", "executionSummary" -> data?.string("text") ?: fail()
        "reasoning" -> data?.string("text")
        "contextCompaction" -> data?.string("message")
        else -> null
    }

    @kotlinx.serialization.Transient
    var stage = if (type == "contextCompaction") data?.string("stage") else null

    @kotlinx.serialization.Transient
    val progress = if (type == "toolCall") ToolProgress(data) else null
}

private val activeStages = setOf("preparing", "summarizing", "rebuilding_prompt", "trimming")

internal fun Collection<WireMessage>.compacting() = any { message ->
    message.blocks.any { it.status == "running" && it.stage in activeStages }
}

@Serializable
internal class Record(val eventId: String, val eventSeq: Long, val event: JsonObject)

internal fun terminalOutcome(status: String, cancelled: Boolean, stopReason: String? = null): Outcome? = when {
    cancelled -> Outcome.INTERRUPTED
    status == "failed" -> Outcome.FAILED
    status == "completed" && (stopReason == null || stopReason == "endTurn") -> Outcome.COMPLETED
    status == "stopped" -> Outcome.STOPPED
    else -> null
}

internal class Projection private constructor(
    private val sessionId: String,
    private val history: List<Message>,
    private val receipts: List<TeamReceipt>,
    private val generation: Long?,
    private val olderCursor: String?,
    private val completedTurnIds: Set<String>,
    private val active: Active?,
    private val failed: Boolean,
    private val interrupted: Boolean,
    private val completion: PrimaryCompletion?,
    private val terminal: TerminalTurn?,
    var sequence: Long,
    var cursor: String?,
) {
    private val live = active?.messages.orEmpty().associateByTo(linkedMapOf()) { it.messageId }
    private val pending = active?.pendingSteering.orEmpty().associateByTo(linkedMapOf()) { it.messageId }
    val running get() = active != null

    companion object {
        fun combine(id: String, page: History, current: Current): Projection? {
            if (page.historyGeneration != current.historyGeneration) return null
            val ordered = page.data.sortedBy { it.completedEventSeq }
            val stable = ordered.lastOrNull()?.completedEventSeq ?: 0L
            if (stable < current.lastCompletedEventSeq) return null
            val completedTurnIds = ordered.mapTo(linkedSetOf()) { it.identity.checked(id) }
            if (completedTurnIds.size != ordered.size || page.nextCursor?.isBlank() == true) fail()
            val history = ordered.flatMap { turn ->
                val output = turn.result.result
                val outcome = terminalOutcome(turn.result.status, output.failure?.error?.code == "cancelled") ?: Outcome.STOPPED
                projectTurn(turn.identity.turnId, output.messages, outcome, output.metrics,
                    failure = output.failure?.error, pendingSteering = turn.pendingSteering.orEmpty())
            }
            val active = current.activeTurn?.takeUnless { it.identity.checked(id) in completedTurnIds }
            // Another primary request may publish a result before this turn has a public event.
            val newerReturn = active != null && active.lastEventSeq < stable &&
                ordered.lastOrNull()?.notices.orEmpty().any { it.obj("event").primaryNotice() != null }
            if (active != null && active.lastEventSeq <= stable &&
                !(active.lastSequence == 0L && current.lastCompletedEventSeq == stable &&
                    (active.lastEventSeq == stable || newerReturn))
            ) return null
            val last = ordered.lastOrNull()?.result
            val interrupted = last?.result?.failure?.error?.code == "cancelled"
            val receipts = ordered.flatMap { it.identity.receipts(it.notices, it.result.result.messages) } +
                active?.identity?.receipts(active.notices, active.messages).orEmpty()
            return Projection(
                id, history, receipts, page.historyGeneration, page.nextCursor, completedTurnIds, active, last?.status == "failed" && !interrupted, interrupted,
                ordered.lastOrNull()?.primaryCompletion(receipts),
                ordered.lastOrNull()?.let {
                    val outcome = terminalOutcome(it.result.status, interrupted, it.result.result.completion?.string("stopReason"))
                    outcome?.let { value -> TerminalTurn(it.identity.turnId, value) }
                },
                maxOf(active?.lastEventSeq ?: 0L, stable),
                when {
                    newerReturn || active?.lastEventSeq == 0L -> page.lastStableEventId
                    else -> active?.lastEventId ?: page.lastStableEventId
                },
            )
        }
    }

    fun snapshot(): Snapshot {
        val turnId = active?.identity?.turnId
        val cancelling = active?.cancellationRequested == true || active?.state == "cancelling"
        val waiting = active?.state == "waitingForInput" && !cancelling
        val messages = if (active == null) history else history + projectTurn(
            active.identity.turnId, live.values, if (waiting || cancelling) Outcome.PAUSED else Outcome.RUNNING, active.metrics,
            pendingSteering = pending.values,
        )
        return Snapshot(
            messages, turnId, waiting,
            cancelling, failed && !running, completedTurnIds, interrupted && !running,
            historyGeneration = generation,
            olderCursor = olderCursor,
            teamReceipts = receipts,
            compacting = live.values.compacting(),
            primaryCompletion = completion,
            terminalTurn = terminal,
            lastEventSeq = sequence,
            lastEventId = cursor,
            pendingUserAction = !cancelling && active?.pendingInput?.string("type") == "userAction",
            pendingAction = if (waiting) active?.pendingInput?.let {
                pendingAction(sessionId, active.identity.turnId, it)
            } else null,
        )
    }

    enum class Change { IGNORE, PUBLISH, GAP, RELOAD }

    fun apply(record: Record): Change {
        if (record.eventSeq <= sequence) return Change.IGNORE
        if (record.eventSeq != sequence + 1) return Change.GAP
        if (record.eventId.isBlank()) fail()
        val change = if (record.event.required("type") == "agent") {
            val agent = record.event.obj("data")
            val turn = agent.obj("identity").read<Identity>().checked(sessionId)
            if (turn != active?.identity?.turnId) return Change.RELOAD
            update(agent.obj("payload"), turn)
        } else if (record.event.required("type") == "systemNotice") {
            val data = record.event.obj("data")
            val notice = data.obj("notice").obj("content")
            when (notice.required("type")) {
                "steeringWithdrawn" -> {
                    val turn = data.obj("identity").read<Identity>().checked(sessionId)
                    if (turn != active?.identity?.turnId) return Change.RELOAD
                    val id = notice.required("data")
                    if (pending.remove(id) != null) live.remove(id)
                    Change.PUBLISH
                }
                "primaryOutcome" -> {
                    data.obj("identity").read<Identity>().checked(sessionId)
                    Change.RELOAD
                }
                else -> Change.IGNORE
            }
        } else Change.IGNORE
        if (change != Change.RELOAD) {
            sequence = record.eventSeq
            cursor = record.eventId
        }
        // Another client may have updated the pending action while we were subscribed.
        return if (active?.state == "waitingForInput") Change.RELOAD else change
    }

    private fun update(payload: JsonObject, turn: String): Change {
        when (val type = payload.required("type")) {
            "turnStarted", "turnCompleted", "turnFailed", "waitingForInput" -> return Change.RELOAD
            "steeringSubmitted" -> {
                val input = payload.obj("data").read<WireMessage>()
                if (input.turnId != turn || input.role != "user" || input.messageId.isBlank()) fail()
                if (input.messageId !in live) pending.putIfAbsent(input.messageId, input)
            }
            "metricsUpdated" -> active?.metrics = payload.obj("data")
            "messageStarted", "messageSnapshot", "messageCompleted" -> {
                val data = payload.obj("data")
                val message = (if (type == "messageStarted") data.obj("message") else data).read<WireMessage>()
                if (message.turnId != turn) fail()
                if (type == "messageCompleted" && message.role == "user") pending.remove(message.messageId)
                live[message.messageId] = message
            }
            "messageBlockStarted", "messageBlockCompleted", "messageBlockDelta" -> {
                val data = payload.obj("data")
                val blocks = live[data.required("messageId")]?.blocks ?: return Change.RELOAD
                if (type == "messageBlockDelta") {
                    val delta = data.obj("delta")
                    val block = blocks.find { it.blockId == data.required("blockId") } ?: return Change.RELOAD
                    when (delta.required("type")) {
                        "text" -> {
                            val text = block.text ?: return Change.IGNORE
                            block.text = text + (delta.string("data") ?: fail())
                        }
                        "toolProgress" -> block.progress?.observe(delta.obj("data")) ?: return Change.RELOAD
                        "contextCompaction" -> {
                            if (block.type != "contextCompaction") return Change.RELOAD
                            val update = delta.obj("data")
                            update.string("message")?.let { block.text = it }
                            update.string("stage")?.let { block.stage = it }
                        }
                        else -> return Change.IGNORE
                    }
                } else {
                    val block = data.obj("block").read<Block>()
                    val index = blocks.indexOfFirst { it.blockId == block.blockId }
                    if (index < 0) blocks.add(block) else blocks[index] = block
                }
            }
            else -> return Change.IGNORE
        }
        return Change.PUBLISH
    }
}
